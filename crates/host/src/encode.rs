//! HEVC through the Media Foundation hardware encoder found on this PC.
//! Low latency, no B-frames, long edge already capped by capture, 60 fps, ~100 Mbps.

use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{Interface, PWSTR};

use crate::capture::Capture;
use crate::devknob::dev_knob;
use crate::encstages::StageClock;

#[derive(Clone)]
pub struct EncodedFrame {
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Host monotonic capture timestamp in microseconds.
    pub capture_us: u64,
    /// Average quantizer the encoder chose, where the backend reports it.
    pub qp: Option<u32>,
    /// The last picture encoded again, so its capture age means nothing.
    pub repeat: bool,
    /// `Some(0)` invalidates a lost reference. `Some(n)` is an intra-refresh
    /// wave of `n` pictures. `None` is an ordinary picture or an IDR.
    pub recovery_frames: Option<u32>,
}

pub struct Encoder {
    pub name: String,
    pub codec: u8,
    pub fps: u32,
    pub bitrate: u32,
    pub ltr_supported: bool,
    backend: Backend,
    /// NV12 surfaces: the encoder reads up to two while the next desktop
    /// frame is converted into another.
    nv12: [ID3D11Texture2D; SURFACES],
    owned_bgra: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    use_cpu: bool,
    context: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    video_context1: Option<ID3D11VideoContext1>,
    processor: ID3D11VideoProcessor,
    enumerator: ID3D11VideoProcessorEnumerator,
    output_view: [ID3D11VideoProcessorOutputView; SURFACES],
    /// One input view for `owned_bgra`. Creating a new one every frame leaks
    /// it (`pInputSurface` is `ManuallyDrop`) and the device dies at 2^20 views.
    input_view: ID3D11VideoProcessorInputView,
    src_width: u32,
    src_height: u32,
    width: u32,
    height: u32,
    pts: i64,
    hdr: bool,
    input_space: DXGI_COLOR_SPACE_TYPE,
    /// One conversion measurement per encoder, and only while `--dev` is on.
    probed: bool,
    stages: StageClock,
    /// `--dev` with FRAME_DESKTOP_GPU_FENCE=1 times the copy and conversion on their own.
    gpu_fence: bool,
    /// NV12 surface holding the newest converted frame.
    slot: usize,
    /// Wall clock of the newest converted frame, microseconds.
    captured_us: u64,
    /// The next submit encodes the last frame again (`restamp`).
    repeat_next: bool,
    /// Oldest first. Media Foundation takes one frame at a time, NVENC up to `depth`.
    in_flight: VecDeque<InFlight>,
    depth: usize,
}

const SURFACES: usize = 3;

/// Frames NVENC may hold at once. Two lets frame N+1 queue while N encodes,
/// but the queued frame waits behind N and lands later, so one is default.
const NVENC_DEPTH: usize = 1;

/// Who encodes the NV12 surfaces: the Media Foundation transform, or NVENC called directly.
enum Backend {
    Mf(MfSession),
    Nvenc(crate::nvenc::Session),
}

struct MfSession {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    sequence_header: Vec<u8>,
    need_input: bool,
}

impl Drop for MfSession {
    fn drop(&mut self) {
        shutdown_transform(&self.transform);
    }
}

/// Hardware encoders are async transforms that keep their NVENC session
/// until shut down, and GeForce cards allow only a few sessions at once.
fn shutdown_transform(transform: &IMFTransform) {
    if let Ok(shutdown) = transform.cast::<IMFShutdown>() {
        let _ = unsafe { shutdown.Shutdown() };
    }
}

struct ShutdownOnDrop(IMFTransform);

impl Drop for ShutdownOnDrop {
    fn drop(&mut self) {
        shutdown_transform(&self.0);
    }
}

/// The frame the encoder is working on. The encoder takes one at a time.
struct InFlight {
    slot: usize,
    keyframe: bool,
    captured_us: u64,
    submitted: Instant,
    nal: Vec<u8>,
    repeat: bool,
    recovery_frames: Option<u32>,
}

fn wall_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

impl Encoder {
    pub fn open(capture: &Capture) -> Result<Self> {
        let codec = crate::state::CODEC.load(std::sync::atomic::Ordering::Relaxed);
        let fps = crate::state::TARGET_FPS
            .load(std::sync::atomic::Ordering::Relaxed)
            .min(capture.refresh_hz.max(1))
            .max(1);
        Self::open_codec(capture, codec, fps)
    }

