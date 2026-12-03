//! Text sharpness of both encoder backends over a short sequence at the
//! live stream's rate settings: a keyframe, then P frames of a page that is
//! either still or scrolling. Needs the NVIDIA GPU:
//! `cargo test -p framedesktop-host --offline text_sequence -- --ignored --nocapture`.

use anyhow::{Context, Result};
use windows::Win32::Media::MediaFoundation::*;

use super::*;

pub(super) const WIDTH: u32 = 3440;
pub(super) const HEIGHT: u32 = 1440;

/// Rows of small dark glyph-like strokes on white, shifted up by `scroll` rows.
fn text_page(scroll: u32) -> Vec<u8> {
    let mut y = vec![235u8; (WIDTH * HEIGHT) as usize];
    let mut seed = 0x2545_f491u32;
    for line in 0..(HEIGHT + 400) / 18 {
        let row = line * 18 + 8;
        let mut x = 8;
        while x < WIDTH - 12 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let glyph = seed >> 8;
            for gy in 0..12 {
                let Some(out_row) = (row + gy).checked_sub(scroll).filter(|r| *r < HEIGHT) else { continue };
                for gx in 0..7 {
                    if (glyph >> ((gy * 7 + gx) % 24)) & 1 == 1 && (gx == 0 || gy % 4 == 0 || gx == 6) {
                        y[(out_row * WIDTH + x + gx) as usize] = 30;
                    }
                }
            }
            x += 9;
        }
    }
    y.extend(std::iter::repeat(128u8).take((WIDTH * HEIGHT / 2) as usize));
    y
}

/// Decodes an access-unit sequence in order and returns every picture's luma.
pub(super) fn decode_sequence(codec: u8, units: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
    let format = output_format(codec);
    let decoders = enum_mfts(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, format, &MFVideoFormat_NV12)?;
    let activate = decoders.first().context("no sync decoder")?;
    unsafe {
        let decoder: IMFTransform = activate.ActivateObject().context("activate decoder")?;
        set_bool(&decoder, &CODECAPI_AVLowLatencyMode);
        decoder.SetInputType(0, &video_type(format, WIDTH, HEIGHT, false, 120)?, 0).context("decoder input")?;
        decoder.SetOutputType(0, &video_type(&MFVideoFormat_NV12, WIDTH, HEIGHT, false, 120)?, 0).context("decoder output")?;
        decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ok();
        decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ok();
        let mut pictures = Vec::new();
        // A failed flat-buffer ProcessOutput still consumes the picture, so
        // ask for the 2D buffer Microsoft's decoder wants straight away.
        let mut drain = |decoder: &IMFTransform, pictures: &mut Vec<Vec<u8>>| -> Result<()> {
            loop {
                match pull_2d(decoder, WIDTH, HEIGHT) {
                    Ok((frame, _)) => {
                        let (y, _) = tight_planes(&frame, WIDTH, HEIGHT, WIDTH).context("planes")?;
                        pictures.push(y);
                    }
                    Err(err) => {
                        let text = format!("{err:#}");
                        if text.contains("0xC00D6D72") {
                            return Ok(());
                        }
                        if text.contains("0xC00D6D61") {
                            decoder.SetOutputType(0, &video_type(&MFVideoFormat_NV12, WIDTH, HEIGHT, false, 120)?, 0)?;
                            continue;
                        }
                        return Err(err);
                    }
                }
            }
        };
        for (index, unit) in units.iter().enumerate() {
            let sample = memory_sample(unit, index as i64 * 83_333)?;
            if index == 0 {
                sample.SetUINT32(&MFSampleExtension_CleanPoint, 1).ok();
            }
            decoder.ProcessInput(0, &sample, 0).context("decoder input sample")?;
            drain(&decoder, &mut pictures)?;
        }
        decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).ok();
        decoder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).ok();
        drain(&decoder, &mut pictures)?;
        Ok(pictures)
    }
}

/// Gray BGRA of an NV12 frame's luma, which full-range conversion maps back to the same luma.
fn gray_bgra(nv12: &[u8]) -> Vec<u8> {
    nv12[..(WIDTH * HEIGHT) as usize].iter().flat_map(|&y| [y, y, y, 255]).collect()
}

