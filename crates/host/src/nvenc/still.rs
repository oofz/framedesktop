//! Short NV12 sequences through the direct encoder, for the `--dev` text
//! sharpness comparison against Media Foundation.

use anyhow::{bail, Context, Result};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

use super::Session;

pub fn encode_still(codec: u8, nv12: &[u8], width: u32, height: u32, fps: u32, bitrate: u32) -> Result<(String, Vec<u8>)> {
    let (name, mut units) = encode_frames(codec, &[nv12], width, height, fps, bitrate)?;
    Ok((name, units.pop().context("still produced no output")?))
}

/// A keyframe and then P frames of `frames`, one access unit each.
pub fn encode_frames(codec: u8, frames: &[&[u8]], width: u32, height: u32, fps: u32, bitrate: u32) -> Result<(String, Vec<Vec<u8>>)> {
    let y_bytes = width as usize * height as usize;
    unsafe {
        let (device, context) = device()?;
        let surface = crate::encode::texture(&device, width, height, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?;
        let mut session = Session::open(&device, codec, width, height, fps, bitrate, std::slice::from_ref(&surface))?;
        let mut units = Vec::with_capacity(frames.len());
        for (index, nv12) in frames.iter().enumerate() {
            if nv12.len() < y_bytes + y_bytes / 2 {
                bail!("still nv12 short");
            }
            context.UpdateSubresource(&surface, 0, None, nv12.as_ptr().cast(), width, y_bytes as u32);
            context.UpdateSubresource(&surface, 1, None, nv12[y_bytes..].as_ptr().cast(), width, (y_bytes / 2) as u32);
            context.Flush();
            #[cfg(test)]
            if let Some(times) = boost_at(index) {
                session.set_bitrate(bitrate * times)?;
            }
            session.submit(0, index == 0, 0)?;
            let done = session.collect(true)?.context("still produced no output")?;
            #[cfg(test)]
            if std::env::var("SEQ_QP").is_ok() {
                println!("frame {index} qp={} kb={}", done.avg_qp, done.data.len() / 1000);
            }
            units.push(done.data);
        }
        Ok((session.label.clone(), units))
    }
}

/// A hardware device of its own, apart from any capture.
pub(super) fn device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None::<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .context("still device")?;
    }
    Ok((device.context("still device")?, context.context("still context")?))
}

/// SEQ_BOOST_FROM=frame and SEQ_BOOST_X=multiple raise the bitrate from that
/// frame on, as the idle refresh does for a desktop that went still.
#[cfg(test)]
fn boost_at(index: usize) -> Option<u32> {
    let from: usize = std::env::var("SEQ_BOOST_FROM").ok()?.parse().ok()?;
    let times: u32 = std::env::var("SEQ_BOOST_X").ok()?.parse().ok()?;
    (index == from).then_some(times)
}