    pub fn open_codec(capture: &Capture, codec: u8, fps: u32) -> Result<Self> {
        unsafe {
            let width = capture.enc_width;
            let height = capture.enc_height;
            let operating = crate::state::BITRATE_BPS.load(std::sync::atomic::Ordering::Relaxed);
            let cap = crate::state::BITRATE_CAP_BPS.load(std::sync::atomic::Ordering::Relaxed);
            // Open at the still-boost rate so a later reconfigure up to the
            // pacing ceiling is one the session can accept. The capture loop
            // sets the controller rate before the first submitted frame.
            let initial_bitrate = crate::framepipe::encoder_open_bitrate(
                operating,
                cap,
                crate::framepipe::idle_refresh_boost(),
            );
            let mut surfaces = Vec::with_capacity(SURFACES);
            for _ in 0..SURFACES {
                surfaces.push(texture(&capture.device, width, height, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?);
            }
            let nv12: [ID3D11Texture2D; SURFACES] = surfaces.try_into().map_err(|_| anyhow::anyhow!("NV12 surfaces"))?;
            let direct = if crate::nvenc::wanted(codec) {
                match crate::nvenc::Session::open(&capture.device, codec, width, height, fps, initial_bitrate, &nv12) {
                    Ok(session) => Some(session),
                    Err(err) => {
                        crate::devlog::error(format!("nvenc unavailable, using Media Foundation: {err:#}"));
                        None
                    }
                }
            } else {
                None
            };
            let (backend, name, ltr_supported, depth) = match direct {
                Some(session) => {
                    let name = session.label.clone();
                    let depth = dev_knob("FRAME_DESKTOP_NV_DEPTH").map_or(NVENC_DEPTH, |depth| depth.clamp(1, 2) as usize);
                    (Backend::Nvenc(session), name, false, depth)
                }
                None => {
                    let (session, name, ltr) = open_mf(capture, codec, fps, initial_bitrate)?;
                    (Backend::Mf(session), name, ltr, 1)
                }
            };

            let owned_bgra = texture(
                &capture.device,
                capture.width,
                capture.height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_BIND_RENDER_TARGET.0 as u32,
            )?;
            let staging = staging_texture(&capture.device, capture.width, capture.height)?;
            let video: ID3D11VideoDevice = capture.device.cast().context("ID3D11VideoDevice")?;
            let video_context: ID3D11VideoContext =
                capture.context.cast().context("ID3D11VideoContext")?;
            let video_context1 = capture.context.cast::<ID3D11VideoContext1>().ok();
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: fps,
                    Denominator: 1,
                },
                InputWidth: capture.width,
                InputHeight: capture.height,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: fps,
                    Denominator: 1,
                },
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let enumerator = video
                .CreateVideoProcessorEnumerator(&content)
                .context("video processor enumerator")?;
            let processor = video
                .CreateVideoProcessor(&enumerator, 0)
                .context("video processor")?;
            let mut out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC::default();
            out_desc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            out_desc.Anonymous.Texture2D.MipSlice = 0;
            let mut views = Vec::with_capacity(SURFACES);
            for surface in &nv12 {
                let mut output_slot = None;
                video
                    .CreateVideoProcessorOutputView(surface, &enumerator, &out_desc, Some(&mut output_slot))
                    .context("NV12 output view")?;
                views.push(output_slot.context("output view")?);
            }
            let output_view: [ID3D11VideoProcessorOutputView; SURFACES] =
                views.try_into().map_err(|_| anyhow::anyhow!("NV12 output views"))?;
            let mut in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC::default();
            in_desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
            in_desc.Anonymous.Texture2D.MipSlice = 0;
            let mut input_slot = None;
            video
                .CreateVideoProcessorInputView(&owned_bgra, &enumerator, &in_desc, Some(&mut input_slot))
                .context("input view")?;
            let input_view = input_slot.context("input view")?;
            let input_space = if capture.hdr {
                capture.hdr_space
            } else {
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
            };
            if let Some(ctx) = &video_context1 {
                ctx.VideoProcessorSetStreamColorSpace1(&processor, 0, input_space);
                ctx.VideoProcessorSetOutputColorSpace1(
                    &processor,
                    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
                );
            }
            let src = RECT {
                left: 0,
                top: 0,
                right: capture.width as i32,
                bottom: capture.height as i32,
            };
            let dst = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst));

            Ok(Self {
                name,
                codec,
                fps,
                bitrate: initial_bitrate,
                ltr_supported,
                backend,
                nv12,
                owned_bgra,
                staging,
                use_cpu: false,
                context: capture.context.clone(),
                video,
                video_context,
                video_context1,
                processor,
                enumerator,
                output_view,
                input_view,
                src_width: capture.width,
                src_height: capture.height,
                width,
                height,
                pts: 0,
                hdr: capture.hdr,
                input_space,
                probed: false,
                stages: StageClock::new(),
                gpu_fence: dev_knob("FRAME_DESKTOP_GPU_FENCE") == Some(1),
                slot: 0,
                captured_us: 0,
                repeat_next: false,
                in_flight: VecDeque::new(),
                depth,
            })
        }
    }

    pub fn hdr(&self) -> bool {
        self.hdr
    }

    /// Stamps the frame about to be encoded again with the current time, so
    /// a repeat does not report the age of the capture it repeats.
    pub fn restamp(&mut self) {
        self.captured_us = wall_us();
        self.repeat_next = true;
    }

    /// Live bitrate change (S2). Logs whether the encoder accepts it mid-stream (step 0).
    pub fn set_bitrate(&mut self, bps: u32) {
        if bps == self.bitrate || bps == 0 {
            return;
        }
        let ok = match &mut self.backend {
            Backend::Mf(mf) => {
                let ok = set_u32(&mf.transform, &CODECAPI_AVEncCommonMeanBitRate, bps);
                set_vbv(&mf.transform, bps, self.fps);
                ok
            }
            Backend::Nvenc(session) => session
                .set_bitrate(bps)
                .map_err(|err| crate::devlog::error(format!("{err:#}")))
                .is_ok(),
        };
        // The idle refresh raises and restores the rate on every pause, so
        // only refusals are logged.
        if ok {
            self.bitrate = bps;
        } else {
            crate::devlog::action(format!("encoder bitrate set {bps} accepted=false"));
        }
    }

    /// Recovers from a reported loss on the next submitted frame with a gradual
    /// intra-refresh wave of `frames` pictures instead of a full IDR (E84). Only
    /// the NVENC backend does gradual refresh; Media Foundation falls back to a
    /// forced IDR, which the caller still requests through `want_key`.
    pub fn request_recovery(&mut self, frames: u32) {
        if let Backend::Nvenc(session) = &mut self.backend {
            session.request_recovery(crate::nvenc::RecoveryPlan::IntraWave(frames.max(1)));
        }
    }

    /// `Some(0)` is invalidation, `Some(n)` a wave of `n`, `None` anything the
    /// client must not treat as a no-IDR recovery (including a forced IDR).
    fn recovery_mark(plan: crate::nvenc::RecoveryPlan) -> Option<u32> {
        match plan {
            crate::nvenc::RecoveryPlan::Invalidate => Some(0),
            crate::nvenc::RecoveryPlan::IntraWave(frames) => Some(frames.max(1)),
            crate::nvenc::RecoveryPlan::None | crate::nvenc::RecoveryPlan::Idr => None,
        }
    }

    /// `None` encodes the last converted frame again, so an idle desktop can still answer a keyframe request.
    /// The PC cursor is never drawn into this stream: the client renders
    /// it locally from the cursor shape/position messages, so it cannot
    /// smear through the video or leave a compression trail.
    /// Converts a desktop frame into the NV12 surface the encoder is not
    /// reading. Under a game the copy and conversion wait about 4.5 ms for
    /// the GPU; doing them while the previous frame encodes hides that wait.
    pub fn prepare(&mut self, desktop: &ID3D11Texture2D) -> Result<()> {
        let reading = |slot: usize| self.in_flight.iter().any(|flight| flight.slot == slot);
        let slot = (0..SURFACES)
            .map(|step| (self.slot + 1 + step) % SURFACES)
            .find(|slot| !reading(*slot))
            .context("every NV12 surface is in the encoder")?;
        unsafe {
            self.context.CopyResource(&self.owned_bgra, desktop);
            if !self.probed && crate::devlog::requested() {
                self.probed = true;
                self.probe_conversion();
            }
            if !self.use_cpu && self.processor_blit(slot).is_err() {
                self.use_cpu = true;
                crate::devlog::action("NV12 path CPU fallback");
            }
            if self.use_cpu {
                self.cpu_nv12(desktop, slot)?;
            }
            self.context.Flush();
        }
        self.slot = slot;
        self.captured_us = wall_us();
        Ok(())
    }

    /// The encoder cannot take `submit` until a frame is collected: it is
    /// full, or the newest converted frame is already one it is reading.
    pub fn busy(&self) -> bool {
        self.in_flight.len() >= self.depth || self.in_flight.iter().any(|flight| flight.slot == self.slot)
    }

    /// Some frame is still being encoded.
    pub fn in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Blocks until the oldest frame in the encoder is done, at most
    /// `timeout_ms`. `None` when the backend has no completion event to wait
    /// on (Media Foundation), so the caller polls instead.
    pub fn wait_output(&mut self, timeout_ms: u32) -> Option<bool> {
        match &mut self.backend {
            Backend::Nvenc(session) => Some(session.wait(timeout_ms)),
            Backend::Mf(_) => None,
        }
    }

    /// Hands the newest converted frame to the encoder. With no new frame
    /// since the last call it encodes that one again, so an idle desktop
    /// can still answer a keyframe request. Call only while not `busy`.
    /// The PC cursor is never drawn into this stream: the client renders
    /// it locally from the cursor shape/position messages, so it cannot
    /// smear through the video or leave a compression trail.
    pub fn submit(&mut self, force_key: bool) -> Result<()> {
        if self.busy() {
            anyhow::bail!("encoder already has a frame");
        }
        unsafe {
            if self.gpu_fence {
                self.wait_gpu_idle();
            }
            let started = Instant::now();
            let ready;
            let mut recovery_frames = None;
            match &mut self.backend {
                Backend::Mf(mf) => {
                    if force_key {
                        set_u32(&mf.transform, &CODECAPI_AVEncVideoForceKeyFrame, 1);
                    }
                    // The previous frame already consumed METransformNeedInput. Waiting again blocks forever.
                    if !mf.need_input {
                        wait_kind(&mf.events, METransformNeedInput.0 as u32).context("need input")?;
                    }
                    ready = Instant::now();
                    mf.need_input = false;
                    let sample = gpu_sample(&self.nv12[self.slot], self.pts, self.fps)?;
                    self.pts += 10_000_000 / i64::from(self.fps.max(1));
                    mf.transform.ProcessInput(0, &sample, 0).context("ProcessInput")?;
                }
                Backend::Nvenc(session) => {
                    ready = started;
                    session.submit(self.slot, force_key, self.captured_us)?;
                    recovery_frames = Self::recovery_mark(session.last_applied_recovery());
                }
            }
            let submitted = Instant::now();
            self.stages.need_input_us += ready.duration_since(started).as_micros() as u64;
            self.stages.submit_us += submitted.duration_since(ready).as_micros() as u64;
            self.in_flight.push_back(InFlight {
                slot: self.slot,
                keyframe: force_key,
                captured_us: self.captured_us,
                submitted,
                nal: Vec::new(),
                repeat: std::mem::take(&mut self.repeat_next),
                recovery_frames,
            });
        }
        Ok(())
    }

    /// The frame in the encoder once it is finished. `wait` blocks until
    /// then; otherwise this returns `None` while the encoder is still working.
    pub fn collect(&mut self, wait: bool) -> Result<Option<EncodedFrame>> {
        let mf = match &mut self.backend {
            Backend::Mf(mf) => mf,
            Backend::Nvenc(session) => {
                if self.in_flight.is_empty() {
                    return Ok(None);
                }
                let Some(done) = session.collect(wait)? else { return Ok(None) };
                let flight = self.in_flight.pop_front().expect("frame in flight");
                crate::linkstats::note_encode(done.submitted.elapsed());
                self.stages.note_output(done.submitted.elapsed());
                return Ok(Some(EncodedFrame {
                    keyframe: done.keyframe || flight.keyframe,
                    width: self.width,
                    height: self.height,
                    data: done.data,
                    capture_us: done.captured_us,
                    qp: Some(done.avg_qp),
                    repeat: flight.repeat,
                    recovery_frames: flight.recovery_frames,
                }));
            }
        };
        loop {
            let Some(flight) = self.in_flight.front_mut() else { return Ok(None) };
            let kind = if wait { Some(next_event(&mf.events)?) } else { poll_event(&mf.events)? };
            let Some(kind) = kind else { return Ok(None) };
            if kind == METransformHaveOutput.0 as u32 {
                let (bytes, clean) = pull_output(&mf.transform, 0)?;
                if clean {
                    flight.keyframe = true;
                }
                flight.nal.extend_from_slice(&bytes);
            } else if kind == METransformNeedInput.0 as u32 {
                mf.need_input = true;
            } else {
                continue;
            }
            if flight.nal.is_empty() || !mf.need_input {
                continue;
            }
            let flight = self.in_flight.pop_front().expect("frame in flight");
            crate::linkstats::note_encode(flight.submitted.elapsed());
            self.stages.note_output(flight.submitted.elapsed());
            let data = finish_access_unit(&mf.sequence_header, &flight.nal, flight.keyframe);
            return Ok(Some(EncodedFrame {
                keyframe: flight.keyframe,
                width: self.width,
                height: self.height,
                data,
                capture_us: flight.captured_us,
                qp: None,
                repeat: flight.repeat,
                recovery_frames: flight.recovery_frames,
            }));
        }
    }

    /// Compare the desktop-to-NV12 conversion against the full-range BT.709
    /// formula. Playback is what the encoder uses today. The other two rows
    /// turn auto processing off, and the last also asks for the quality path.
    fn probe_conversion(&self) {
        let Ok(bgra) = self.read_owned_bgra() else {
            crate::devlog::error("conversion probe could not read the desktop");
            return;
        };
        let modes = [
            ("playback", D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, None),
            ("playback-off", D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, Some(false)),
            ("quality-off", D3D11_VIDEO_USAGE_OPTIMAL_QUALITY, Some(false)),
        ];
        for (name, usage, auto) in modes {
            match self.sample_conversion(&bgra, usage, auto) {
                Ok((luma, luma_max, chroma, chroma_max)) => crate::devlog::action(format!(
                    "conversion {name} luma-mae={luma:.3} luma-max={luma_max} chroma-mae={chroma:.3} chroma-max={chroma_max}"
                )),
                Err(err) => crate::devlog::error(format!("conversion {name}: {err:#}")),
            }
        }
        if let Ok(texture) = self.convert_desktop(D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, None) {
            match unsafe { self.context.GetDevice() } {
                Ok(device) => match read_nv12(&device, &self.context, &texture, self.width, self.height) {
                    Ok((y, uv)) => {
                        let mut packed = Vec::with_capacity(y.len() + uv.len());
                        packed.extend_from_slice(&y);
                        packed.extend_from_slice(&uv);
                        let pitch = bgra.len() / self.src_height.max(1) as usize;
                        compare_stills(
                            &bgra,
                            pitch,
                            self.src_width,
                            self.src_height,
                            &y,
                            &packed,
                            self.width,
                            self.height,
                            self.fps.max(1),
                            self.bitrate,
                        );
                    }
                    Err(err) => crate::devlog::error(format!("still read: {err:#}")),
                },
                Err(err) => crate::devlog::error(format!("still device: {err:#}")),
            }
        }
    }

    /// Dev measurement: block until the copy and conversion have run on the GPU.
    fn wait_gpu_idle(&mut self) {
        unsafe {
            let started = Instant::now();
            let Ok(device) = self.context.GetDevice() else { return };
            let desc = D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 };
            let mut query = None;
            if device.CreateQuery(&desc, Some(&mut query)).is_err() {
                return;
            }
            let Some(query) = query else { return };
            self.context.End(&query);
            self.context.Flush();
            let mut done = 0u32;
            while self.context.GetData(&query, Some((&mut done as *mut u32).cast()), 4, 0).is_err() || done == 0 {
                if started.elapsed() > Duration::from_millis(100) {
                    break;
                }
                std::thread::yield_now();
            }
            self.stages.gpu_us += started.elapsed().as_micros() as u64;
        }
    }

    fn read_owned_bgra(&self) -> Result<Vec<u8>> {
        unsafe {
            self.context.CopyResource(&self.staging, &self.owned_bgra);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("map desktop for conversion probe")?;
            let pitch = mapped.RowPitch as usize;
            let bytes = pitch.saturating_mul(self.src_height as usize);
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, bytes);
            let copy = src.to_vec();
            self.context.Unmap(&self.staging, 0);
            Ok(copy)
        }
    }

    fn sample_conversion(&self, bgra: &[u8], usage: D3D11_VIDEO_USAGE, auto: Option<bool>) -> Result<(f32, u32, f32, u32)> {
        let nv12 = self.convert_desktop(usage, auto)?;
        let device = unsafe { self.context.GetDevice() }.context("device")?;
        let (y, uv) = read_nv12(&device, &self.context, &nv12, self.width, self.height)?;
        let pitch = bgra.len() / self.src_height.max(1) as usize;
        Ok(conversion_error(
            bgra,
            pitch,
            self.src_width,
            self.src_height,
            &y,
            &uv,
            self.width,
            self.height,
        ))
    }

    fn convert_desktop(&self, usage: D3D11_VIDEO_USAGE, auto: Option<bool>) -> Result<ID3D11Texture2D> {
        unsafe {
            let device = self.context.GetDevice().context("device")?;
            let fps = self.fps.max(1);
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
                InputWidth: self.src_width,
                InputHeight: self.src_height,
                OutputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
                OutputWidth: self.width,
                OutputHeight: self.height,
                Usage: usage,
            };
            let enumerator = self
                .video
                .CreateVideoProcessorEnumerator(&content)
                .context("conversion enumerator")?;
            let processor = self
                .video
                .CreateVideoProcessor(&enumerator, 0)
                .context("conversion processor")?;
            let nv12 = texture(
                &device,
                self.width,
                self.height,
                DXGI_FORMAT_NV12,
                D3D11_BIND_RENDER_TARGET.0 as u32,
            )?;
            let mut out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC::default();
            out_desc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            let mut output_slot = None;
            self.video
                .CreateVideoProcessorOutputView(&nv12, &enumerator, &out_desc, Some(&mut output_slot))
                .context("conversion output")?;
            let output_view = output_slot.context("conversion output view")?;
            if let Some(ctx) = &self.video_context1 {
                ctx.VideoProcessorSetStreamColorSpace1(&processor, 0, self.input_space);
                ctx.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709);
            }
            if let Some(auto) = auto {
                self.video_context
                    .VideoProcessorSetStreamAutoProcessingMode(&processor, 0, auto);
            }
            let src = RECT {
                left: 0,
                top: 0,
                right: self.src_width as i32,
                bottom: self.src_height as i32,
            };
            let dst = RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            };
            self.video_context
                .VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src));
            self.video_context
                .VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst));
            let mut in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC::default();
            in_desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
            let mut input_slot = None;
            self.video
                .CreateVideoProcessorInputView(&self.owned_bgra, &enumerator, &in_desc, Some(&mut input_slot))?;
            let input_view = input_slot.context("conversion input")?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM::default();
            stream.Enable = true.into();
            stream.pInputSurface = std::mem::ManuallyDrop::new(Some(input_view));
            let mut streams = [stream];
            let blt = self
                .video_context
                .VideoProcessorBlt(&processor, &output_view, 0, &streams);
            release_input_surface(&mut streams[0]);
            blt.context("conversion blit")?;
            Ok(nv12)
        }
    }

    fn processor_blit(&mut self, slot: usize) -> Result<()> {
        unsafe {
            let input_view = self.input_view.clone();
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM::default();
            stream.Enable = true.into();
            stream.pInputSurface = std::mem::ManuallyDrop::new(Some(input_view));
            let mut streams = [stream];
            let blt = self.video_context.VideoProcessorBlt(
                &self.processor,
                &self.output_view[slot],
                0,
                &streams,
            );
            release_input_surface(&mut streams[0]);
            blt?;
        }
        Ok(())
    }


    fn cpu_nv12(&self, desktop: &ID3D11Texture2D, slot: usize) -> Result<()> {
        unsafe {
            self.context.CopyResource(&self.staging, desktop);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("map desktop")?;
            let pitch = mapped.RowPitch as usize;
            let height = self.src_height as usize;
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * height);
            let mut y = vec![0u8; self.width as usize * self.height as usize];
            let mut uv = vec![0u8; self.width as usize * self.height as usize / 2];
            bgra_to_nv12(
                src,
                pitch,
                self.src_width,
                self.src_height,
                &mut y,
                &mut uv,
                self.width,
                self.height,
            );
            self.context.Unmap(&self.staging, 0);
            self.context.UpdateSubresource(
                &self.nv12[slot],
                0,
                None,
                y.as_ptr().cast(),
                self.width,
                self.width * self.height,
            );
            self.context.UpdateSubresource(
                &self.nv12[slot],
                1,
                None,
                uv.as_ptr().cast(),
                self.width,
                self.width * self.height / 2,
            );
        }
        Ok(())
    }
}

