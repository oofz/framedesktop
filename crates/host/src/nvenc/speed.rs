//! Encode time of the direct encoder on frames already on the GPU, one at
//! a time and with frames queued, so a setting is judged on speed and
//! sharpness from the same run. Used by `nvenc_speed_and_sharpness_sweep`.

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12};

use super::{ffi, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Nv12,
    /// BGRA surfaces the encoder converts to YUV itself.
    Bgra,
}

/// How the frame at `recover_at` recovers from the simulated loss of the frame
/// before it (E84).
#[derive(Clone, Copy, Debug)]
pub enum RecoveryMode {
    /// A full IDR.
    Idr,
    /// A gradual decoder refresh over N frames.
    IntraWave(u32),
    /// Invalidate the last `k` references so the recovery P avoids the lost ones.
    Invalidate(u32),
}

/// One recovery encode run: every frame in order, with `recover_at` coded per
/// `RecoveryMode`. The caller drops `recover_at - 1` from the decoder input to
/// model the loss, then measures how the picture recovers.
pub struct RecoveryRun {
    pub label: String,
    pub units: Vec<Vec<u8>>,
    pub size: Vec<usize>,
    pub qp: Vec<u32>,
    pub intra_mb: Vec<u32>,
    pub inter_mb: Vec<u32>,
    pub encode_ms: Vec<f64>,
    pub recover_at: usize,
}

