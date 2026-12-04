//! One NVENC encode session on the capture's D3D11 device. The NV12
//! surfaces are registered once and mapped per frame, so the encoder reads
//! the converted desktop where it already is. Async mode: `submit` returns
//! at once and a completion event per output buffer says when to read it.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

use super::ffi::{self, Api, Config, Status};
use super::rate;

/// Output buffers, so a new frame can be submitted while older ones finish.
const OUTPUTS: usize = 3;

pub struct Finished {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub captured_us: u64,
    pub submitted: Instant,
    pub avg_qp: u32,
    /// Intra and inter blocks (macroblocks for H.264, CTUs for HEVC) the encoder
    /// reported for this frame. Used to prove an intra wave spreads the refresh.
    #[cfg(test)]
    pub intra_mb: u32,
    #[cfg(test)]
    pub inter_mb: u32,
}

struct Output {
    bitstream: *mut c_void,
    event: HANDLE,
}

struct Pending {
    output: usize,
    mapped: *mut c_void,
    captured_us: u64,
    submitted: Instant,
}

pub struct Session {
    api: Api,
    encoder: *mut c_void,
    pub label: String,
    codec: u8,
    fps: u32,
    width: u32,
    height: u32,
    init: Box<ffi::InitializeParams>,
    config: Box<Config>,
    inputs: Vec<*mut c_void>,
    outputs: Vec<Output>,
    pending: VecDeque<Pending>,
    next_output: usize,
    frame_idx: u32,
    /// `wait` consumed the oldest frame's auto-reset completion event.
    front_done: bool,
    headers_logged: bool,
    /// Recovery to apply to the next submitted frame (E84).
    pending_recovery: super::recovery::Plan,
    /// What `submit` actually applied to the frame it just queued.
    /// `None` when that frame is an ordinary picture or an IDR.
    last_applied: super::recovery::Plan,
}

fn check(status: Status, what: &str) -> Result<()> {
    if status == ffi::SUCCESS {
        Ok(())
    } else {
        bail!("{what}: {} ({status})", ffi::status_name(status))
    }
}

macro_rules! call {
    ($api:expr, $name:ident ( $($arg:expr),* )) => {
        match $api.list.$name {
            Some(function) => function($($arg),*),
            None => anyhow::bail!(concat!("NVENC has no ", stringify!($name))),
        }
    };
}

impl Session {
    pub fn open(
        device: &ID3D11Device,
        codec: u8,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        surfaces: &[ID3D11Texture2D],
    ) -> Result<Self> {
        Self::open_input(device, codec, width, height, fps, bitrate, surfaces, ffi::BUFFER_FORMAT_NV12)
    }

    /// `open` with `surfaces` in `input_format`: NV12, or BGRA that the
    /// encoder converts itself.
    #[allow(clippy::too_many_arguments)]
    pub fn open_input(
        device: &ID3D11Device,
        codec: u8,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        surfaces: &[ID3D11Texture2D],
        input_format: u32,
    ) -> Result<Self> {
        let api = ffi::api()?;
        let mut session = unsafe {
            let mut open = ffi::zeroed::<ffi::OpenSessionParams>();
            open.version = ffi::OPEN_SESSION_VER;
            open.device_type = ffi::DEVICE_TYPE_DIRECTX;
            open.device = device.as_raw();
            open.api_version = ffi::API_VERSION;
            let mut encoder = std::ptr::null_mut();
            check(call!(api, open_encode_session_ex(&mut *open, &mut encoder)), "open session")?;
            Session {
                api,
                encoder,
                label: String::new(),
                codec,
                fps: fps.max(1),
                width,
                height,
                init: ffi::zeroed(),
                config: ffi::zeroed(),
                inputs: Vec::new(),
                outputs: Vec::new(),
                pending: VecDeque::new(),
                next_output: 0,
                frame_idx: 0,
                front_done: false,
                headers_logged: false,
                pending_recovery: super::recovery::Plan::None,
                last_applied: super::recovery::Plan::None,
            }
        };
        // From here a failure drops the session, which closes what was opened.
        session.initialize(bitrate)?;
        for surface in surfaces {
            session.register(surface, input_format)?;
        }
        for _ in 0..OUTPUTS {
            session.add_output()?;
        }
        Ok(session)
    }

