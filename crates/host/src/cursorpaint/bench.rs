//! GPU against CPU cursor painting on a 3440x1440 desktop copy, no SteamVR
//! needed. Run with `-- --ignored --nocapture`.

use std::time::Instant;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use super::CursorPainter;
use crate::capture::CursorFrame;
use crate::cursor::{SHAPE_COLOR, SHAPE_MASKED_COLOR, SHAPE_MONOCHROME};

const W: u32 = 3440;
const H: u32 = 1440;

fn device() -> (ID3D11Device, ID3D11DeviceContext) {
    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .expect("device");
        (device.unwrap(), context.unwrap())
    }
}

fn texture(device: &ID3D11Device, pixels: Option<&[u8]>, bind: u32) -> ID3D11Texture2D {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = pixels.map(|pixels| D3D11_SUBRESOURCE_DATA { pSysMem: pixels.as_ptr() as *const _, SysMemPitch: W * 4, SysMemSlicePitch: 0 });
        let mut texture = None;
        device.CreateTexture2D(&desc, init.as_ref().map(|init| init as *const _), Some(&mut texture)).expect("texture");
        texture.unwrap()
    }
}

/// A busy desktop: every pixel differs, so a misplaced cursor or a wrong
/// blend shows up in the comparison.
fn desktop_pixels() -> Vec<u8> {
    let mut pixels = vec![0u8; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            pixels[i] = (x * 7 + y * 3) as u8;
            pixels[i + 1] = (x * 3 + y * 11) as u8;
            pixels[i + 2] = (x ^ y) as u8;
            pixels[i + 3] = 255;
        }
    }
    pixels
}

fn read(device: &ID3D11Device, context: &ID3D11DeviceContext, source: &ID3D11Texture2D) -> Vec<u8> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut stage = None;
        device.CreateTexture2D(&desc, None, Some(&mut stage)).unwrap();
        let stage = stage.unwrap();
        context.CopyResource(&stage, source);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
        let mut out = vec![0u8; (W * H * 4) as usize];
        for row in 0..H as usize {
            let src = std::slice::from_raw_parts((mapped.pData as *const u8).add(row * mapped.RowPitch as usize), (W * 4) as usize);
            out[row * (W * 4) as usize..(row + 1) * (W * 4) as usize].copy_from_slice(src);
        }
        context.Unmap(&stage, 0);
        out
    }
}

/// Color with an alpha ramp (soft edges), masked color with replace, XOR
/// black, and invert pixels, and monochrome with all four AND/XOR cases.
fn shapes() -> Vec<(&'static str, CursorFrame)> {
    let base = CursorFrame { x: 0, y: 0, visible: true, hot_x: 0, hot_y: 0, shape_type: 0, width: 0, height: 0, pitch: 0, shape: Vec::new() };
    let mut color = vec![0u8; 32 * 32 * 4];
    for (i, px) in color.chunks_mut(4).enumerate() {
        let (x, y) = ((i % 32) as u8, (i / 32) as u8);
        px.copy_from_slice(&[x * 8, y * 8, 200, (x + y) * 4]);
    }
    let mut masked = vec![0u8; 32 * 32 * 4];
    for (i, px) in masked.chunks_mut(4).enumerate() {
        px.copy_from_slice(match i % 3 {
            0 => &[10, 200, 30, 0],
            1 => &[0, 0, 0, 255],
            _ => &[255, 255, 255, 255],
        });
    }
    let mut mono = vec![0u8; 4 * 64];
    for row in 0..32 {
        mono[row * 4..row * 4 + 4].copy_from_slice(&[0b1100_1100, 0b1010_1010, 0xFF, 0x00]);
        mono[(row + 32) * 4..(row + 32) * 4 + 4].copy_from_slice(&[0b1010_1010, 0b1100_1100, 0x0F, 0xF0]);
    }
    vec![
        ("color alpha", CursorFrame { shape_type: SHAPE_COLOR, width: 32, height: 32, pitch: 128, shape: color, hot_x: 7, hot_y: 3, ..base.clone() }),
        ("masked xor", CursorFrame { shape_type: SHAPE_MASKED_COLOR, width: 32, height: 32, pitch: 128, shape: masked, hot_x: 16, hot_y: 16, ..base.clone() }),
        ("monochrome", CursorFrame { shape_type: SHAPE_MONOCHROME, width: 32, height: 64, pitch: 4, shape: mono, hot_x: 1, hot_y: 0, ..base }),
    ]
}

