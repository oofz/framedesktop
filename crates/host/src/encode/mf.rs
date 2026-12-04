//! Media Foundation MFT enumeration, activation, rate control (`ICodecAPI`),
//! DXGI sample wrapping, and async event/output polling.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{Interface, PWSTR};

use crate::capture::Capture;
use crate::devknob::dev_knob;

pub(super) struct MfSession {
    pub(super) transform: IMFTransform,
    pub(super) events: IMFMediaEventGenerator,
    pub(super) sequence_header: Vec<u8>,
    pub(super) need_input: bool,
}

impl Drop for MfSession {
    fn drop(&mut self) {
        shutdown_transform(&self.transform);
    }
}

/// Hardware MFTs hold an NVENC session slot until `IMFShutdown::Shutdown` runs;
/// dropping the COM handle alone can leave the slot pinned past restart.
pub(super) fn shutdown_transform(transform: &IMFTransform) {
    if let Ok(shutdown) = transform.cast::<IMFShutdown>() {
        unsafe { let _ = shutdown.Shutdown(); }
    }
}

pub(super) struct ShutdownOnDrop(pub(super) IMFTransform);

impl Drop for ShutdownOnDrop {
    fn drop(&mut self) {
        shutdown_transform(&self.0);
    }
}

/// The Media Foundation encoder for the NV12 surfaces. Fallback when NVENC is off or missing.
pub(super) unsafe fn open_mf(capture: &Capture, codec: u8, fps: u32, initial_bitrate: u32) -> Result<(MfSession, String)> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    MFStartup(MF_VERSION, MFSTARTUP_FULL).context("MFStartup")?;
    let mut token = 0u32;
    let mut manager = None;
    MFCreateDXGIDeviceManager(&mut token, &mut manager).context("DXGI device manager")?;
    let manager = manager.context("device manager")?;
    let unknown: windows::core::IUnknown = capture.device.cast()?;
    manager.ResetDevice(&unknown, token).context("ResetDevice")?;

    let (transform, name) = activate_encoder(codec)?;
    let _ = probe_codec_api(&transform);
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
    Ok((session, name))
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
pub(super) fn output_profile(subtype: &windows::core::GUID) -> u32 {
    if subtype == &MFVideoFormat_H264 {
        100
    } else if subtype == &MFVideoFormat_AV1 {
        0
    } else {
        1
    }
}

pub(super) fn output_format(codec: u8) -> &'static windows::core::GUID {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264};
    if codec == CODEC_H264 {
        &MFVideoFormat_H264
    } else if codec == CODEC_AV1 {
        &MFVideoFormat_AV1
    } else {
        &MFVideoFormat_HEVC
    }
}

pub(super) fn activate_encoder(codec: u8) -> Result<(IMFTransform, String)> {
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

pub(super) fn enum_mfts(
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

pub(super) fn friendly(activate: &IMFActivate) -> String {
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

pub(super) fn video_type(
    subtype: &windows::core::GUID,
    width: u32,
    height: u32,
    bitrate: bool,
    fps: u32,
) -> Result<IMFMediaType> {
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

pub(super) fn read_sequence_header(kind: &IMFMediaType) -> Vec<u8> {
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

pub(super) fn set_vbv(transform: &IMFTransform, bitrate: u32, fps: u32) {
    let frames = vbv_frames();
    if frames == 0 {
        return;
    }
    let bits = vbv_bits(bitrate, fps, frames);
    let ok = set_u32(transform, &CODECAPI_AVEncCommonBufferSize, bits);
    crate::devlog::action(format!("encoder vbv {frames} frames {bits} bits accepted={ok}"));
}

pub(super) fn set_codec_api(transform: &IMFTransform, bitrate: u32, fps: u32) {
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

pub(super) fn set_u32(transform: &IMFTransform, key: &windows::core::GUID, value: u32) -> bool {
    unsafe {
        let Ok(codec) = transform.cast::<ICodecAPI>() else {
            return false;
        };
        let variant = variant_u32(value);
        codec.SetValue(key, &variant).is_ok()
    }
}

pub(super) fn set_bool(transform: &IMFTransform, key: &windows::core::GUID) {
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

pub(super) fn gpu_sample(texture: &ID3D11Texture2D, pts: i64, fps: u32) -> Result<IMFSample> {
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

pub(super) fn memory_sample(bytes: &[u8], pts: i64) -> Result<IMFSample> {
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

pub(super) fn wait_kind(events: &IMFMediaEventGenerator, want: u32) -> Result<()> {
    for _ in 0..8 {
        let kind = next_event(events)?;
        if kind == want {
            return Ok(());
        }
    }
    anyhow::bail!("encoder event {want} did not arrive")
}

pub(super) fn next_event(events: &IMFMediaEventGenerator) -> Result<u32> {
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
pub(super) fn poll_event(events: &IMFMediaEventGenerator) -> Result<Option<u32>> {
    match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
        Ok(event) => Ok(Some(unsafe { event.GetType() }?)),
        Err(err) if err.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn pull_output(transform: &IMFTransform, provide_bytes: u32) -> Result<(Vec<u8>, bool)> {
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
pub(super) fn pull_2d(transform: &IMFTransform, width: u32, height: u32) -> Result<(Vec<u8>, bool)> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_profile_is_high_and_hevc_profile_stays_main() {
        assert_eq!(output_profile(&MFVideoFormat_H264), 100);
        assert_eq!(output_profile(&MFVideoFormat_HEVC), 1);
        assert_eq!(output_profile(&MFVideoFormat_AV1), 0);
    }

    #[test]
    fn vbv_bits_scales_with_bitrate_fps_and_frames() {
        assert_eq!(vbv_bits(120_000_000, 120, 1), 1_000_000);
        assert_eq!(vbv_bits(120_000_000, 60, 2), 4_000_000);
        assert_eq!(vbv_bits(10_000_000, 0, 1), 10_000_000);
    }
}