    fn caps(&self, codec_guid: windows::core::GUID, query: u32) -> i32 {
        let mut caps = ffi::zeroed::<ffi::CapsParam>();
        caps.version = ffi::CAPS_PARAM_VER;
        caps.caps_to_query = query;
        let mut value = 0;
        let status = match self.api.list.get_encode_caps {
            Some(function) => unsafe { function(self.encoder, codec_guid, &mut *caps, &mut value) },
            None => return 0,
        };
        if status == ffi::SUCCESS { value } else { 0 }
    }

    fn initialize(&mut self, bitrate: u32) -> Result<()> {
        let codec_guid = rate::codec_guid(self.codec);
        let max_width = self.caps(codec_guid, ffi::CAPS_WIDTH_MAX);
        if max_width == 0 {
            bail!("this GPU has no NVENC encoder for codec {}", self.codec);
        }
        if self.caps(codec_guid, ffi::CAPS_ASYNC_ENCODE_SUPPORT) == 0 {
            bail!("NVENC async mode unsupported");
        }
        let engines = self.caps(codec_guid, ffi::CAPS_NUM_ENCODER_ENGINES).max(0) as u32;
        crate::state::NVENC_ENGINES.store(engines, std::sync::atomic::Ordering::Relaxed);
        let (preset, level) = rate::preset(self.codec);
        let tuning = rate::tuning();
        unsafe {
            let mut preset_config = ffi::zeroed::<ffi::PresetConfig>();
            preset_config.version = ffi::PRESET_CONFIG_VER;
            preset_config.preset_cfg.version = ffi::CONFIG_VER;
            preset_config.preset_cfg.rc.version = ffi::RC_PARAMS_VER;
            check(
                call!(self.api, get_encode_preset_config_ex(self.encoder, codec_guid, preset, tuning, &mut *preset_config)),
                "preset config",
            )?;
            *self.config = preset_config.preset_cfg;
        }
        rate::shape(&mut self.config, self.codec, bitrate, self.fps);
        // Enable on-demand intra refresh so a loss can recover with a gradual
        // decoder refresh wave instead of a full IDR (E84). Periodic refresh
        // stays off; only `request_recovery` fires a wave.
        super::recovery::enable_intra_refresh(&mut self.config.codec, self.codec);
        #[cfg(test)]
        if self.codec == framedesktop_protocol::CODEC_HEVC && std::env::var_os("BENCH_HEVC_MAIN10").is_some() {
            rate::set_hevc_main10(&mut self.config);
        }
        let init = &mut *self.init;
        init.version = ffi::INITIALIZE_PARAMS_VER;
        init.encode_guid = codec_guid;
        init.preset_guid = preset;
        init.encode_width = self.width;
        init.encode_height = self.height;
        init.dar_width = self.width;
        init.dar_height = self.height;
        init.frame_rate_num = self.fps;
        init.frame_rate_den = 1;
        init.enable_encode_async = 1;
        init.enable_ptd = 1;
        init.encode_config = &mut *self.config;
        init.max_encode_width = self.width;
        init.max_encode_height = self.height;
        init.tuning_info = tuning;
        init.flags = rate::init_flags(self.codec, engines);
        let split = (init.flags >> rate::SPLIT_SHIFT) & 0xf;
        unsafe {
            check(call!(self.api, initialize_encoder(self.encoder, init)), "initialize encoder")
                .with_context(|| self.last_error())?;
        }
        let codec_name = match self.codec {
            framedesktop_protocol::CODEC_HEVC => "HEVC",
            framedesktop_protocol::CODEC_AV1 => "AV1",
            _ => "H.264",
        };
        self.label = format!("NVIDIA NVENC {codec_name} direct P{level}");
        crate::devlog::action(format!(
            "nvenc open {} {}x{} {}fps {}bps tuning={tuning} multipass={} vbv={} keyscale={} engines={engines} split={}",
            self.label,
            self.width,
            self.height,
            self.fps,
            bitrate,
            self.config.rc.multi_pass,
            self.config.rc.vbv_buffer_size,
            self.config.rc.low_delay_key_frame_scale,
            split
        ));
        Ok(())
    }