/// `pInputSurface` does not release its view. Drop the one parked for a blit.
fn release_input_surface(stream: &mut D3D11_VIDEO_PROCESSOR_STREAM) {
    release_manual(&mut stream.pInputSurface);
}

fn release_manual<T>(slot: &mut std::mem::ManuallyDrop<Option<T>>) {
    drop(std::mem::ManuallyDrop::into_inner(std::mem::replace(
        slot,
        std::mem::ManuallyDrop::new(None),
    )));
}

/// The Media Foundation encoder for the NV12 surfaces. Fallback when NVENC is off or missing.
unsafe fn open_mf(capture: &Capture, codec: u8, fps: u32, initial_bitrate: u32) -> Result<(MfSession, String, bool)> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    MFStartup(MF_VERSION, MFSTARTUP_FULL).context("MFStartup")?;
    let mut token = 0u32;
    let mut manager = None;
    MFCreateDXGIDeviceManager(&mut token, &mut manager).context("DXGI device manager")?;
    let manager = manager.context("device manager")?;
    let unknown: windows::core::IUnknown = capture.device.cast()?;
    manager.ResetDevice(&unknown, token).context("ResetDevice")?;

    let (transform, name) = activate_encoder(codec)?;
    let ltr_supported = probe_codec_api(&transform);
    let events: IMFMediaEventGenerator = transform.cast().context("encoder events")?;
    // Built now so an error below drops it, which shuts the encoder down.
    let mut session = MfSession { transform: transform.clone(), events, sequence_header: Vec::new(), need_input: false };
    let attrs = transform.GetAttributes().context("encoder attributes")?;
    if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
        attrs
            .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
            .context("async unlock")?;
    }
    attrs.SetUINT32(&MF_LOW_LATENCY, 1).ok();
    transform
        .ProcessMessage(
            MFT_MESSAGE_SET_D3D_MANAGER,
            Interface::as_raw(&manager) as usize,
        )
        .context("SET_D3D_MANAGER")?;
    set_codec_api(&transform, initial_bitrate, fps);

    let width = capture.enc_width;
    let height = capture.enc_height;
    let out_format = output_format(codec);
    let out_type = video_type(out_format, width, height, true, fps)?;
    // Full-range BT.709 end to end (Q2).
    out_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, 1).ok();
    transform
        .SetOutputType(0, &out_type, 0)
        .context("encoder output type")?;
    let in_type = video_type(&MFVideoFormat_NV12, width, height, false, fps)?;
    // NVIDIA's HEVC MFT rejects a bare NV12 input (0xC00D36B4) once the
    // output type advertises full range. The input has to carry the
    // same MFNominalRange_0_255 (1). Limited range (2) is rejected
    // against this output. Stride, matrix, primaries, transfer, and
    // aperture stay unset: that is the type the encoder offers back
    // from GetInputAvailableType. Desktop Duplication is RGB, not
    // NV12; the video processor still converts BGRA to full-range
    // BT.709 NV12 before this type is used.
    in_type
        .SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, 1)
        .context("NV12 nominal range")?;
    transform
        .SetInputType(0, &in_type, 0)
        .context("NV12 input type")?;
    session.sequence_header = read_sequence_header(&out_type);
    transform
        .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
        .ok();
    transform
        .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        .ok();
    Ok((session, name, ltr_supported))
}

