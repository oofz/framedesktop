//! Per-frame budget against game-like motion when the game draws fewer
//! frames than the stream's rate (E69: 97 fps games held at 125 KB a frame
//! while 87 of 144 Mbit/s went out). Needs the NVIDIA GPU:
//! `cargo test -p framedesktop-host --release --offline frame_budget -- --ignored --nocapture`.

use super::bytes_mae;
use super::seq_tests::{decode_sequence, HEIGHT, WIDTH};

const STREAM_BPS: u32 = 144_000_000;
const STREAM_FPS: u32 = 144;
const FRAMES: usize = 24;
/// Camera turn in pixels a second across the view; near ground moves faster.
/// PAN overrides: 8000 with DETAIL=1000 matches the game's QP 36 to 39 in fast
/// turns at 125 KB a frame and 95 fps (E76).
fn pan_per_sec() -> f32 {
    std::env::var("PAN").ok().and_then(|value| value.parse().ok()).unwrap_or(900.0)
}
/// Strength of the finest ground texture in percent, like foliage and
/// gravel. DETAIL overrides.
fn detail() -> f32 {
    std::env::var("DETAIL").ok().and_then(|value| value.parse::<f32>().ok()).unwrap_or(100.0) / 100.0
}
const HORIZON: usize = HEIGHT as usize * 38 / 100;
/// Per-pixel noise each frame, like dithering and temporal anti-aliasing.
/// GRAIN overrides. Error is measured against the frame without it, since
/// no encoder keeps random noise.
fn grain() -> i32 {
    std::env::var("GRAIN").ok().and_then(|value| value.parse().ok()).unwrap_or(1)
}
const WORLD_W: usize = WIDTH as usize + 1024;

/// Pacing the network layer applies to a P frame: twice the stream bitrate
/// plus its 5 percent parity, at most 320 Mbit/s, over 1400-byte shards with
/// about 50 bytes of header and seal each.
const PACE_BYTES_PER_SEC: f64 = 2.0 * STREAM_BPS as f64 * 1.05 / 8.0;
const PACE_CEILING: f64 = 40_000_000.0;
const SHARD: usize = 1400;
const DATAGRAM: usize = 1450;

fn wire_ms(bytes: usize, parity_permille: usize) -> f64 {
    let data = bytes.div_ceil(SHARD);
    let parity = (data * parity_permille).div_ceil(1000).max(2);
    ((data + parity) * DATAGRAM) as f64 / PACE_BYTES_PER_SEC.min(PACE_CEILING) * 1000.0
}

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

/// Lattice noise with bilinear steps, `cell` pixels apart, added to `out`.
fn add_noise(out: &mut [f32], width: usize, height: usize, cell: usize, amp: f32, seed: u32) {
    let (cols, rows) = (width / cell + 2, height / cell + 2);
    let mut rng = Rng(seed | 1);
    let lattice: Vec<f32> = (0..cols * rows).map(|_| (rng.next() >> 24) as f32 / 255.0 - 0.5).collect();
    for y in 0..height {
        let (gy, fy) = (y / cell, (y % cell) as f32 / cell as f32);
        for x in 0..width {
            let (gx, fx) = (x / cell, (x % cell) as f32 / cell as f32);
            let at = |cx: usize, cy: usize| lattice[cy * cols + cx];
            let top = at(gx, gy) * (1.0 - fx) + at(gx + 1, gy) * fx;
            let bottom = at(gx, gy + 1) * (1.0 - fx) + at(gx + 1, gy + 1) * fx;
            out[y * width + x] += (top * (1.0 - fy) + bottom * fy) * amp;
        }
    }
}

struct World {
    luma: Vec<u8>,
    chroma_u: Vec<u8>,
    chroma_v: Vec<u8>,
}

