//! A short HEVC Main10 clip from P010 input, to see which capture formats the
//! headset's decoder offers for a 10-bit stream. Writes Annex B to
//! `target/probe/main10-gradient.h265`:
//! `cargo test -p framedesktop-host --offline write_hevc_main10_probe_clip -- --ignored --nocapture`.
//! BENCH_W and BENCH_H change the 3440x1440 size.

use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_P010;

use framedesktop_protocol::CODEC_HEVC;

use super::{ffi, Session};

const FRAMES: u32 = 6;
const FPS: u32 = 60;
const BITRATE: u32 = 60_000_000;

/// Full-range 10-bit luma ramp across the width, a code value every 3.4
/// pixels at 3440, shifted a pixel a frame so P frames carry motion. Chroma
/// ramps in the bottom half only.
fn frame(index: u32, width: u32, height: u32) -> Vec<u16> {
    let (w, h) = (width as usize, height as usize);
    let mut p010 = vec![0u16; w * h * 3 / 2];
    let ramp = |x: usize, span: usize| ((x * 1023) / span.max(1)).min(1023) as u16;
    for y in 0..h {
        for x in 0..w {
            p010[y * w + x] = ramp((x + index as usize) % w, w - 1) << 6;
        }
    }
    let uv = &mut p010[w * h..];
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let (u, v) = if y < h / 4 { (512, 512) } else { (ramp(x, w / 2 - 1), ramp(y - h / 4, h / 4 - 1)) };
            uv[y * w + 2 * x] = u << 6;
            uv[y * w + 2 * x + 1] = v << 6;
        }
    }
    p010
}

fn size(name: &str, default: u32) -> u32 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore]
fn write_hevc_main10_probe_clip() {
    let (width, height) = (size("BENCH_W", 3440), size("BENCH_H", 1440));
    let (device, context) = super::still::device().expect("device");
    let surface = crate::encode::texture(&device, width, height, DXGI_FORMAT_P010, D3D11_BIND_RENDER_TARGET.0 as u32).expect("P010 texture");
    std::env::set_var("BENCH_HEVC_MAIN10", "1");
    let session = Session::open_input(&device, CODEC_HEVC, width, height, FPS, BITRATE, std::slice::from_ref(&surface), ffi::BUFFER_FORMAT_P010);
    std::env::remove_var("BENCH_HEVC_MAIN10");
    let mut session = session.expect("HEVC Main10 session");
    let row = width * 2;
    let y_samples = (width * height) as usize;
    let mut clip = Vec::new();
    let mut sizes = Vec::new();
    for index in 0..FRAMES {
        let p010 = frame(index, width, height);
        unsafe {
            context.UpdateSubresource(&surface, 0, None, p010.as_ptr().cast(), row, row * height);
            context.UpdateSubresource(&surface, 1, None, p010[y_samples..].as_ptr().cast(), row, row * height / 2);
            context.Flush();
        }
        session.submit(0, index == 0, 0).expect("submit");
        let done = session.collect(true).expect("collect").expect("frame");
        sizes.push(done.data.len());
        clip.extend_from_slice(&done.data);
    }
    let headers = crate::paramsets::read(&clip);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/probe/main10-gradient.h265");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &clip).unwrap();
    println!("{} {width}x{height} frames={FRAMES} sizes={sizes:?} total={} -> {}", session.label, clip.len(), path.display());
    println!("headers {headers:?}");
    println!("first bytes {:02x?}", &clip[..clip.len().min(32)]);
}

/// The same ramp as 8-bit Main, for the 8-bit capture formats:
/// `target/probe/main8-gradient.h265`.
#[test]
#[ignore]
fn write_hevc_main8_probe_clip() {
    let (width, height) = (size("BENCH_W", 3440), size("BENCH_H", 1440));
    let frames: Vec<Vec<u8>> = (0..FRAMES).map(|index| frame(index, width, height).iter().map(|v| (v >> 8) as u8).collect()).collect();
    let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
    let (name, units) = super::encode_frames(CODEC_HEVC, &refs, width, height, FPS, BITRATE).expect("hevc encode");
    let clip = units.concat();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/probe/main8-gradient.h265");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &clip).unwrap();
    println!("{name} {width}x{height} frames={FRAMES} total={} -> {}", clip.len(), path.display());
}