pub fn write_decoded_png(bitstream: &[u8], width: u32, height: u32, path: &Path) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        let decoders = enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            &MFVideoFormat_HEVC,
            &MFVideoFormat_NV12,
        )?;
        let mut last = String::from("no HEVC decoder");
        for activate in &decoders {
            let name = friendly(activate);
            match decode_keyframe(activate, bitstream, width, height, &MFVideoFormat_HEVC) {
                Ok((nv12, stride)) => {
                    crate::devlog::action(format!(
                        "decoded-back via {name} stride={stride} bytes={}",
                        nv12.len()
                    ));
                    let rgb = nv12_to_rgb(&nv12, width, height, stride);
                    return write_png(path, width, height, &rgb);
                }
                Err(err) => last = format!("{last} | {name}: {err:#}"),
            }
        }
        anyhow::bail!(last)
    }
}

fn decode_keyframe(
    activate: &IMFActivate,
    bitstream: &[u8],
    width: u32,
    height: u32,
    format: &windows::core::GUID,
) -> Result<(Vec<u8>, u32)> {
    unsafe {
        let decoder: IMFTransform = activate.ActivateObject().context("activate decoder")?;
        let _shutdown = ShutdownOnDrop(decoder.clone());
        let mut async_mft = false;
        if let Ok(attrs) = decoder.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).context("async unlock")?;
                async_mft = true;
            }
        }
        let in_type = video_type(format, width, height, false, 60)?;
        decoder.SetInputType(0, &in_type, 0).context("decoder input")?;
        let out_type = video_type(&MFVideoFormat_NV12, width, height, false, 60)?;
        decoder.SetOutputType(0, &out_type, 0).context("decoder output")?;
        decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ok();
        decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ok();
        let events = decoder.cast::<IMFMediaEventGenerator>().ok();
        if let Some(events) = events.as_ref() {
            if let Err(err) = wait_kind(events, METransformNeedInput.0 as u32) {
                if !async_mft {
                    let sample = memory_sample(bitstream, 0)?;
                    sample.SetUINT32(&MFSampleExtension_CleanPoint, 1).ok();
                    decoder.ProcessInput(0, &sample, 0).context("decoder input sample")?;
                    let frame = take_decoded_frame(&decoder, width, height)
                        .with_context(|| format!("async={async_mft} events: {err:#}"))?
                        .context("decoder produced no frame")?;
                    let stride = output_stride(&decoder, width, frame.len(), height);
                    return Ok((frame, stride));
                }
            }
        }
        let sample = memory_sample(bitstream, 0)?;
        sample.SetUINT32(&MFSampleExtension_CleanPoint, 1).ok();
        decoder.ProcessInput(0, &sample, 0).context("decoder input sample")?;
        let Some(events) = events.as_ref() else {
            match take_decoded_frame(&decoder, width, height) {
                Ok(Some(frame)) => {
                    let stride = output_stride(&decoder, width, frame.len(), height);
                    return Ok((frame, stride));
                }
                Ok(None) => {}
                Err(err) => {
                    let text = format!("{err:#}");
                    let needs_more = text.contains("0xC00D6D72") || text.contains("more input");
                    if !needs_more {
                        return Err(err);
                    }
                    let follow = memory_sample(bitstream, 10_000_000 / 60)?;
                    follow.SetUINT32(&MFSampleExtension_CleanPoint, 0).ok();
                    decoder.ProcessInput(0, &follow, 0).context("decoder follow-up sample")?;
                }
            }
            decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).ok();
            decoder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).ok();
            let frame = take_decoded_frame(&decoder, width, height)?.context("decoder produced no frame")?;
            let stride = output_stride(&decoder, width, frame.len(), height);
            return Ok((frame, stride));
        };
        let mut drained = false;
        let mut kinds = Vec::new();
        for _ in 0..12 {
            let kind = next_event(events).context("decoder event")?;
            kinds.push(kind);
            if kind == METransformNeedInput.0 as u32 && !drained {
                drained = true;
                decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).ok();
                decoder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).ok();
                continue;
            }
            if kind == METransformHaveOutput.0 as u32 {
                match take_decoded_frame(&decoder, width, height) {
                    Ok(Some(frame)) => {
                    let stride = output_stride(&decoder, width, frame.len(), height);
                    return Ok((frame, stride));
                }
                    Ok(None) => continue,
                    Err(err) => {
                        let text = format!("{err:#}");
                        let needs_more = text.contains("0xC00D6D72") || text.contains("more input");
                        if needs_more {
                            continue;
                        }
                        return Err(err);
                    }
                }
            }
        }
        anyhow::bail!("decoder produced no frame events={kinds:?}")
    }
}

fn take_decoded_frame(decoder: &IMFTransform, width: u32, height: u32) -> Result<Option<Vec<u8>>> {
    let mut provide = width.saturating_mul(height).saturating_mul(3) / 2;
    for _ in 0..4 {
        let info = unsafe { decoder.GetOutputStreamInfo(0).unwrap_or(MFT_OUTPUT_STREAM_INFO::default()) };
        let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
        let bytes = if provides { 0 } else { info.cbSize.max(provide) };
        match pull_output(decoder, bytes) {
            Ok((frame, _)) if frame.len() > 64 => return Ok(Some(frame)),
            Ok(_) => return Ok(None),
            Err(err) => {
                let text = format!("{err:#}");
                if text.contains("CopyDecodedFrame") {
                    if let Ok((frame, _)) = pull_2d(decoder, width, height) {
                        if frame.len() > 64 {
                            return Ok(Some(frame));
                        }
                    }
                }
                let too_small = text.contains("0xC00D36B1") || text.contains("too small");
                if too_small && !provides {
                    let grown = info
                        .cbSize
                        .max(provide.saturating_mul(2))
                        .max(width.saturating_mul(height).saturating_mul(2));
                    if grown > provide {
                        provide = grown;
                        continue;
                    }
                }
                return Err(err).context(format!(
                    "decoder output cb={} flags={}",
                    info.cbSize, info.dwFlags
                ));
            }
        }
    }
    Ok(None)
}

/// Hardware encoders this PC can actually open. AV1 is included only when
/// a hardware AV1 encoder is registered.
pub fn available_hardware_codecs() -> Vec<u8> {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
    let mut found = Vec::new();
    if hardware_encoder_present(&MFVideoFormat_HEVC) {
        found.push(CODEC_HEVC);
    }
    if hardware_encoder_present(&MFVideoFormat_H264) {
        found.push(CODEC_H264);
    }
    if hardware_encoder_present(&MFVideoFormat_AV1) {
        found.push(CODEC_AV1);
    }
    found
}

fn hardware_encoder_present(format: &windows::core::GUID) -> bool {
    enum_mfts(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        &MFVideoFormat_NV12,
        format,
    )
    .map(|list| !list.is_empty())
    .unwrap_or(false)
}

/// HEVC Main is 1. H.264 High is 100. AV1 Main is 0.
fn output_profile(subtype: &windows::core::GUID) -> u32 {
    if subtype == &MFVideoFormat_H264 {
        100
    } else if subtype == &MFVideoFormat_AV1 {
        0
    } else {
        1
    }
}

fn output_format(codec: u8) -> &'static windows::core::GUID {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264};
    if codec == CODEC_H264 {
        &MFVideoFormat_H264
    } else if codec == CODEC_AV1 {
        &MFVideoFormat_AV1
    } else {
        &MFVideoFormat_HEVC
    }
}

fn activate_encoder(codec: u8) -> Result<(IMFTransform, String)> {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264};
    let (format, want) = if codec == CODEC_H264 {
        (&MFVideoFormat_H264, "NVIDIA H.264")
    } else if codec == CODEC_AV1 {
        (&MFVideoFormat_AV1, "AV1")
    } else {
        (&MFVideoFormat_HEVC, "NVIDIA HEVC")
    };
    let activates = enum_mfts(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        &MFVideoFormat_NV12,
        format,
    )?;
    if activates.is_empty() {
        anyhow::bail!("no Media Foundation encoder for codec {codec}");
    }
    let mut chosen = 0usize;
    let mut names = Vec::new();
    for (index, activate) in activates.iter().enumerate() {
        let name = friendly(activate);
        if name.contains(want) {
            chosen = index;
        }
        names.push(name);
    }
    let transform = unsafe { activates[chosen].ActivateObject::<IMFTransform>()? };
    Ok((transform, names[chosen].clone()))
}

fn activate_hevc_encoder() -> Result<(IMFTransform, String)> {
    activate_encoder(framedesktop_protocol::CODEC_HEVC)
}