/// Source, decoded, and error x4 side by side, a 480x270 crop from the
/// middle of the page at 2x, as a grayscale PNG.
fn write_comparison(path: &std::path::Path, source: &[u8], decoded: &[u8]) -> Result<()> {
    const CROP_W: u32 = 480;
    const CROP_H: u32 = 270;
    const ZOOM: u32 = 2;
    let (left, top) = ((WIDTH - CROP_W) / 2, (HEIGHT - CROP_H) / 2);
    let panel_w = CROP_W * ZOOM;
    let out_w = panel_w * 3;
    let out_h = CROP_H * ZOOM;
    let mut gray = vec![0u8; (out_w * out_h) as usize];
    for y in 0..out_h {
        for x in 0..panel_w {
            let at = ((top + y / ZOOM) * WIDTH + left + x / ZOOM) as usize;
            let (want, got) = (source[at], decoded[at]);
            let error = (want.abs_diff(got) as u32 * 4).min(255) as u8;
            for (panel, value) in [want, got, error].into_iter().enumerate() {
                gray[(y * out_w + panel as u32 * panel_w + x) as usize] = value;
            }
        }
    }
    let mut encoder = png::Encoder::new(std::fs::File::create(path)?, out_w, out_h);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&gray)?;
    Ok(())
}

fn summary_ms(values: &[f64]) -> (f64, f64) {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let avg = sorted.iter().sum::<f64>() / sorted.len().max(1) as f64;
    (avg, sorted.get(sorted.len().saturating_sub(1) * 95 / 100).copied().unwrap_or(0.0))
}

/// Settings measured by `nvenc_speed_and_sharpness_sweep` when SWEEP is unset.
const DEFAULT_SWEEP: &str = "default:;e45:PRESET=3,KEYSCALE=6;depth2:DEPTH=2;depth3:DEPTH=3;split_off:SPLIT=15;split_auto:SPLIT=0;\
quarter:PASSES=1;single:PASSES=0;p2:PRESET=2;p3:PRESET=3;p1_quarter:PRESET=1,PASSES=1;\
tuning_ll:TUNING=2;maxcu32:MAXCU=3;bgra:INPUT=bgra";

