//! Diagnostic still/sequence encode, keyframe decode, NV12 GPU readback,
//! and codec comparison helpers (`--dev` diagnostics and hardware tests).

use std::path::Path;

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::core::Interface;

use super::bitstream::finish_access_unit;
use super::color::{bytes_mae, conversion_error, nv12_to_rgb, tight_planes, write_png};
use super::mf::{
    activate_encoder, enum_mfts, friendly, gpu_sample, memory_sample, next_event, output_format, pull_2d, pull_output,
    read_sequence_header, set_codec_api, set_u32, video_type, wait_kind, ShutdownOnDrop,
};
use super::texture;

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

pub(super) fn take_decoded_frame(decoder: &IMFTransform, width: u32, height: u32) -> Result<Option<Vec<u8>>> {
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

pub(super) fn output_stride(decoder: &IMFTransform, width: u32, len: usize, height: u32) -> u32 {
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

pub(super) fn staging_texture(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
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

pub(super) fn read_nv12(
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
pub(super) fn compare_stills(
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

pub(super) fn encode_still(codec: u8, nv12: &[u8], width: u32, height: u32, fps: u32, bitrate: u32) -> Result<(String, Vec<u8>)> {
    let (name, mut units) = encode_frames(codec, &[nv12], width, height, fps, bitrate)?;
    Ok((name, units.pop().context("still encoder produced no output")?))
}

/// A keyframe and then P frames of `frames`, one access unit each, through
/// a fresh Media Foundation encoder at the live stream's rate settings.
pub(super) fn encode_frames(
    codec: u8,
    frames: &[&[u8]],
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
) -> Result<(String, Vec<Vec<u8>>)> {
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

pub(super) fn decode_picture(codec: u8, bitstream: &[u8], width: u32, height: u32) -> Result<(Vec<u8>, u32, String)> {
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