/// Step-0 probe: log which recovery / rate-control properties the encoder
/// supports. Returns true when long-term references are supported.
fn probe_codec_api(transform: &IMFTransform) -> bool {
    unsafe {
        let Ok(codec) = transform.cast::<ICodecAPI>() else {
            return false;
        };
        let checks: [(&str, &windows::core::GUID); 8] = [
            ("ltr-buffer", &CODECAPI_AVEncVideoLTRBufferControl),
            ("ltr-mark", &CODECAPI_AVEncVideoMarkLTRFrame),
            ("ltr-use", &CODECAPI_AVEncVideoUseLTRFrame),
            ("min-qp", &CODECAPI_AVEncVideoMinQP),
            ("max-qp", &CODECAPI_AVEncVideoMaxQP),
            ("buffer-size", &CODECAPI_AVEncCommonBufferSize),
            ("max-ref", &CODECAPI_AVEncVideoMaxNumRefFrame),
            ("quality-vs-speed", &CODECAPI_AVEncCommonQualityVsSpeed),
        ];
        let mut ltr = true;
        for (name, key) in checks {
            let supported = codec.IsSupported(key).is_ok();
            crate::devlog::action(format!("codec probe {name} supported={supported}"));
            if name.starts_with("ltr") && !supported {
                ltr = false;
            }
        }
        crate::state::LTR_SUPPORTED.store(ltr, std::sync::atomic::Ordering::Relaxed);
        if ltr {
            // Two long-term reference slots, when supported (S1 part 3).
            set_u32(transform, &CODECAPI_AVEncVideoLTRBufferControl, 2);
        }
        ltr
    }
}

fn enum_mfts(
    category: windows::core::GUID,
    flags: MFT_ENUM_FLAG,
    input: &windows::core::GUID,
    output: &windows::core::GUID,
) -> Result<Vec<IMFActivate>> {
    unsafe {
        let input_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: *input,
        };
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: *output,
        };
        let mut raw = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            category,
            flags,
            Some(&input_info),
            Some(&output_info),
            &mut raw,
            &mut count,
        )?;
        if raw.is_null() || count == 0 {
            return Ok(Vec::new());
        }
        // Take the references the array owns; cloning would add one that is never released.
        let slice = std::slice::from_raw_parts_mut(raw, count as usize);
        let list: Vec<IMFActivate> = slice.iter_mut().filter_map(Option::take).collect();
        CoTaskMemFree(Some(raw as *const _));
        Ok(list)
    }
}

fn friendly(activate: &IMFActivate) -> String {
    unsafe {
        let mut pw = PWSTR::null();
        let mut len = 0u32;
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pw, &mut len)
            .is_err()
        {
            return String::from("encoder");
        }
        let name = pw.to_string().unwrap_or_else(|_| String::from("encoder"));
        CoTaskMemFree(Some(pw.as_ptr() as *const _));
        name
    }
}

fn video_type(subtype: &windows::core::GUID, width: u32, height: u32, bitrate: bool, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps.max(1)) << 32) | 1)?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64) << 32 | 1)?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        if bitrate {
            kind.SetUINT32(&MF_MT_AVG_BITRATE, crate::state::BITRATE_BPS.load(std::sync::atomic::Ordering::Relaxed))?;
            // Profile 1 is HEVC Main. H.264 reads that as an illegal profile and
            // rejects the type against the D3D device, which stops the picture.
            kind.SetUINT32(&MF_MT_MPEG2_PROFILE, output_profile(subtype))?;
        }
        Ok(kind)
    }
}

fn read_sequence_header(kind: &IMFMediaType) -> Vec<u8> {
    unsafe {
        let Ok(size) = kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else {
            return Vec::new();
        };
        if size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        if kind.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None).is_err() {
            return Vec::new();
        }
        buf
    }
}

const QUALITY_VS_SPEED: u32 = 100;

/// Rate-control buffer in frames of bits. 0 leaves the encoder default.
pub(crate) fn vbv_frames() -> u32 {
    dev_knob("FRAME_DESKTOP_VBV").unwrap_or(VBV_FRAMES)
}

/// One frame of bits. The default buffer let a frame after a quiet stretch
/// spend banked bits (up to 500 KB), which took 25 ms to pace out and made
/// the capture skip the frames behind it.
const VBV_FRAMES: u32 = 1;

/// Rate-control buffer, bits, for `frames` frames at `bitrate` and `fps`.
pub fn vbv_bits(bitrate: u32, fps: u32, frames: u32) -> u32 {
    (u64::from(bitrate) * u64::from(frames) / u64::from(fps.max(1))).min(u64::from(u32::MAX)) as u32
}

fn set_vbv(transform: &IMFTransform, bitrate: u32, fps: u32) {
    let frames = vbv_frames();
    if frames == 0 {
        return;
    }
    let bits = vbv_bits(bitrate, fps, frames);
    let ok = set_u32(transform, &CODECAPI_AVEncCommonBufferSize, bits);
    crate::devlog::action(format!("encoder vbv {frames} frames {bits} bits accepted={ok}"));
}

fn set_codec_api(transform: &IMFTransform, bitrate: u32, fps: u32) {
    let mode = dev_knob("FRAME_DESKTOP_RC").unwrap_or(0);
    let mode_ok = set_u32(transform, &CODECAPI_AVEncCommonRateControlMode, mode);
    set_u32(transform, &CODECAPI_AVEncCommonMeanBitRate, bitrate);
    set_vbv(transform, bitrate, fps);
    if let Some(passes) = dev_knob("FRAME_DESKTOP_PASSES") {
        let ok = set_u32(transform, &CODECAPI_AVEncCommonMultipassMode, passes);
        crate::devlog::action(format!("encoder multipass {passes} accepted={ok}"));
    }
    if mode != 0 {
        crate::devlog::action(format!("encoder rate control {mode} accepted={mode_ok}"));
    }
    set_u32(transform, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
    // No periodic keyframes (S1): recovery frames replace them. A very large
    // GOP stands in for infinite; the 30 s safety IDR is driven by feedback age.
    set_u32(transform, &CODECAPI_AVEncMPVGOPSize, 1_000_000);
    set_bool(transform, &CODECAPI_AVLowLatencyMode);
    // 0 is the fastest encode, 100 is the highest quality this rate allows.
    let speed = quality_vs_speed();
    let quality = set_u32(transform, &CODECAPI_AVEncCommonQualityVsSpeed, speed);
    crate::devlog::action(format!("encoder quality-vs-speed {speed} accepted={quality}"));
}

/// Quality-vs-speed for the live encoder. `--dev` may override it with
/// FRAME_DESKTOP_QVS to measure encode time against picture quality.
fn quality_vs_speed() -> u32 {
    dev_knob("FRAME_DESKTOP_QVS").map(|v| v.min(100)).unwrap_or(QUALITY_VS_SPEED)
}

fn set_u32(transform: &IMFTransform, key: &windows::core::GUID, value: u32) -> bool {
    unsafe {
        let Ok(codec) = transform.cast::<ICodecAPI>() else {
            return false;
        };
        let variant = variant_u32(value);
        codec.SetValue(key, &variant).is_ok()
    }
}

fn set_bool(transform: &IMFTransform, key: &windows::core::GUID) {
    unsafe {
        let Ok(codec) = transform.cast::<ICodecAPI>() else {
            return;
        };
        let variant = variant_bool();
        let _ = codec.SetValue(key, &variant);
    }
}

fn variant_u32(value: u32) -> VARIANT {
    unsafe {
        let mut variant = std::mem::zeroed::<VARIANT>();
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = value;
        variant
    }
}

fn variant_bool() -> VARIANT {
    unsafe {
        let mut variant = std::mem::zeroed::<VARIANT>();
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_TRUE;
        variant
    }
}

fn gpu_sample(texture: &ID3D11Texture2D, pts: i64, fps: u32) -> Result<IMFSample> {
    unsafe {
        let unknown: windows::core::IUnknown = texture.cast()?;
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &unknown, 0, false)
            .context("DXGI surface buffer")?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(10_000_000 / i64::from(fps.max(1)))?;
        Ok(sample)
    }
}

fn memory_sample(bytes: &[u8], pts: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut ptr = std::ptr::null_mut();
        let mut max = 0u32;
        let mut current = 0u32;
        buffer.Lock(&mut ptr, Some(&mut max), Some(&mut current))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(10_000_000 / 60)?;
        Ok(sample)
    }
}

fn wait_kind(events: &IMFMediaEventGenerator, want: u32) -> Result<()> {
    for _ in 0..8 {
        let kind = next_event(events)?;
        if kind == want {
            return Ok(());
        }
    }
    anyhow::bail!("encoder event {want} did not arrive")
}

fn next_event(events: &IMFMediaEventGenerator) -> Result<u32> {
    let start = Instant::now();
    loop {
        if let Some(kind) = poll_event(events)? {
            return Ok(kind);
        }
        if start.elapsed() > Duration::from_secs(1) {
            anyhow::bail!("encoder event timed out");
        }
        std::thread::sleep(Duration::from_micros(250));
    }
}