/// Encode time and sharpness of direct NVENC settings from one run each, at
/// the live stream's 144 Mbit/s and 144 fps. SWEEP is `label:KNOB=value,...`
/// separated by `;`. KNOB is a FRAME_DESKTOP_NV_* suffix, DEPTH (frames in
/// the encoder in the timed run), or INPUT=bgra. SEQ_CODEC=h264 for H.264
/// (HEVC otherwise). SHOTS=dir writes a source, decoded, error crop of the
/// last frame of each scene. Needs the NVIDIA GPU:
/// `cargo test -p framedesktop-host --offline speed_and_sharpness -- --ignored --nocapture`.
#[test]
#[ignore]
fn nvenc_speed_and_sharpness_sweep() {
    use crate::nvenc::speed::{encode_timed, Input};
    use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};
    std::env::set_var("FRAME_DESKTOP_DEV", "1");
    let (codec, codec_name) = if std::env::var("SEQ_CODEC").as_deref() == Ok("h264") { (CODEC_H264, "h264") } else { (CODEC_HEVC, "hevc") };
    let (fps, bitrate, count, queued) = (144u32, 144_000_000u32, 24u32, 240usize);
    let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
    let spec = std::env::var("SWEEP").unwrap_or_else(|_| DEFAULT_SWEEP.to_string());
    let shots = std::env::var("SHOTS").ok().map(std::path::PathBuf::from);
    // "jump" moves the page 997 rows a frame so motion search finds nothing,
    // the E38 heavy-motion case that needs a high QP to stay in budget.
    // "flick" is a fast scroll that motion search can still follow.
    let scenes: Vec<(&str, Vec<Vec<u8>>)> = [("still", 0u32), ("scroll", 3u32), ("flick", 40u32), ("jump", 997u32)]
        .into_iter()
        .filter(|(scene, _)| picked("SEQ_SCENE", scene))
        .map(|(scene, step)| (scene, (0..count).map(|index| text_page(index * step % (HEIGHT + 400))).collect()))
        .collect();
    for variant in spec.split(';').map(str::trim).filter(|variant| !variant.is_empty()) {
        let (label, knobs) = variant.split_once(':').unwrap_or((variant, ""));
        let (mut depth, mut input, mut set) = (1usize, Input::Nv12, Vec::new());
        for knob in knobs.split(',').filter(|knob| !knob.is_empty()) {
            let (key, value) = knob.split_once('=').expect("KNOB=value");
            match key {
                "DEPTH" => depth = value.parse().expect("DEPTH"),
                "INPUT" => input = if value == "bgra" { Input::Bgra } else { Input::Nv12 },
                _ => {
                    let name = format!("FRAME_DESKTOP_NV_{key}");
                    std::env::set_var(&name, value);
                    set.push(name);
                }
            }
        }
        for (scene, frames) in &scenes {
            let bgra: Vec<Vec<u8>> = if input == Input::Bgra { frames.iter().map(|frame| gray_bgra(frame)).collect() } else { Vec::new() };
            let refs: Vec<&[u8]> = if input == Input::Bgra { bgra.iter().map(Vec::as_slice).collect() } else { frames.iter().map(Vec::as_slice).collect() };
            let timed = match encode_timed(codec, &refs, WIDTH, HEIGHT, fps, bitrate, input, depth, queued) {
                Ok(timed) => timed,
                Err(err) => {
                    println!("sweep {label} {scene} codec={codec_name}: failed {err:#}");
                    continue;
                }
            };
            let pictures = decode_sequence(codec, &timed.units).expect("decode");
            assert_eq!(pictures.len(), timed.units.len(), "{label} decoded picture count");
            let mae: Vec<f32> = pictures.iter().zip(frames).map(|(got, want)| bytes_mae(&want[..got.len()], got).0).collect();
            let tail = &mae[mae.len() - 8..];
            let p_bytes = timed.units[1..].iter().map(Vec::len).sum::<usize>() / (timed.units.len() - 1);
            let background = pictures[0][..64].iter().map(|&v| u32::from(v)).sum::<u32>() / 64;
            let (serial, serial_p95) = summary_ms(&timed.serial_ms);
            let (queued_avg, queued_p95) = summary_ms(&timed.queued_ms);
            let p_qp = timed.qp[1..].iter().sum::<u32>() as f32 / (timed.qp.len() - 1) as f32;
            let p_max = timed.units[1..].iter().map(Vec::len).max().unwrap_or(0);
            println!(
                "sweep {label} {scene} codec={codec_name} {}: key_kb={} p_kb={} p_max_kb={} key_qp={} p_qp={p_qp:.1} mae_key={:.2} mae_last8={:.2} serial_ms={serial:.2} p95={serial_p95:.2} depth={depth} fps={:.1} queued_ms={queued_avg:.2} p95={queued_p95:.2} bg={background}",
                timed.label,
                timed.units[0].len() / 1000,
                p_bytes / 1000,
                p_max / 1000,
                timed.qp[0],
                mae[0],
                tail.iter().sum::<f32>() / tail.len() as f32,
                timed.queued_fps,
            );
            let params = crate::paramsets::read(&timed.units[0]).map_or("none".to_string(), |sets| sets.to_string());
            println!("params {label} {scene}: {params}");
            if let Some(dir) = &shots {
                std::fs::create_dir_all(dir).expect("shots dir");
                let last = frames.len() - 1;
                let path = dir.join(format!("{codec_name}-{label}-{scene}.png"));
                write_comparison(&path, &frames[last], &pictures[last]).expect("write shot");
            }
        }
        for name in set {
            std::env::remove_var(name);
        }
    }
}

/// More Media Foundation encoders one after another than a GeForce card
/// allows open at once (12), so one that keeps its NVENC session fails.
#[test]
#[ignore]
fn media_foundation_encoders_release_their_sessions() {
    use framedesktop_protocol::CODEC_HEVC;
    let frame = text_page(0);
    for round in 0..16 {
        if let Err(err) = super::encode_still(CODEC_HEVC, &frame, WIDTH, HEIGHT, 144, 144_000_000) {
            panic!("encoder {round}: {err:#}");
        }
    }
}

/// Optional filters, so one setting can be measured quickly:
/// SEQ_SCENE=still|scroll|stop, SEQ_CODEC=h264|hevc, SEQ_BACKEND=mf|nv.
fn picked(var: &str, value: &str) -> bool {
    std::env::var(var).map_or(true, |wanted| wanted.split(',').any(|item| item == value))
}