/// Encodes `frames` serially (one keyframe, then P frames), coding the frame at
/// `recover_at` per `mode`. Reuses the NV12 upload of `encode_timed`.
#[allow(clippy::too_many_arguments)]
pub fn encode_recovery_run(
    codec: u8,
    frames: &[&[u8]],
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    recover_at: usize,
    mode: RecoveryMode,
) -> Result<RecoveryRun> {
    if recover_at == 0 || recover_at >= frames.len() {
        bail!("recover_at {recover_at} out of range");
    }
    let (device, context) = super::still::device()?;
    let pixels = width as usize * height as usize;
    let needed = pixels * 3 / 2;
    let mut surfaces = Vec::with_capacity(frames.len());
    unsafe {
        for frame in frames {
            if frame.len() < needed {
                bail!("frame has {} bytes, needs {needed}", frame.len());
            }
            let surface = crate::encode::texture(&device, width, height, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?;
            context.UpdateSubresource(&surface, 0, None, frame.as_ptr().cast(), width, pixels as u32);
            context.UpdateSubresource(&surface, 1, None, frame[pixels..].as_ptr().cast(), width, (pixels / 2) as u32);
            surfaces.push(surface);
        }
        context.Flush();
    }
    std::thread::sleep(Duration::from_millis(300));
    let mut session = Session::open_input(&device, codec, width, height, fps, bitrate, &surfaces, ffi::BUFFER_FORMAT_NV12)?;
    let mut run = RecoveryRun {
        label: session.label.clone(),
        units: Vec::with_capacity(frames.len()),
        size: Vec::new(),
        qp: Vec::new(),
        intra_mb: Vec::new(),
        inter_mb: Vec::new(),
        encode_ms: Vec::new(),
        recover_at,
    };
    for index in 0..frames.len() {
        let at = Instant::now();
        if index == 0 {
            session.submit(index, true, 0)?;
        } else if index == recover_at {
            match mode {
                RecoveryMode::Idr => session.submit(index, true, 0)?,
                RecoveryMode::IntraWave(n) => {
                    session.request_recovery(super::recovery::Plan::IntraWave(n));
                    session.submit(index, false, 0)?;
                }
                RecoveryMode::Invalidate(k) => {
                    session.invalidate_recent_n(k)?;
                    session.submit(index, false, 0)?;
                }
            }
        } else {
            session.submit(index, false, 0)?;
        }
        let done = session.collect(true)?.context("no output")?;
        run.encode_ms.push(ms(at.elapsed()));
        run.size.push(done.data.len());
        run.qp.push(done.avg_qp);
        run.intra_mb.push(done.intra_mb);
        run.inter_mb.push(done.inter_mb);
        run.units.push(done.data);
    }
    Ok(run)
}

pub struct Timed {
    pub label: String,
    /// One access unit per input frame, keyframe first.
    pub units: Vec<Vec<u8>>,
    /// Submit to output of each P frame, one frame in the encoder at a time.
    pub serial_ms: Vec<f64>,
    /// Frames a second with up to `depth` frames in the encoder.
    pub queued_fps: f64,
    /// Submit to output in the queued run.
    pub queued_ms: Vec<f64>,
    /// Average QP of each frame of `units`.
    pub qp: Vec<u32>,
}

fn ms(spent: Duration) -> f64 {
    spent.as_secs_f64() * 1000.0
}

/// Uploads each frame (NV12, or BGRA) to a surface of its own, encodes them
/// in order one at a time, then `queued` more frames walking forward and
/// back through them with up to `depth` in the encoder at once.
#[allow(clippy::too_many_arguments)]
pub fn encode_timed(
    codec: u8,
    frames: &[&[u8]],
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    input: Input,
    depth: usize,
    queued: usize,
) -> Result<Timed> {
    if frames.len() < 3 {
        bail!("need at least 3 frames");
    }
    let (device, context) = super::still::device()?;
    let pixels = width as usize * height as usize;
    let mut surfaces = Vec::with_capacity(frames.len());
    unsafe {
        for frame in frames {
            let (format, needed) = match input {
                Input::Nv12 => (DXGI_FORMAT_NV12, pixels * 3 / 2),
                Input::Bgra => (DXGI_FORMAT_B8G8R8A8_UNORM, pixels * 4),
            };
            if frame.len() < needed {
                bail!("frame has {} bytes, needs {needed}", frame.len());
            }
            let surface = crate::encode::texture(&device, width, height, format, D3D11_BIND_RENDER_TARGET.0 as u32)?;
            match input {
                Input::Nv12 => {
                    context.UpdateSubresource(&surface, 0, None, frame.as_ptr().cast(), width, pixels as u32);
                    context.UpdateSubresource(&surface, 1, None, frame[pixels..].as_ptr().cast(), width, (pixels / 2) as u32);
                }
                Input::Bgra => context.UpdateSubresource(&surface, 0, None, frame.as_ptr().cast(), width * 4, (pixels * 4) as u32),
            }
            surfaces.push(surface);
        }
        context.Flush();
    }
    // Let the uploads land so they are not counted as encode time.
    std::thread::sleep(Duration::from_millis(300));
    let format = match input {
        Input::Nv12 => ffi::BUFFER_FORMAT_NV12,
        Input::Bgra => ffi::BUFFER_FORMAT_ARGB,
    };
    let mut session = Session::open_input(&device, codec, width, height, fps, bitrate, &surfaces, format)?;
    let mut units = Vec::with_capacity(frames.len());
    let mut serial_ms = Vec::with_capacity(frames.len());
    let mut qp = Vec::with_capacity(frames.len());
    for index in 0..frames.len() {
        let at = Instant::now();
        session.submit(index, index == 0, 0)?;
        let done = session.collect(true)?.context("no output")?;
        if index > 0 {
            serial_ms.push(ms(at.elapsed()));
        }
        qp.push(done.avg_qp);
        units.push(done.data);
        // SPEED_P_MINCU: P frames at another HEVC minimum coding unit than the keyframe.
        if index == 0 {
            if let Some(cu) = std::env::var("SPEED_P_MINCU").ok().and_then(|value| value.parse().ok()) {
                session.set_hevc_min_cu(cu)?;
            }
        }
    }
    // Forward then back without repeating an end, so no surface is queued twice in a row.
    let order: Vec<usize> = (0..frames.len()).chain((1..frames.len() - 1).rev()).collect();
    let mut queued_ms = Vec::with_capacity(queued);
    let (mut sent, mut done) = (0usize, 0usize);
    let started = Instant::now();
    while done < queued {
        while sent < queued && sent - done < depth.max(1) && session.can_submit() {
            session.submit(order[sent % order.len()], false, 0)?;
            sent += 1;
        }
        let finished = session.collect(true)?.context("no queued output")?;
        queued_ms.push(ms(finished.submitted.elapsed()));
        done += 1;
    }
    let queued_fps = queued as f64 / started.elapsed().as_secs_f64();
    Ok(Timed { label: session.label.clone(), units, serial_ms, queued_fps, queued_ms, qp })
}