/// The next encoder event if one is queued.
fn poll_event(events: &IMFMediaEventGenerator) -> Result<Option<u32>> {
    match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
        Ok(event) => Ok(Some(unsafe { event.GetType() }?)),
        Err(err) if err.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn pull_output(transform: &IMFTransform, provide_bytes: u32) -> Result<(Vec<u8>, bool)> {
    unsafe {
        let mut buffers = [std::mem::zeroed::<MFT_OUTPUT_DATA_BUFFER>()];
        if provide_bytes > 0 {
            if let Ok(sample) = memory_sample(&vec![0u8; provide_bytes as usize], 0) {
                buffers[0].pSample = std::mem::ManuallyDrop::new(Some(sample));
            }
        }
        let mut status = 0u32;
        if let Err(err) = transform.ProcessOutput(0, &mut buffers, &mut status) {
            if err.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                let kind = transform.GetOutputAvailableType(0, 0)?;
                transform.SetOutputType(0, &kind, 0)?;
                return pull_output(transform, provide_bytes);
            }
            return Err(err).context("ProcessOutput");
        }
        let sample = Option::<IMFSample>::clone(&buffers[0].pSample).context("no output sample")?;
        let clean = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut ptr = std::ptr::null_mut();
        let mut max = 0u32;
        let mut current = 0u32;
        buffer.Lock(&mut ptr, Some(&mut max), Some(&mut current))?;
        let bytes = std::slice::from_raw_parts(ptr, current as usize).to_vec();
        buffer.Unlock()?;
        Ok((bytes, clean))
    }
}

/// Microsoft's H.264 decoder copies into a 2D buffer and rejects a flat one.
fn pull_2d(transform: &IMFTransform, width: u32, height: u32) -> Result<(Vec<u8>, bool)> {
    unsafe {
        let buffer = MFCreate2DMediaBuffer(width, height, u32::from_le_bytes(*b"NV12"), false).context("2d buffer")?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        let mut buffers = [std::mem::zeroed::<MFT_OUTPUT_DATA_BUFFER>()];
        buffers[0].pSample = std::mem::ManuallyDrop::new(Some(sample));
        let mut status = 0u32;
        transform.ProcessOutput(0, &mut buffers, &mut status).context("2d ProcessOutput")?;
        let sample = Option::<IMFSample>::clone(&buffers[0].pSample).context("2d sample")?;
        let clean = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let buffer = sample.ConvertToContiguousBuffer()?;
        let image: IMF2DBuffer = buffer.cast().context("2d image")?;
        let mut ptr = std::ptr::null_mut();
        let mut pitch = 0i32;
        image.Lock2D(&mut ptr, &mut pitch).context("2d lock")?;
        let pitch_n = pitch.unsigned_abs() as usize;
        let rows = height as usize + height as usize / 2;
        let raw = std::slice::from_raw_parts(ptr, pitch_n.saturating_mul(rows));
        let mut tight = vec![0u8; width as usize * rows];
        let row_bytes = width as usize;
        if pitch_n >= row_bytes {
            for row in 0..rows {
                let from = row * pitch_n;
                let to = row * row_bytes;
                tight[to..to + row_bytes].copy_from_slice(&raw[from..from + row_bytes]);
            }
        }
        image.Unlock2D()?;
        Ok((tight, clean))
    }
}

fn staging_texture(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        texture.context("staging texture")
    }
}

fn read_nv12(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    src: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.context("nv12 staging")?;
        context.CopyResource(&staging, src);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .context("map nv12")?;
        let pitch = mapped.RowPitch as usize;
        let y_rows = height as usize;
        let uv_rows = y_rows / 2;
        let y_bytes = pitch.saturating_mul(y_rows);
        let total = y_bytes.saturating_add(pitch.saturating_mul(uv_rows));
        let raw = std::slice::from_raw_parts(mapped.pData as *const u8, total);
        let mut y = vec![0u8; width as usize * y_rows];
        let mut uv = vec![0u8; width as usize * uv_rows];
        for row in 0..y_rows {
            let from = row * pitch;
            let to = row * width as usize;
            y[to..to + width as usize].copy_from_slice(&raw[from..from + width as usize]);
        }
        for row in 0..uv_rows {
            let from = y_bytes + row * pitch;
            let to = row * width as usize;
            uv[to..to + width as usize].copy_from_slice(&raw[from..from + width as usize]);
        }
        context.Unmap(&staging, 0);
        Ok((y, uv))
    }
}

/// Encode one still with each hardware codec and score the decode against
/// the NV12 that went in, plus against the desktop. `--dev` only.
fn compare_stills(
    bgra: &[u8],
    pitch: usize,
    src_w: u32,
    src_h: u32,
    source_y: &[u8],
    packed: &[u8],
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
) {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
    type Still = fn(u8, &[u8], u32, u32, u32, u32) -> Result<(String, Vec<u8>)>;
    let mf: Still = encode_still;
    let nv: Still = crate::nvenc::encode_still;
    let codecs = [
        ("hevc", CODEC_HEVC, mf),
        ("h264", CODEC_H264, mf),
        ("av1", CODEC_AV1, mf),
        ("nv-hevc", CODEC_HEVC, nv),
        ("nv-h264", CODEC_H264, nv),
        ("nv-av1", CODEC_AV1, nv),
    ];
    let mut sizes: Vec<(u8, bool, usize)> = Vec::new();
    for (label, codec, encode_still) in codecs {
        let (name, data) = match encode_still(codec, packed, width, height, fps, bitrate) {
            Ok(frame) => frame,
            Err(err) => {
                crate::devlog::error(format!("still {label} encode: {err:#}"));
                continue;
            }
        };
        sizes.push((codec, label.starts_with("nv-"), data.len()));
        let (nv12, stride, decoder) = match decode_picture(codec, &data, width, height) {
            Ok(frame) => frame,
            Err(err) => {
                crate::devlog::error(format!("still {label} decode via {name} bytes={}: {err:#}", data.len()));
                continue;
            }
        };
        let Some((y, _)) = tight_planes(&nv12, width, height, stride) else {
            crate::devlog::error(format!("still {label} decode stride={stride} bytes={}", nv12.len()));
            continue;
        };
        let (luma, luma_max) = bytes_mae(source_y, &y);
        let (end_luma, end_max, _, _) = conversion_error(bgra, pitch, src_w, src_h, &y, &[], width, height);
        crate::devlog::action(format!(
            "still {label} via {name} bytes={} luma-mae={luma:.3} luma-max={luma_max} end-luma-mae={end_luma:.3} end-luma-max={end_max} decoder={decoder}",
            data.len()
        ));
        let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.to_path_buf())) else {
            continue;
        };
        let path = dir.join(format!("still-{label}.png"));
        let rgb = nv12_to_rgb(&nv12, width, height, stride);
        if let Err(err) = write_png(&path, width, height, &rgb) {
            crate::devlog::error(format!("still png {label}: {err:#}"));
        } else {
            crate::devlog::action(format!("wrote {}", path.display()));
        }
    }
    // NVENC again at the keyframe size Media Foundation produced, since
    // the two spend a keyframe budget differently.
    for codec in [CODEC_H264, CODEC_HEVC] {
        let size = |direct: bool| sizes.iter().find(|row| row.0 == codec && row.1 == direct).map(|row| row.2);
        let (Some(target), Some(mut got)) = (size(false), size(true)) else { continue };
        let mut rate = bitrate;
        for _ in 0..2 {
            rate = (u64::from(rate) * target as u64 / got.max(1) as u64).min(u64::from(u32::MAX)) as u32;
            let Ok((_, data)) = crate::nvenc::encode_still(codec, packed, width, height, fps, rate) else { break };
            got = data.len();
            let Ok((nv12, stride, _)) = decode_picture(codec, &data, width, height) else { break };
            let Some((y, _)) = tight_planes(&nv12, width, height, stride) else { break };
            let (luma, luma_max) = bytes_mae(source_y, &y);
            crate::devlog::action(format!(
                "still nv-equal codec={codec} rate={rate} bytes={got} target={target} luma-mae={luma:.3} luma-max={luma_max}"
            ));
        }
    }
}

fn encode_still(codec: u8, nv12: &[u8], width: u32, height: u32, fps: u32, bitrate: u32) -> Result<(String, Vec<u8>)> {
    let (name, mut units) = encode_frames(codec, &[nv12], width, height, fps, bitrate)?;
    Ok((name, units.pop().context("still encoder produced no output")?))
}

