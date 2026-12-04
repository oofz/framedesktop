//! HEVC through the Media Foundation hardware encoder found on this PC.
//! Low latency, no B-frames, long edge already capped by capture, 60 fps, ~100 Mbps.

mod bitstream;
mod color;
mod mf;
mod still;

use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use crate::capture::Capture;
use crate::devknob::dev_knob;
use crate::encstages::StageClock;

pub use bitstream::nal_types;
pub(crate) use mf::vbv_frames;
pub use mf::{available_hardware_codecs, vbv_bits};
pub use still::write_decoded_png;

use bitstream::finish_access_unit;
use color::{bgra_to_nv12, conversion_error};
use mf::{gpu_sample, next_event, open_mf, poll_event, pull_output, set_u32, set_vbv, wait_kind, MfSession};
use still::{compare_stills, read_nv12, staging_texture};

#[cfg(test)]
use color::{bytes_mae, tight_planes};
#[cfg(test)]
use mf::{enum_mfts, memory_sample, output_format, output_profile, pull_2d, set_bool, video_type};
#[cfg(test)]
use still::{decode_picture, encode_frames, encode_still};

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
    /// Kept alive alongside `processor` for D3D11 COM lifetime safety.
    _enumerator: ID3D11VideoProcessorEnumerator,
    output_view: [ID3D11VideoProcessorOutputView; SURFACES],
    /// One input view for `owned_bgra`. Creating a new one every frame leaks
    /// it (`pInputSurface` is `ManuallyDrop`) and the device dies at 2^20 views.
    input_view: ID3D11VideoProcessorInputView,
    src_width: u32,
    src_height: u32,
    width: u32,
    height: u32,
    pts: i64,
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
            let (backend, name, depth) = match direct {
                Some(session) => {
                    let name = session.label.clone();
                    let depth = dev_knob("FRAME_DESKTOP_NV_DEPTH").map_or(NVENC_DEPTH, |depth| depth.clamp(1, 2) as usize);
                    (Backend::Nvenc(session), name, depth)
                }
                None => {
                    let (session, name) = open_mf(capture, codec, fps, initial_bitrate)?;
                    (Backend::Mf(session), name, 1)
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
                _enumerator: enumerator,
                output_view,
                input_view,
                src_width: capture.width,
                src_height: capture.height,
                width,
                height,
                pts: 0,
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
            #[cfg(test)]
            crate::nvenc::RecoveryPlan::Invalidate => Some(0),
            crate::nvenc::RecoveryPlan::IntraWave(frames) => Some(frames.max(1)),
            crate::nvenc::RecoveryPlan::None => None,
            #[cfg(test)]
            crate::nvenc::RecoveryPlan::Idr => None,
        }
    }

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