    fn last_error(&self) -> String {
        let Some(function) = self.api.list.get_last_error_string else { return String::new() };
        unsafe {
            let text = function(self.encoder);
            if text.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned()
            }
        }
    }

    fn register(&mut self, surface: &ID3D11Texture2D, input_format: u32) -> Result<()> {
        let mut register = ffi::zeroed::<ffi::RegisterResource>();
        register.version = ffi::REGISTER_RESOURCE_VER;
        register.resource_type = ffi::RESOURCE_TYPE_DIRECTX;
        register.width = self.width;
        register.height = self.height;
        register.resource_to_register = surface.as_raw();
        register.buffer_format = input_format;
        register.buffer_usage = ffi::INPUT_IMAGE;
        unsafe {
            check(call!(self.api, register_resource(self.encoder, &mut *register)), "register input surface")?;
        }
        self.inputs.push(register.registered_resource);
        Ok(())
    }

    fn add_output(&mut self) -> Result<()> {
        unsafe {
            let event = CreateEventW(None, false, false, PCWSTR::null()).context("completion event")?;
            let mut params = ffi::zeroed::<ffi::EventParams>();
            params.version = ffi::EVENT_PARAMS_VER;
            params.completion_event = event.0;
            if let Err(err) = check(call!(self.api, register_async_event(self.encoder, &mut *params)), "register event") {
                let _ = CloseHandle(event);
                return Err(err);
            }
            let mut create = ffi::zeroed::<ffi::CreateBitstreamBuffer>();
            create.version = ffi::CREATE_BITSTREAM_VER;
            let status = call!(self.api, create_bitstream_buffer(self.encoder, &mut *create));
            self.outputs.push(Output { bitstream: create.bitstream_buffer, event });
            check(status, "bitstream buffer")
        }
    }

    pub fn can_submit(&self) -> bool {
        self.pending.len() < self.outputs.len()
    }

    /// Queues NV12 surface `slot`. The encoder reads it after the conversion
    /// already queued on the same device, so no fence is needed.
    pub fn submit(&mut self, slot: usize, force_key: bool, captured_us: u64) -> Result<()> {
        if !self.can_submit() {
            bail!("all NVENC output buffers busy");
        }
        // Apply any recovery requested for this frame (E84). Invalidation runs
        // before the encode so the next P avoids the lost references; the intra
        // wave and the IDR are picture flags.
        let recovery = std::mem::replace(&mut self.pending_recovery, super::recovery::Plan::None);
        #[cfg(not(test))]
        let idr = force_key;
        #[cfg(test)]
        let mut idr = force_key;
        #[cfg(test)]
        if let super::recovery::Plan::Invalidate = recovery {
            self.invalidate_recent();
        } else if let super::recovery::Plan::Idr = recovery {
            idr = true;
        }
        let registered = *self.inputs.get(slot).context("NV12 slot")?;
        let output = self.next_output;
        unsafe {
            let mut map = ffi::zeroed::<ffi::MapInputResource>();
            map.version = ffi::MAP_INPUT_VER;
            map.registered_resource = registered;
            check(call!(self.api, map_input_resource(self.encoder, &mut *map)), "map NV12 surface")?;
            let mut pic = ffi::zeroed::<ffi::PicParams>();
            pic.version = ffi::PIC_PARAMS_VER;
            pic.input_width = self.width;
            pic.input_height = self.height;
            pic.input_pitch = self.width;
            pic.encode_pic_flags = if idr { ffi::PIC_FLAG_FORCEIDR | ffi::PIC_FLAG_OUTPUT_SPSPPS } else { 0 };
            if let super::recovery::Plan::IntraWave(frames) = recovery {
                super::recovery::force_intra_wave(&mut pic.codec_pic_params, self.codec, frames);
            }
            pic.frame_idx = self.frame_idx;
            pic.input_time_stamp = u64::from(self.frame_idx);
            pic.input_duration = 1;
            pic.input_buffer = map.mapped_resource;
            pic.output_bitstream = self.outputs[output].bitstream;
            pic.completion_event = self.outputs[output].event.0;
            pic.buffer_fmt = map.mapped_buffer_fmt;
            pic.picture_struct = ffi::PIC_STRUCT_FRAME;
            let status = call!(self.api, encode_picture(self.encoder, &mut *pic));
            if status != ffi::SUCCESS {
                let _ = call!(self.api, unmap_input_resource(self.encoder, map.mapped_resource));
                check(status, "encode picture").with_context(|| self.last_error())?;
            }
            self.pending.push_back(Pending {
                output,
                mapped: map.mapped_resource,
                captured_us,
                submitted: Instant::now(),
            });
        }
        self.frame_idx = self.frame_idx.wrapping_add(1);
        self.next_output = (output + 1) % self.outputs.len();
        // An IDR is a real keyframe. Only a wave or an invalidation is a
        // no-IDR recovery the client should keep decoding through.
        self.last_applied = if idr { super::recovery::Plan::None } else { recovery };
        Ok(())
    }

    /// Recovery applied by the most recent successful [`Session::submit`].
    pub fn last_applied_recovery(&self) -> super::recovery::Plan {
        self.last_applied
    }

    /// Blocks until the oldest frame is finished or `timeout_ms` passes.
    /// Returns at once on completion, whatever the system timer tick is.
    pub fn wait(&mut self, timeout_ms: u32) -> bool {
        let Some(front) = self.pending.front() else { return false };
        if !self.front_done {
            self.front_done = unsafe { WaitForSingleObject(self.outputs[front.output].event, timeout_ms) } == WAIT_OBJECT_0;
        }
        self.front_done
    }

    /// The oldest frame once it is finished; `wait` blocks for it.
    pub fn collect(&mut self, wait: bool) -> Result<Option<Finished>> {
        let Some(front) = self.pending.front() else { return Ok(None) };
        let output = &self.outputs[front.output];
        if !self.front_done {
            let waited = unsafe { WaitForSingleObject(output.event, if wait { INFINITE } else { 0 }) };
            if waited != WAIT_OBJECT_0 {
                return Ok(None);
            }
        }
        self.front_done = false;
        let pending = self.pending.pop_front().expect("pending frame");
        let bitstream = self.outputs[pending.output].bitstream;
        unsafe {
            let mut lock = ffi::zeroed::<ffi::LockBitstream>();
            lock.version = ffi::LOCK_BITSTREAM_VER;
            // getRCStats (bit 2): fills intra/inter block counts, which prove an
            // intra wave spreads the refresh. The encoder already has them, so
            // this only copies them out.
            lock.flags = ffi::LOCK_GET_RC_STATS;
            lock.output_bitstream = bitstream;
            let status = call!(self.api, lock_bitstream(self.encoder, &mut *lock));
            let result = if status == ffi::SUCCESS {
                let data = std::slice::from_raw_parts(
                    lock.bitstream_buffer_ptr as *const u8,
                    lock.bitstream_size_in_bytes as usize,
                )
                .to_vec();
                let _ = call!(self.api, unlock_bitstream(self.encoder, bitstream));
                let keyframe = matches!(lock.picture_type, ffi::PIC_TYPE_IDR | ffi::PIC_TYPE_I);
                if keyframe && !self.headers_logged {
                    self.headers_logged = true;
                    if let Some(sets) = crate::paramsets::read(&data) {
                        crate::devlog::action(format!("nvenc headers {sets}"));
                    }
                }
                Ok(Some(Finished {
                    data,
                    keyframe,
                    captured_us: pending.captured_us,
                    submitted: pending.submitted,
                    avg_qp: lock.frame_avg_qp,
                    #[cfg(test)]
                    intra_mb: lock.intra_mb_count,
                    #[cfg(test)]
                    inter_mb: lock.inter_mb_count,
                }))
            } else {
                check(status, "lock bitstream").map(|_| None)
            };
            let _ = call!(self.api, unmap_input_resource(self.encoder, pending.mapped));
            result
        }
    }

    /// Applies `plan` to the next submitted frame (E84). `Plan::None` clears any
    /// pending request.
    pub fn request_recovery(&mut self, plan: super::recovery::Plan) {
        self.pending_recovery = plan;
    }

    /// Tells the encoder the reference frame with this input timestamp is no
    /// longer held by the client, so the next P frame will not predict from it.
    /// A no-op if the driver's table has no invalidate entry.
    #[cfg(test)]
    pub fn invalidate(&self, timestamp: u64) -> Result<()> {
        match self.api.list.invalidate_ref_frames {
            Some(function) => check(unsafe { function(self.encoder, timestamp) }, "invalidate ref frames"),
            None => Ok(()),
        }
    }

    /// Invalidates the most recent `n` encoded frames (their timestamps are their
    /// frame indices), so the next P references only older, still-held frames.
    #[cfg(test)]
    pub fn invalidate_recent_n(&self, n: u32) -> Result<()> {
        let newest = self.frame_idx; // next frame's index; last encoded is newest-1
        for back in 1..=n {
            let Some(ts) = newest.checked_sub(back) else { break };
            self.invalidate(u64::from(ts))?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn invalidate_recent(&self) {
        let _ = self.invalidate_recent_n(super::recovery::DEFAULT_WAVE_FRAMES.min(self.frame_idx));
    }

    /// Bitrate change in place: same buffers, no IDR.
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        rate::set_bitrate(&mut self.config, bitrate, self.fps);
        let mut params = ffi::zeroed::<ffi::ReconfigureParams>();
        params.version = ffi::RECONFIGURE_PARAMS_VER;
        params.reinit = *self.init;
        params.reinit.encode_config = &mut *self.config;
        unsafe { check(call!(self.api, reconfigure_encoder(self.encoder, &mut *params)), "reconfigure bitrate") }
    }

    /// HEVC minimum coding unit changed in place, without an IDR.
    #[cfg(test)]
    pub fn set_hevc_min_cu(&mut self, cu: u32) -> Result<()> {
        rate::set_hevc_min_cu(&mut self.config, cu);
        let mut params = ffi::zeroed::<ffi::ReconfigureParams>();
        params.version = ffi::RECONFIGURE_PARAMS_VER;
        params.reinit = *self.init;
        params.reinit.encode_config = &mut *self.config;
        unsafe { check(call!(self.api, reconfigure_encoder(self.encoder, &mut *params)), "reconfigure coding unit").with_context(|| self.last_error()) }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        while let Some(pending) = self.pending.pop_front() {
            unsafe {
                WaitForSingleObject(self.outputs[pending.output].event, 500);
                if let Some(unmap) = self.api.list.unmap_input_resource {
                    unmap(self.encoder, pending.mapped);
                }
            }
        }
        let list = &self.api.list;
        unsafe {
            for output in self.outputs.drain(..) {
                if let Some(destroy) = list.destroy_bitstream_buffer {
                    if !output.bitstream.is_null() {
                        destroy(self.encoder, output.bitstream);
                    }
                }
                if let Some(unregister) = list.unregister_async_event {
                    let mut params = ffi::zeroed::<ffi::EventParams>();
                    params.version = ffi::EVENT_PARAMS_VER;
                    params.completion_event = output.event.0;
                    unregister(self.encoder, &mut *params);
                }
                let _ = CloseHandle(output.event);
            }
            for registered in self.inputs.drain(..) {
                if let Some(unregister) = list.unregister_resource {
                    unregister(self.encoder, registered);
                }
            }
            if let Some(destroy) = list.destroy_encoder {
                destroy(self.encoder);
            }
        }
    }
}