fn world() -> World {
    let height = HEIGHT as usize;
    let mut luma = vec![0f32; WORLD_W * height];
    for y in 0..height {
        let base = if y < HORIZON { 175.0 - 40.0 * y as f32 / HORIZON as f32 } else { 95.0 };
        luma[y * WORLD_W..(y + 1) * WORLD_W].iter_mut().for_each(|v| *v = base);
    }
    let mut sky = vec![0f32; WORLD_W * HORIZON];
    add_noise(&mut sky, WORLD_W, HORIZON, 256, 50.0, 11);
    add_noise(&mut sky, WORLD_W, HORIZON, 48, 16.0, 12);
    luma[..WORLD_W * HORIZON].iter_mut().zip(&sky).for_each(|(v, n)| *v += n);
    let ground_h = height - HORIZON;
    let mut ground = vec![0f32; WORLD_W * ground_h];
    for (cell, amp, seed) in [(160, 60.0, 21), (40, 40.0, 22), (10, 28.0, 23), (3, 22.0, 24)] {
        let amp = if cell <= 10 { amp * detail() } else { amp };
        add_noise(&mut ground, WORLD_W, ground_h, cell, amp, seed);
    }
    luma[WORLD_W * HORIZON..].iter_mut().zip(&ground).for_each(|(v, n)| *v += n);
    let (cw, ch) = (WORLD_W / 2, height / 2);
    let mut u = vec![128f32; cw * ch];
    let mut v = vec![128f32; cw * ch];
    add_noise(&mut u, cw, ch, 64, 40.0, 31);
    add_noise(&mut u, cw, ch, 8, 12.0, 32);
    add_noise(&mut v, cw, ch, 64, 40.0, 33);
    add_noise(&mut v, cw, ch, 8, 12.0, 34);
    let to_u8 = |plane: Vec<f32>| plane.into_iter().map(|v| v.clamp(0.0, 255.0) as u8).collect();
    World { luma: to_u8(luma), chroma_u: to_u8(u), chroma_v: to_u8(v) }
}

/// Horizontal shift of row `y` for a camera turned by `pan` pixels: the sky
/// at a third, the ground from 0.6 times at the horizon to 2.2 at the bottom.
fn row_shift(y: usize, pan: f32) -> f32 {
    if y < HORIZON {
        pan * 0.3
    } else {
        pan * (0.6 + 1.6 * (y - HORIZON) as f32 / (HEIGHT as usize - HORIZON) as f32)
    }
}

/// Wraps around the world, so fast turns run past its edge.
fn sample(row: &[u8], at: f32) -> u8 {
    let at = at.rem_euclid((row.len() - 1) as f32);
    let left = at as usize;
    let frac = at - left as f32;
    (row[left] as f32 * (1.0 - frac) + row[left + 1] as f32 * frac + 0.5) as u8
}

/// Frame `index` of the camera turn as the game draws it at `fps`, with
/// `grain` noise added to the luma.
fn game_frame(world: &World, index: usize, fps: u32, grain: i32) -> Vec<u8> {
    let (width, height) = (WIDTH as usize, HEIGHT as usize);
    let pan = pan_per_sec() * index as f32 / fps as f32;
    let mut rng = Rng(0x9e37_79b9 ^ (index as u32 + 1).wrapping_mul(2_654_435_761));
    let mut out = Vec::with_capacity(width * height * 3 / 2);
    for y in 0..height {
        let row = &world.luma[y * WORLD_W..(y + 1) * WORLD_W];
        let shift = row_shift(y, pan);
        for x in 0..width {
            let noise = if grain > 0 { (rng.next() % (2 * grain as u32 + 1)) as i32 - grain } else { 0 };
            out.push((sample(row, x as f32 + shift) as i32 + noise).clamp(0, 255) as u8);
        }
    }
    let cw = WORLD_W / 2;
    for y in 0..height / 2 {
        let shift = row_shift(y * 2, pan) / 2.0;
        let (u_row, v_row) = (&world.chroma_u[y * cw..(y + 1) * cw], &world.chroma_v[y * cw..(y + 1) * cw]);
        for x in 0..width / 2 {
            out.push(sample(u_row, x as f32 + shift));
            out.push(sample(v_row, x as f32 + shift));
        }
    }
    out
}