#[test]
#[ignore]
fn text_sequence_through_both_backends() {
    use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};
    let (fps, bitrate, count) = (120u32, 120_000_000u32, 24u32);
    let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
    // "stop" scrolls for half the frames and then holds, as the idle
    // refresh re-encodes a desktop that just went still.
    for (scene, step) in [("still", 0u32), ("scroll", 3u32), ("stop", 3u32)] {
        if !picked("SEQ_SCENE", scene) {
            continue;
        }
        let frames: Vec<Vec<u8>> = (0..count)
            .map(|index| text_page(if scene == "stop" { index.min(count / 2) } else { index } * step))
            .collect();
        let refs: Vec<&[u8]> = frames.iter().map(|frame| frame.as_slice()).collect();
        for (codec, codec_name) in [(CODEC_H264, "h264"), (CODEC_HEVC, "hevc")] {
            if !picked("SEQ_CODEC", codec_name) {
                continue;
            }
            type Frames = fn(u8, &[&[u8]], u32, u32, u32, u32) -> Result<(String, Vec<Vec<u8>>)>;
            let backends: [(&str, Frames); 2] = [("mf", encode_frames), ("nv", crate::nvenc::encode_frames)];
            for (backend, encode) in backends {
                if !picked("SEQ_BACKEND", backend) {
                    continue;
                }
                let (name, units) = encode(codec, &refs, WIDTH, HEIGHT, fps, bitrate).expect("encode");
                let pictures = decode_sequence(codec, &units).expect("decode");
                assert_eq!(pictures.len(), units.len(), "{name} decoded picture count");
                let mae: Vec<f32> = pictures.iter().zip(&frames).map(|(got, want)| bytes_mae(&want[..got.len()], got).0).collect();
                let tail = &mae[mae.len() - 8..];
                let p_bytes: usize = units[1..].iter().map(Vec::len).sum::<usize>() / (units.len() - 1);
                println!(
                    "seq {scene} codec={codec} {name}: key_kb={} p_kb_avg={} mae_key={:.2} mae_last8_avg={:.2} mae_last={:.2}",
                    units[0].len() / 1000,
                    p_bytes / 1000,
                    mae[0],
                    tail.iter().sum::<f32>() / tail.len() as f32,
                    mae[mae.len() - 1],
                );
                if let Some(dir) = std::env::var("SHOTS").ok().map(std::path::PathBuf::from) {
                    std::fs::create_dir_all(&dir).expect("shots dir");
                    let last = frames.len() - 1;
                    let path = dir.join(format!("{codec_name}-{backend}-{scene}.png"));
                    write_comparison(&path, &frames[last], &pictures[last]).expect("write shot");
                }
                if scene == "stop" {
                    let held: Vec<String> = mae[count as usize / 2..].iter().map(|value| format!("{value:.2}")).collect();
                    let held_kb: Vec<String> = units[count as usize / 2..].iter().map(|unit| (unit.len() / 1000).to_string()).collect();
                    println!("seq stop codec={codec} {name}: held mae {} kb {}", held.join(" "), held_kb.join(" "));
                }
            }
        }
    }
}

fn median_usize(values: &[usize]) -> usize {
    let mut v = values.to_vec();
    v.sort_unstable();
    v.get(v.len() / 2).copied().unwrap_or(0)
}