/// A keyframe and then P frames of `frames`, one access unit each, through
/// a fresh Media Foundation encoder at the live stream's rate settings.
fn encode_frames(codec: u8, frames: &[&[u8]], width: u32, height: u32, fps: u32, bitrate: u32) -> Result<(String, Vec<Vec<u8>>)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            None::<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .context("still device")?;
        let device = device.context("still device")?;
        let context = context.context("still context")?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager).context("still manager")?;
        let manager = manager.context("still manager")?;
        let unknown: windows::core::IUnknown = device.cast()?;
        manager.ResetDevice(&unknown, token).context("still ResetDevice")?;
        let (transform, name) = activate_encoder(codec)?;
        let _shutdown = ShutdownOnDrop(transform.clone());
        if let Ok(attrs) = transform.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).context("still async unlock")?;
            }
            attrs.SetUINT32(&MF_LOW_LATENCY, 1).ok();
        }
        transform
            .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, windows::core::Interface::as_raw(&manager) as usize)
            .context("still D3D manager")?;
        set_codec_api(&transform, bitrate, fps);
        let out_type = video_type(output_format(codec), width, height, true, fps)?;
        out_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, 1).ok();
        transform.SetOutputType(0, &out_type, 0).context("still output type")?;
        let in_type = video_type(&MFVideoFormat_NV12, width, height, false, fps)?;
        in_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, 1).context("still range")?;
        transform.SetInputType(0, &in_type, 0).context("still input type")?;
        let header = read_sequence_header(&out_type);
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ok();
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ok();
        let texture = texture(&device, width, height, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?;
        let y_bytes = width as usize * height as usize;
        let events: IMFMediaEventGenerator = transform.cast().context("still events")?;
        wait_kind(&events, METransformNeedInput.0 as u32).context("still need input")?;
        let mut units = Vec::with_capacity(frames.len());
        for (index, nv12) in frames.iter().enumerate() {
            if nv12.len() < y_bytes + y_bytes / 2 {
                anyhow::bail!("still nv12 short");
            }
            context.UpdateSubresource(&texture, 0, None, nv12.as_ptr().cast(), width, y_bytes as u32);
            context.UpdateSubresource(&texture, 1, None, nv12[y_bytes..].as_ptr().cast(), width, (y_bytes / 2) as u32);
            if index == 0 {
                set_u32(&transform, &CODECAPI_AVEncVideoForceKeyFrame, 1);
            }
            let pts = index as i64 * 10_000_000 / i64::from(fps.max(1));
            let sample = gpu_sample(&texture, pts, fps)?;
            if index == 0 {
                sample.SetUINT32(&MFSampleExtension_CleanPoint, 1).ok();
            }
            transform.ProcessInput(0, &sample, 0).context("still process")?;
            let mut nal = Vec::new();
            let mut keyframe = index == 0;
            let mut need_input = false;
            for _ in 0..16 {
                let kind = next_event(&events).context("still event")?;
                if kind == METransformHaveOutput.0 as u32 {
                    let (bytes, clean) = pull_output(&transform, 0)?;
                    if clean {
                        keyframe = true;
                    }
                    nal.extend_from_slice(&bytes);
                } else if kind == METransformNeedInput.0 as u32 {
                    need_input = true;
                }
                if need_input && !nal.is_empty() {
                    break;
                }
            }
            if nal.is_empty() {
                anyhow::bail!("still encoder produced no output");
            }
            units.push(finish_access_unit(&header, &nal, keyframe));
        }
        Ok((name, units))
    }
}

fn decode_picture(codec: u8, bitstream: &[u8], width: u32, height: u32) -> Result<(Vec<u8>, u32, String)> {
    let format = output_format(codec);
    let decoders = enum_mfts(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        format,
        &MFVideoFormat_NV12,
    )?;
    let mut last = String::from("no decoder");
    for activate in &decoders {
        let name = friendly(activate);
        match decode_keyframe(activate, bitstream, width, height, format) {
            Ok((nv12, stride)) => return Ok((nv12, stride, name)),
            Err(err) => last = format!("{last} | {name}: {err:#}"),
        }
    }
    anyhow::bail!(last)
}

fn tight_planes(nv12: &[u8], width: u32, height: u32, stride: u32) -> Option<(Vec<u8>, Vec<u8>)> {
    let stride = stride as usize;
    let width_n = width as usize;
    let height_n = height as usize;
    if width_n == 0 || stride < width_n {
        return None;
    }
    let y_size = stride.saturating_mul(height_n);
    let uv_rows = height_n / 2;
    if nv12.len() < y_size.saturating_add(stride.saturating_mul(uv_rows)) {
        return None;
    }
    let mut y = vec![0u8; width_n * height_n];
    let mut uv = vec![0u8; width_n * uv_rows];
    for row in 0..height_n {
        let from = row * stride;
        let to = row * width_n;
        y[to..to + width_n].copy_from_slice(&nv12[from..from + width_n]);
    }
    for row in 0..uv_rows {
        let from = y_size + row * stride;
        let to = row * width_n;
        uv[to..to + width_n].copy_from_slice(&nv12[from..from + width_n]);
    }
    Some((y, uv))
}

fn bytes_mae(left: &[u8], right: &[u8]) -> (f32, u32) {
    let count = left.len().min(right.len());
    if count == 0 {
        return (0.0, 0);
    }
    let mut sum = 0u64;
    let mut max = 0u32;
    for index in 0..count {
        let diff = u32::from(left[index].abs_diff(right[index]));
        sum += u64::from(diff);
        max = max.max(diff);
    }
    (sum as f32 / count as f32, max)
}

/// Mean absolute error of a converted frame against the full-range BT.709
/// point sample used by `bgra_to_nv12`. Chroma is that same point sample,
/// so a converter that averages the 2x2 block shows up here.
fn conversion_error(
    src: &[u8],
    src_pitch: usize,
    src_w: u32,
    src_h: u32,
    y_plane: &[u8],
    uv_plane: &[u8],
    dst_w: u32,
    dst_h: u32,
) -> (f32, u32, f32, u32) {
    let src_w = src_w.max(1) as usize;
    let src_h = src_h.max(1) as usize;
    let dst_w = dst_w as usize;
    let dst_h = dst_h as usize;
    let mut luma_sum = 0u64;
    let mut luma_max = 0u32;
    let mut luma_n = 0u64;
    let mut chroma_sum = 0u64;
    let mut chroma_max = 0u32;
    let mut chroma_n = 0u64;
    for dy in 0..dst_h {
        let sy = dy * src_h / dst_h;
        for dx in 0..dst_w {
            let sx = dx * src_w / dst_w;
            let offset = sy * src_pitch + sx * 4;
            if offset + 2 >= src.len() || dy * dst_w + dx >= y_plane.len() {
                continue;
            }
            let b = src[offset] as f32;
            let g = src[offset + 1] as f32;
            let r = src[offset + 2] as f32;
            let y = (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 255.0) as u8;
            let diff = u32::from(y.abs_diff(y_plane[dy * dst_w + dx]));
            luma_sum += u64::from(diff);
            luma_max = luma_max.max(diff);
            luma_n += 1;
            if dy % 2 == 0 && dx % 2 == 0 {
                let cb = ((-0.1146 * r - 0.3854 * g + 0.5 * b) + 128.0).clamp(0.0, 255.0) as u8;
                let cr = ((0.5 * r - 0.4542 * g - 0.0458 * b) + 128.0).clamp(0.0, 255.0) as u8;
                let uv_index = (dy / 2) * dst_w + dx;
                if uv_index + 1 < uv_plane.len() {
                    let cb_diff = u32::from(cb.abs_diff(uv_plane[uv_index]));
                    let cr_diff = u32::from(cr.abs_diff(uv_plane[uv_index + 1]));
                    chroma_sum += u64::from(cb_diff + cr_diff);
                    chroma_max = chroma_max.max(cb_diff).max(cr_diff);
                    chroma_n += 2;
                }
            }
        }
    }
    let mae = |sum: u64, n: u64| if n == 0 { 0.0 } else { sum as f32 / n as f32 };
    (mae(luma_sum, luma_n), luma_max, mae(chroma_sum, chroma_n), chroma_max)
}

fn bgra_to_nv12(
    src: &[u8],
    src_pitch: usize,
    src_w: u32,
    src_h: u32,
    y_plane: &mut [u8],
    uv_plane: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    let src_w = src_w.max(1) as usize;
    let src_h = src_h.max(1) as usize;
    let dst_w = dst_w as usize;
    let dst_h = dst_h as usize;
    for dy in 0..dst_h {
        let sy = dy * src_h / dst_h;
        for dx in 0..dst_w {
            let sx = dx * src_w / dst_w;
            let offset = sy * src_pitch + sx * 4;
            if offset + 2 >= src.len() {
                continue;
            }
            let b = src[offset] as f32;
            let g = src[offset + 1] as f32;
            let r = src[offset + 2] as f32;
            // Full-range BT.709 (Q2), matching the GPU video-processor path.
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            y_plane[dy * dst_w + dx] = y.clamp(0.0, 255.0) as u8;
            if dy % 2 == 0 && dx % 2 == 0 {
                let cb = (-0.1146 * r - 0.3854 * g + 0.5 * b) + 128.0;
                let cr = (0.5 * r - 0.4542 * g - 0.0458 * b) + 128.0;
                let uv_index = (dy / 2) * dst_w + dx;
                if uv_index + 1 < uv_plane.len() {
                    uv_plane[uv_index] = cb.clamp(0.0, 255.0) as u8;
                    uv_plane[uv_index + 1] = cr.clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

pub(crate) fn texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    bind: u32,
) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        texture.context("texture")
    }
}

fn finish_access_unit(header: &[u8], data: &[u8], keyframe: bool) -> Vec<u8> {
    let annex = to_annex_b(data);
    if keyframe && !header.is_empty() && !has_parameter_set(&annex) {
        let mut out = to_annex_b(header);
        if !out.starts_with(&[0, 0, 0, 1]) && !out.starts_with(&[0, 0, 1]) {
            let mut wrapped = vec![0, 0, 0, 1];
            wrapped.extend_from_slice(&out);
            out = wrapped;
        }
        out.extend_from_slice(&annex);
        out
    } else {
        annex
    }
}

fn to_annex_b(data: &[u8]) -> Vec<u8> {
    if data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]) {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len() + 32);
    let mut index = 0;
    while index + 4 <= data.len() {
        let size = u32::from_be_bytes(data[index..index + 4].try_into().unwrap()) as usize;
        index += 4;
        if size == 0 || index + size > data.len() {
            return data.to_vec();
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[index..index + size]);
        index += size;
    }
    if out.is_empty() { data.to_vec() } else { out }
}

fn has_parameter_set(data: &[u8]) -> bool {
    nal_types(data).iter().any(|nal| matches!(nal, 32..=34))
}

/// HEVC NAL unit types of an Annex-B access unit, in order.
pub fn nal_types(data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        let start = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        if let Some(header) = data.get(i + start) {
            types.push((header >> 1) & 0x3f);
        }
        i += start + 1;
    }
    types
}