fn average(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

/// Encodes the camera turn at 97 and 144 fps under per-frame budgets of the
/// stream's bitrate over 144 fps times BUDGETS (x100,
/// `label:stretch[:vbv[:KNOB=value,...]]` separated by `;`, KNOB a
/// FRAME_DESKTOP_NV_* suffix). The encoder runs at 144 fps as the live one
/// does, so a stretch is a bitrate of 144 Mbit/s times it. VBV is the buffer
/// in frames. Worst frames are reported as well as averages, since one
/// blocky frame in a turn is what shows.
/// SEQ_CODEC=h264 for H.264, HEVC otherwise; GAME_FPS picks the rates.
#[test]
#[ignore]
fn frame_budget_against_game_motion() {
    use crate::nvenc::speed::{encode_timed, Input};
    use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};
    std::env::set_var("FRAME_DESKTOP_DEV", "1");
    let (codec, codec_name) = if std::env::var("SEQ_CODEC").as_deref() == Ok("h264") { (CODEC_H264, "h264") } else { (CODEC_HEVC, "hevc") };
    let rates: Vec<u32> = std::env::var("GAME_FPS")
        .unwrap_or_else(|_| "97,144".into())
        .split(',')
        .filter_map(|value| value.trim().parse().ok())
        .collect();
    let spec = std::env::var("BUDGETS").unwrap_or_else(|_| "cap:100;x125:125;x150:150;vbv2:100:2".into());
    let _ = unsafe { windows::Win32::Media::MediaFoundation::MFStartup(windows::Win32::Media::MediaFoundation::MF_VERSION, windows::Win32::Media::MediaFoundation::MFSTARTUP_FULL) };
    let world = world();
    for fps in rates {
        let frames: Vec<Vec<u8>> = (0..FRAMES).map(|index| game_frame(&world, index, fps, grain())).collect();
        let clean: Vec<Vec<u8>> = (0..FRAMES).map(|index| game_frame(&world, index, fps, 0)).collect();
        let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
        for variant in spec.split(';').map(str::trim).filter(|variant| !variant.is_empty()) {
            let mut parts = variant.split(':');
            let label = parts.next().unwrap_or(variant);
            let stretch: u32 = parts.next().and_then(|value| value.parse().ok()).unwrap_or(100);
            let vbv = parts.next().unwrap_or("1");
            std::env::set_var("FRAME_DESKTOP_VBV", vbv);
            let knobs: Vec<String> = parts
                .next()
                .unwrap_or("")
                .split(',')
                .filter_map(|knob| knob.split_once('='))
                .map(|(key, value)| {
                    let name = format!("FRAME_DESKTOP_NV_{key}");
                    std::env::set_var(&name, value);
                    name
                })
                .collect();
            let bitrate = (u64::from(STREAM_BPS) * u64::from(stretch) / 100) as u32;
            let timed = match encode_timed(codec, &refs, WIDTH, HEIGHT, STREAM_FPS, bitrate, Input::Nv12, 1, 0) {
                Ok(timed) => timed,
                Err(err) => {
                    println!("budget {codec_name} game@{fps} {label}: failed {err:#}");
                    continue;
                }
            };
            let pictures = decode_sequence(codec, &timed.units).expect("decode");
            assert_eq!(pictures.len(), timed.units.len(), "{label} decoded picture count");
            let mae: Vec<f64> = pictures.iter().zip(&clean).map(|(got, want)| f64::from(bytes_mae(&want[..got.len()], got).0)).collect();
            let p_sizes: Vec<usize> = timed.units[1..].iter().map(Vec::len).collect();
            let p_max = p_sizes.iter().copied().max().unwrap_or(0);
            let p_avg = p_sizes.iter().sum::<usize>() / p_sizes.len().max(1);
            let wires: Vec<f64> = p_sizes.iter().map(|&size| wire_ms(size, 50)).collect();
            let p_qp = timed.qp[1..].iter().sum::<u32>() as f64 / (timed.qp.len() - 1) as f64;
            let p_qp_max = timed.qp[1..].iter().copied().max().unwrap_or(0);
            let mae_max = mae[1..].iter().copied().fold(0.0, f64::max);
            let mut serial = timed.serial_ms.clone();
            serial.sort_by(f64::total_cmp);
            println!(
                "budget {codec_name} game@{fps} {label} x{:.2} vbv={vbv} grain={} pan={} detail={}: key_kb={} key_qp={} key_wire_ms={:.2} p_kb={} p_max_kb={} p_qp={p_qp:.1} p_qp_max={p_qp_max} mae_key={:.2} mae_p={:.2} mae_max={mae_max:.2} mae_last8={:.2} serial_ms={:.2} p95={:.2} wire_ms={:.2} wire_max_ms={:.2} interval_ms={:.2} mbps={:.1}",
                stretch as f64 / 100.0,
                grain(),
                pan_per_sec(),
                detail() * 100.0,
                timed.units[0].len() / 1000,
                timed.qp[0],
                wire_ms(timed.units[0].len(), 100),
                p_avg / 1000,
                p_max / 1000,
                mae[0],
                average(&mae[1..]),
                average(&mae[mae.len() - 8..]),
                average(&serial),
                serial[serial.len().saturating_sub(1) * 95 / 100],
                average(&wires),
                wires.iter().copied().fold(0.0, f64::max),
                1000.0 / f64::from(fps),
                p_avg as f64 * 8.0 * f64::from(fps) / 1e6,
            );
            if std::env::var("FRAMES").is_ok() {
                let rows: Vec<String> = timed.qp.iter().zip(&timed.units).zip(&mae).map(|((qp, unit), mae)| format!("{qp}/{}/{mae:.1}", unit.len() / 1000)).collect();
                println!("frames {label} qp/kb/mae: {}", rows.join(" "));
            }
            for name in knobs {
                std::env::remove_var(name);
            }
        }
    }
    std::env::remove_var("FRAME_DESKTOP_VBV");
}