#[test]
#[ignore]
fn gpu_cursor_matches_the_cpu_blend() {
    let (device, context) = device();
    let pixels = desktop_pixels();
    let source = texture(&device, Some(&pixels), D3D11_BIND_SHADER_RESOURCE.0 as u32);
    let dest = texture(&device, None, (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32);
    let mut cpu = CursorPainter::cpu();
    let mut gpu = CursorPainter::new(&device);
    assert!(gpu.on_gpu());
    for (name, shape) in shapes() {
        for (x, y) in [(400, 300), (401, 300), (2, 1), (0, 0), (W as i32 - 3, H as i32 - 2), (1700, H as i32 - 1)] {
            let cursor = CursorFrame { x, y, ..shape.clone() };
            let mut results = Vec::new();
            for painter in [&mut cpu, &mut gpu] {
                unsafe { context.CopyResource(&dest, &source) };
                painter.paint(&device, &context, &dest, W, H, DXGI_FORMAT_B8G8R8A8_UNORM, &cursor).unwrap();
                results.push(read(&device, &context, &dest));
            }
            let changed = results[0].iter().zip(&pixels).filter(|(a, b)| a != b).count();
            let differ = results[0].iter().zip(&results[1]).filter(|(a, b)| a != b).count();
            println!("{name} at {x},{y}: cpu changed {changed} bytes, gpu differs in {differ}");
            assert!(changed > 0 || x == 0 && y == 0 && name == "masked xor", "{name} at {x},{y} drew nothing");
            assert_eq!(differ, 0, "{name} at {x},{y}");
        }
    }
}

fn query(device: &ID3D11Device, kind: D3D11_QUERY) -> ID3D11Query {
    unsafe {
        let mut query = None;
        device.CreateQuery(&D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 }, Some(&mut query)).unwrap();
        query.unwrap()
    }
}

/// S_FALSE (not ready) reads as success here, so poll until `ready` holds.
fn wait<T: Default>(context: &ID3D11DeviceContext, query: &ID3D11Query, ready: impl Fn(&T) -> bool) -> T {
    let mut value = T::default();
    let started = Instant::now();
    unsafe {
        while (context.GetData(query, Some((&mut value as *mut T).cast()), std::mem::size_of::<T>() as u32, 0).is_err()
            || !ready(&value))
            && started.elapsed().as_millis() < 500
        {
            std::hint::spin_loop();
        }
    }
    value
}

fn percentile(values: &mut [f64], p: f64) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[((values.len() - 1) as f64 * p) as usize]
}

/// Per frame, as the scene runs it: queued GPU work (`load` full-screen
/// copies standing in for the last frame's eye renders), the desktop copy,
/// then the cursor. CPU time is the paint call; GPU time is timestamps
/// around it. Each frame ends waiting for the GPU, as WaitGetPoses paces.
#[test]
#[ignore]
fn cursor_paint_cost() {
    let (device, context) = device();
    let pixels = desktop_pixels();
    let source = texture(&device, Some(&pixels), D3D11_BIND_SHADER_RESOURCE.0 as u32);
    let busy = texture(&device, None, D3D11_BIND_SHADER_RESOURCE.0 as u32);
    let dest = texture(&device, None, (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32);
    let (_, shape) = shapes().remove(0);
    let frames = 600;
    for load in [0u32, 8, 200] {
        for gpu_path in [false, true] {
            let mut painter = if gpu_path { CursorPainter::new(&device) } else { CursorPainter::cpu() };
            let mut cpu_ms = Vec::new();
            let mut gpu_ms = Vec::new();
            let mut frame_ms = Vec::new();
            for frame in 0..frames {
                let cursor = CursorFrame { x: 200 + (frame % 900) as i32 * 3, y: 400 + (frame % 300) as i32, ..shape.clone() };
                let disjoint = query(&device, D3D11_QUERY_TIMESTAMP_DISJOINT);
                let before = query(&device, D3D11_QUERY_TIMESTAMP);
                let after = query(&device, D3D11_QUERY_TIMESTAMP);
                let done = query(&device, D3D11_QUERY_EVENT);
                let frame_start = Instant::now();
                unsafe {
                    for _ in 0..load {
                        context.CopyResource(&busy, &source);
                    }
                    context.CopyResource(&dest, &source);
                    context.Begin(&disjoint);
                    context.End(&before);
                }
                let start = Instant::now();
                painter.paint(&device, &context, &dest, W, H, DXGI_FORMAT_B8G8R8A8_UNORM, &cursor).unwrap();
                let painted = start.elapsed();
                unsafe {
                    context.End(&after);
                    context.End(&disjoint);
                    context.End(&done);
                    context.Flush();
                }
                let _: u32 = wait(&context, &done, |done| *done != 0);
                frame_ms.push(frame_start.elapsed().as_secs_f64() * 1000.0);
                let timing: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = wait(&context, &disjoint, |timing: &D3D11_QUERY_DATA_TIMESTAMP_DISJOINT| timing.Frequency != 0);
                let t0: u64 = wait(&context, &before, |t| *t != 0);
                let t1: u64 = wait(&context, &after, |t| *t != 0);
                if frame >= 30 {
                    cpu_ms.push(painted.as_secs_f64() * 1000.0);
                    if !timing.Disjoint.as_bool() && timing.Frequency > 0 {
                        gpu_ms.push((t1.saturating_sub(t0)) as f64 * 1000.0 / timing.Frequency as f64);
                    }
                }
            }
            let avg = |values: &[f64]| values.iter().sum::<f64>() / values.len().max(1) as f64;
            println!(
                "cursor {} load={load}: paint cpu avg={:.3} p95={:.3} max={:.3} ms, gpu avg={:.4} p95={:.4} ms, frame avg={:.3} ms",
                if gpu_path { "gpu" } else { "cpu" },
                avg(&cpu_ms),
                percentile(&mut cpu_ms.clone(), 0.95),
                percentile(&mut cpu_ms.clone(), 1.0),
                avg(&gpu_ms),
                percentile(&mut gpu_ms.clone(), 0.95),
                avg(&frame_ms),
            );
        }
    }
}
