//! Paired latency check of the two backends on the live desktop, under
//! whatever the GPU is running at the time. Needs the NVIDIA GPU:
//! `FRAME_DESKTOP_DEV=1 cargo test -p framedesktop-host --offline backend_latency -- --ignored --nocapture`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::capture::Capture;
use crate::encode::{EncodedFrame, Encoder};

#[derive(Default)]
struct Tally {
    frames: u32,
    bytes: usize,
    latency_us: Vec<u64>,
}

impl Tally {
    fn note(&mut self, frame: Option<EncodedFrame>, acquired: &mut VecDeque<Instant>, counting: bool) {
        let Some(frame) = frame else { return };
        let at = acquired.pop_front();
        if !counting {
            return;
        }
        if let Some(at) = at {
            self.latency_us.push(at.elapsed().as_micros() as u64);
        }
        self.frames += 1;
        self.bytes += frame.data.len();
    }
}

/// Feeds every new desktop frame to `encoder` for `seconds`, the way the
/// capture loop does. The first half second is not counted.
fn run_block(capture: &mut Capture, encoder: &mut Encoder, seconds: u64) -> Tally {
    let mut tally = Tally::default();
    let mut acquired = VecDeque::new();
    let start = Instant::now();
    let warmup = start + Duration::from_millis(500);
    let end = start + Duration::from_secs(seconds) + Duration::from_millis(500);
    while Instant::now() < end {
        let counting = Instant::now() >= warmup;
        tally.note(encoder.collect(false).expect("collect"), &mut acquired, counting);
        let Some(desktop) = capture.acquire_within(if encoder.in_flight() { 1 } else { 8 }).expect("acquire") else { continue };
        let at = Instant::now();
        encoder.prepare(&desktop).expect("prepare");
        capture.release();
        if encoder.busy() {
            tally.note(encoder.collect(true).expect("collect"), &mut acquired, counting);
        }
        encoder.submit(false).expect("submit");
        acquired.push_back(at);
    }
    while encoder.in_flight() {
        tally.note(encoder.collect(true).expect("collect"), &mut acquired, true);
    }
    tally
}

fn summary(latency_us: &[u64]) -> String {
    let mut sorted = latency_us.to_vec();
    sorted.sort_unstable();
    let at = |q: usize| sorted.get((sorted.len().saturating_sub(1)) * q / 100).copied().unwrap_or(0) as f64 / 1000.0;
    let avg = sorted.iter().sum::<u64>() as f64 / sorted.len().max(1) as f64 / 1000.0;
    format!("avg={avg:.2} p50={:.2} p95={:.2} p99={:.2} max={:.2} ms", at(50), at(95), at(99), at(100))
}

#[test]
#[ignore]
fn nvenc_bitrate_changes_mid_stream_and_keyframes_on_request() {
    let capture = Capture::open_for(0).expect("capture");
    std::env::set_var("FRAME_DESKTOP_NVENC", "1");
    let mut encoder = Encoder::open_codec(&capture, framedesktop_protocol::CODEC_H264, 120).expect("encoder");
    std::env::remove_var("FRAME_DESKTOP_NVENC");
    assert!(encoder.name.contains("NVENC"), "{}", encoder.name);
    let mut keys = Vec::new();
    for index in 0..12 {
        if index == 6 {
            encoder.set_bitrate(40_000_000);
            assert_eq!(encoder.bitrate, 40_000_000);
        }
        encoder.submit(index == 0 || index == 9).expect("submit");
        keys.push(encoder.collect(true).expect("collect").expect("frame").keyframe);
    }
    assert_eq!(keys.iter().filter(|key| **key).count(), 2, "{keys:?}");
    assert!(keys[0] && keys[9]);
}