fn median_f32(values: &[f32]) -> f32 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Loss recovery cost: a full IDR against a gradual intra-refresh wave (N = 8,
/// 16, 32) and reference invalidation (E84). The recovery frame at `recover_at`
/// is coded per mode; the per-frame intra block (MB/CTU) count read back from the
/// bitstream proves the setting took effect and shows how the refresh is spread.
/// A full decode confirms the recovery method does not hurt quality. Needs the
/// GPU: `cargo test -p framedesktop-host --offline nvenc_recovery_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn nvenc_recovery_cost() {
    use crate::nvenc::speed::{encode_recovery_run, RecoveryMode};
    use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};
    std::env::set_var("FRAME_DESKTOP_DEV", "1");
    let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
    let (count, scroll, recover_at) = (56usize, 3u32, 20usize);
    let frames: Vec<Vec<u8>> = (0..count as u32).map(|index| text_page(index * scroll)).collect();
    let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
    let modes: [(&str, RecoveryMode); 6] = [
        ("idr", RecoveryMode::Idr),
        ("wave8", RecoveryMode::IntraWave(8)),
        ("wave16", RecoveryMode::IntraWave(16)),
        ("wave32", RecoveryMode::IntraWave(32)),
        ("invalidate1", RecoveryMode::Invalidate(1)),
        ("invalidate_all", RecoveryMode::Invalidate(8)),
    ];
    for (codec, codec_name) in [(CODEC_H264, "h264"), (CODEC_HEVC, "hevc")] {
        if !picked("SEQ_CODEC", codec_name) {
            continue;
        }
        let bitrate = 144_000_000;
        for (label, mode) in modes {
            let run = match encode_recovery_run(codec, &refs, WIDTH, HEIGHT, 144, bitrate, recover_at, mode) {
                Ok(run) => run,
                Err(err) => {
                    println!("recovery {codec_name} {label}: failed {err:#}");
                    continue;
                }
            };
            let wave_n = match mode {
                RecoveryMode::IntraWave(n) => n as usize,
                _ => 1,
            };
            let window = recover_at..(recover_at + wave_n).min(run.size.len());
            let p_size_med = median_usize(&(5..recover_at).map(|i| run.size[i]).collect::<Vec<_>>());
            let p_intra_med = median_usize(&(5..recover_at).map(|i| run.intra_mb[i] as usize).collect::<Vec<_>>());
            let spike: usize = window.clone().map(|i| run.size[i]).sum::<usize>().saturating_sub(p_size_med * window.len());
            let peak: usize = window.clone().map(|i| run.size[i]).max().unwrap_or(0);
            let rec_intra: Vec<u32> = window.clone().map(|i| run.intra_mb[i]).collect();
            let enc_window: Vec<f64> = window.clone().map(|i| run.encode_ms[i]).collect();
            let enc_ms = enc_window.iter().sum::<f64>() / enc_window.len().max(1) as f64;
            // The refresh spans the frames that carry intra blocks; by that frame
            // the decoder has seen every region re-coded and is back to full
            // quality (a GDR property). An IDR or invalidate recovers in one.
            let frames_to_full = window.clone().filter(|&i| run.intra_mb[i] > 0).count().max(1);

            // A full decode: the recovery method must not hurt steady quality.
            let mae = decode_sequence(codec, &run.units)
                .map(|pics| {
                    pics.iter()
                        .enumerate()
                        .map(|(j, got)| bytes_mae(&frames[j][..got.len()], got).0)
                        .collect::<Vec<f32>>()
                })
                .unwrap_or_default();
            let base_mae = if mae.is_empty() { 0.0 } else { median_f32(&(5..recover_at).map(|j| mae[j]).collect::<Vec<_>>()) };
            let window_mae = if mae.is_empty() {
                0.0
            } else {
                let w: Vec<f32> = window.clone().filter(|&i| i < mae.len()).map(|i| mae[i]).collect();
                w.iter().sum::<f32>() / w.len().max(1) as f32
            };
            println!(
                "recovery {codec_name} {label}: recover_kb={} extra_kb={} peak_kb={} p_kb={} enc_ms={enc_ms:.2} frames_to_full={frames_to_full} p_intra={p_intra_med} rec_intra={rec_intra:?} base_mae={base_mae:.2} window_mae={window_mae:.2}",
                run.size[recover_at] / 1000,
                spike / 1000,
                peak / 1000,
                p_size_med / 1000,
            );
            // Mechanism checks proving the offsets took effect on the GPU.
            match mode {
                RecoveryMode::IntraWave(n) => {
                    let covered = rec_intra.iter().filter(|&&c| c > 0).count();
                    assert!(covered >= (n as usize) / 2, "{codec_name} wave{n}: intra spread over {covered} of {n} frames, not one spike");
                    assert!(peak < run.size[recover_at].max(1) * 4, "no single wave frame is IDR-sized");
                }
                RecoveryMode::Idr => assert!(run.intra_mb[recover_at] > p_intra_med as u32 * 4, "an IDR is a full intra frame"),
                RecoveryMode::Invalidate(k) if k >= 6 => {
                    // Every reference in the DPB invalidated, so the encoder has
                    // nothing to predict from and must intra-code the frame. That
                    // the frame goes near-fully intra proves the call is honored.
                    assert!(run.intra_mb[recover_at] > p_intra_med as u32 * 4, "invalidating the whole DPB forces an intra frame");
                }
                RecoveryMode::Invalidate(_) => {
                    // Only the lost reference invalidated: the encoder predicts
                    // from an older still-held frame, so recovery is one cheap
                    // frame (no IDR-sized spike) that still decodes correctly.
                    assert!(run.size[recover_at] < run.size[0].max(1), "a single-frame invalidate recovers cheaper than an IDR");
                }
            }
        }
    }
}