fn output_stride(decoder: &IMFTransform, width: u32, len: usize, height: u32) -> u32 {
    let from_type = unsafe {
        decoder.GetOutputCurrentType(0).ok().and_then(|kind| {
            kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok().map(|bits| (bits as i32).unsigned_abs())
        })
    };
    let fits = |stride: u32| {
        stride >= width && (stride as usize).saturating_mul(height as usize).saturating_mul(3) / 2 <= len
    };
    if let Some(stride) = from_type {
        if fits(stride) {
            return stride;
        }
    }
    let aligned = (width + 63) & !63;
    if fits(aligned) {
        aligned
    } else {
        width
    }
}

fn nv12_to_rgb(nv12: &[u8], width: u32, height: u32, stride: u32) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let stride = stride as usize;
    let y_size = stride * height;
    let mut rgb = vec![0u8; width * height * 3];
    if nv12.len() < y_size + stride * height / 2 {
        return rgb;
    }
    for y in 0..height {
        for x in 0..width {
            let yv = nv12[y * stride + x] as f32;
            let uv_index = y_size + (y / 2) * stride + (x & !1);
            let cb = nv12.get(uv_index).copied().unwrap_or(128) as f32;
            let cr = nv12.get(uv_index + 1).copied().unwrap_or(128) as f32;
            let yy = yv; // full range
            let u = cb - 128.0;
            let v = cr - 128.0;
            let r = (yy + 1.5748 * v).clamp(0.0, 255.0) as u8;
            let g = (yy - 0.1873 * u - 0.4681 * v).clamp(0.0, 255.0) as u8;
            let b = (yy + 1.8556 * u).clamp(0.0, 255.0) as u8;
            let o = (y * width + x) * 3;
            rgb[o] = r;
            rgb[o + 1] = g;
            rgb[o + 2] = b;
        }
    }
    rgb
}

#[cfg(test)]
mod seq_tests;

#[cfg(test)]
mod budget_tests;

#[cfg(test)]
mod conversion_tests {
    use super::{bgra_to_nv12, conversion_error};

    /// Body of one function, from its signature through the line before the next fn.
    fn fn_body<'a>(src: &'a str, sig: &str) -> &'a str {
        let start = src.find(sig).unwrap_or_else(|| panic!("missing {sig}"));
        let rest = &src[start..];
        let tail = &rest[sig.len()..];
        let mut end = tail.len();
        for needle in ["\n    fn ", "\n    pub fn ", "\n    pub(crate) fn "] {
            if let Some(i) = tail.find(needle) {
                end = end.min(i);
            }
        }
        &rest[..sig.len() + end]
    }

    #[test]
    fn h264_profile_is_high_and_hevc_profile_stays_main() {
        assert_eq!(super::output_profile(&super::MFVideoFormat_H264), 100);
        assert_eq!(super::output_profile(&super::MFVideoFormat_HEVC), 1);
        assert_eq!(super::output_profile(&super::MFVideoFormat_AV1), 0);
    }

    #[test]
    fn release_manual_drops_a_held_view_once() {
        use std::cell::Cell;
        use std::mem::ManuallyDrop;
        let drops = Cell::new(0);
        struct View<'a>(&'a Cell<i32>);
        impl Drop for View<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let mut slot = ManuallyDrop::new(Some(View(&drops)));
        super::release_manual(&mut slot);
        assert_eq!(drops.get(), 1);
        assert!(slot.is_none());
        super::release_manual(&mut slot);
        assert_eq!(drops.get(), 1);
    }

    /// `D3D11_ERROR_TOO_MANY_UNIQUE_VIEW_OBJECTS` (`0x887C0003`) fires at 2^20
    /// view objects. The steady blit must AddRef the one cached view, not
    /// create another. A create inside the loop is the pid 24120 abort.
    #[test]
    fn reused_input_view_stays_under_the_unique_view_limit() {
        use std::cell::Cell;
        use std::mem::ManuallyDrop;
        const LIMIT: u32 = 1 << 20;
        let created = Cell::new(0u32);
        let live = Cell::new(0i32);
        struct View<'a> {
            created: &'a Cell<u32>,
            live: &'a Cell<i32>,
        }
        impl<'a> View<'a> {
            fn create(created: &'a Cell<u32>, live: &'a Cell<i32>) -> Self {
                created.set(created.get() + 1);
                live.set(live.get() + 1);
                Self { created, live }
            }
        }
        impl Clone for View<'_> {
            fn clone(&self) -> Self {
                // AddRef of the one view. Not a new unique view object.
                self.live.set(self.live.get() + 1);
                Self {
                    created: self.created,
                    live: self.live,
                }
            }
        }
        impl Drop for View<'_> {
            fn drop(&mut self) {
                self.live.set(self.live.get() - 1);
            }
        }
        let cached = View::create(&created, &live);
        assert_eq!(created.get(), 1);
        for _ in 0..LIMIT {
            let mut slot = ManuallyDrop::new(Some(cached.clone()));
            super::release_manual(&mut slot);
        }
        assert_eq!(created.get(), 1, "steady path allocated a view per frame");
        assert!(created.get() < LIMIT);
        assert_eq!(live.get(), 1);
        drop(cached);
        assert_eq!(live.get(), 0);

        let src = include_str!("encode.rs");
        let blit = fn_body(src, "fn processor_blit(");
        let prepare = fn_body(src, "pub fn prepare(");
        assert!(
            !blit.contains("CreateVideoProcessorInputView"),
            "processor_blit allocates an input view"
        );
        assert!(
            blit.contains("self.input_view.clone()"),
            "processor_blit must reuse the cached input view"
        );
        assert!(
            blit.contains("release_input_surface"),
            "processor_blit must drop the temporary view reference"
        );
        assert!(
            !prepare.contains("CreateVideoProcessorInputView"),
            "prepare allocates an input view"
        );
    }

    #[test]
    fn conversion_error_is_zero_on_the_reference_and_tracks_luma() {
        let width = 2u32;
        let height = 2u32;
        let bgra = [
            10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255,
        ];
        let mut y = vec![0u8; 4];
        let mut uv = vec![0u8; 2];
        bgra_to_nv12(&bgra, 8, width, height, &mut y, &mut uv, width, height);
        let (luma, luma_max, chroma, chroma_max) = conversion_error(&bgra, 8, width, height, &y, &uv, width, height);
        assert_eq!((luma, luma_max, chroma, chroma_max), (0.0, 0, 0.0, 0));
        y[0] = y[0].saturating_add(10);
        let (luma, luma_max, _, _) = conversion_error(&bgra, 8, width, height, &y, &uv, width, height);
        assert!((luma - 2.5).abs() < 0.01);
        assert_eq!(luma_max, 10);
    }

    /// Needs the NVIDIA GPU: `cargo test -p framedesktop-host --offline still_text -- --ignored --nocapture`.
    /// Encodes a page of small dark strokes on white as one keyframe through
    /// both backends at the same bitrate, decodes it, and prints the error.
    #[test]
    #[ignore]
    fn still_text_through_both_backends() {
        use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};
        let (width, height, fps, bitrate) = (3440u32, 1440u32, 120u32, 120_000_000u32);
        let mut y = vec![235u8; (width * height) as usize];
        let mut seed = 0x2545_f491u32;
        for row in (8..height - 16).step_by(18) {
            let mut x = 8;
            while x < width - 12 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let glyph = seed >> 8;
                for gy in 0..12 {
                    for gx in 0..7 {
                        if (glyph >> ((gy * 7 + gx) % 24)) & 1 == 1 && (gx == 0 || gy % 4 == 0 || gx == 6) {
                            y[((row + gy) * width + x + gx) as usize] = 30;
                        }
                    }
                }
                x += 9;
            }
        }
        let mut packed = y.clone();
        packed.extend(std::iter::repeat(128u8).take((width * height / 2) as usize));
        type Still = fn(u8, &[u8], u32, u32, u32, u32) -> anyhow::Result<(String, Vec<u8>)>;
        let backends: [(&str, Still); 2] = [("mf", super::encode_still), ("nvenc", crate::nvenc::encode_still)];
        let measure = |label: &str, encode: Still, codec: u8, bitrate: u32| {
            let (name, data) = encode(codec, &packed, width, height, fps, bitrate).expect("encode");
            let (nv12, stride, _) = super::decode_picture(codec, &data, width, height).expect("decode");
            let (decoded, _) = super::tight_planes(&nv12, width, height, stride).expect("planes");
            let (mae, max) = super::bytes_mae(&y, &decoded);
            println!("still codec={codec} {label} via {name} rate={bitrate}: bytes={} luma-mae={mae:.3} luma-max={max}", data.len());
            assert!(mae < 40.0);
            data.len()
        };
        for codec in [CODEC_H264, CODEC_HEVC] {
            let mut sizes = Vec::new();
            for (label, encode) in backends {
                sizes.push(measure(label, encode, codec, bitrate));
            }
            // The same keyframe size as Media Foundation produced.
            let scaled = (u64::from(bitrate) * sizes[0] as u64 / sizes[1].max(1) as u64) as u32;
            let size = measure("nvenc-equal-bytes", backends[1].1, codec, scaled);
            let rescaled = (u64::from(scaled) * sizes[0] as u64 / size.max(1) as u64) as u32;
            measure("nvenc-equal-bytes", backends[1].1, codec, rescaled);
        }
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgb)?;
    Ok(())
}