/// Submit to output for frames that arrive back to back or after a pause,
/// as desktop updates from typing do.
#[test]
#[ignore]
fn encode_time_after_a_pause() {
    let mut capture = Capture::open_for(0).expect("capture");
    let codec = match std::env::var("BENCH_CODEC").as_deref() {
        Ok("hevc") => framedesktop_protocol::CODEC_HEVC,
        _ => framedesktop_protocol::CODEC_H264,
    };
    for backend in ["1", "0"] {
        std::env::set_var("FRAME_DESKTOP_NVENC", backend);
        let mut encoder = Encoder::open_codec(&capture, codec, 144).expect("encoder");
        std::env::remove_var("FRAME_DESKTOP_NVENC");
        let desktop = loop {
            if let Some(texture) = capture.acquire_within(100).expect("acquire") {
                break texture;
            }
        };
        encoder.prepare(&desktop).expect("prepare");
        capture.release();
        encoder.submit(true).expect("key");
        encoder.collect(true).expect("collect");
        for gap_ms in [0u64, 20, 60, 150] {
            let mut took = Vec::new();
            for _ in 0..16 {
                std::thread::sleep(std::time::Duration::from_millis(gap_ms));
                let at = Instant::now();
                encoder.submit(false).expect("submit");
                encoder.collect(true).expect("collect").expect("frame");
                took.push(at.elapsed().as_micros() as u64);
            }
            println!("{} gap={gap_ms} ms: {}", encoder.name, summary(&took));
        }
        // The live path: a fresh desktop frame converted, then encoded,
        // starting after the GPU has had time to idle down.
        std::thread::sleep(std::time::Duration::from_secs(std::env::var("BENCH_IDLE_S").ok().and_then(|s| s.parse().ok()).unwrap_or(0)));
        let mut took = Vec::new();
        let mut prep = Vec::new();
        while took.len() < 12 {
            let Some(desktop) = capture.acquire_within(500).expect("acquire") else { continue };
            let at = Instant::now();
            encoder.prepare(&desktop).expect("prepare");
            capture.release();
            prep.push(at.elapsed().as_micros() as u64);
            encoder.submit(false).expect("submit");
            encoder.collect(true).expect("collect").expect("frame");
            took.push(at.elapsed().as_micros() as u64);
        }
        println!("{} live desktop frames: prepare {} total {}", encoder.name, summary(&prep), summary(&took));
    }
}

#[test]
#[ignore]
fn backend_latency_on_the_live_desktop() {
    let mut capture = Capture::open_for(0).expect("capture");
    let fps = 144;
    let seconds = 4;
    // Media Foundation, NVENC one frame at a time, NVENC as configured.
    let variants: [&[(&str, &str)]; 3] = [
        &[("FRAME_DESKTOP_NVENC", "0")],
        &[("FRAME_DESKTOP_NVENC", "1"), ("FRAME_DESKTOP_NV_DEPTH", "1")],
        &[("FRAME_DESKTOP_NVENC", "1")],
    ];
    let mut encoders = variants.map(|vars| {
        for (name, value) in vars {
            std::env::set_var(name, value);
        }
        let encoder = Encoder::open_codec(&capture, framedesktop_protocol::CODEC_H264, fps).expect("encoder");
        for (name, _) in vars {
            std::env::remove_var(name);
        }
        encoder
    });
    let mut rows: Vec<(usize, Tally)> = Vec::new();
    for block in 0..24 {
        let which = block % encoders.len();
        let tally = run_block(&mut capture, &mut encoders[which], seconds);
        println!(
            "block {block} variant={which} {}: fps={:.1} Mbit/s={:.1} acquire_to_encoded {}",
            encoders[which].name,
            tally.frames as f64 / seconds as f64,
            tally.bytes as f64 * 8.0 / 1e6 / seconds as f64,
            summary(&tally.latency_us),
        );
        rows.push((which, tally));
    }
    // The first round only warms the capture up.
    rows.drain(..encoders.len());
    for which in 0..encoders.len() {
        let all: Vec<u64> = rows.iter().filter(|row| row.0 == which).flat_map(|row| row.1.latency_us.iter().copied()).collect();
        let frames: u32 = rows.iter().filter(|row| row.0 == which).map(|row| row.1.frames).sum();
        let bytes: usize = rows.iter().filter(|row| row.0 == which).map(|row| row.1.bytes).sum();
        println!(
            "TOTAL {} ({which}): frames={frames} Mbit/s={:.1} {}",
            encoders[which].name,
            bytes as f64 * 8.0 / 1e6 / (7 * seconds) as f64,
            summary(&all)
        );
    }
}
