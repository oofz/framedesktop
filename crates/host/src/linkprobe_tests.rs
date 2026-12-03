//! Link capacity probe for the dongle (E78). Sends paced 1450-byte
//! datagrams to a closed port on the headset, whose kernel counts each one
//! that arrives under `Udp: NoPorts` in /proc/net/snmp; the caller reads that
//! counter before and after. Nothing listens, so nothing on the headset runs.
//!
//! PROBE_TO (default 192.0.2.1:27599), PROBE_FROM (default 192.0.2.10:0),
//! PROBE_MBPS (pacing rate), PROBE_MS (duration), and PROBE_FRAME_KB with
//! PROBE_FPS to send frame-sized bursts at PROBE_MBPS instead of a steady
//! stream. Needs the headset on the dongle:
//! `cargo test -p framedesktop-host --release --offline link_probe -- --ignored --nocapture`.

use std::net::UdpSocket;
use std::time::{Duration, Instant};

const DATAGRAM_PAYLOAD: usize = 1422;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore]
fn link_probe() {
    let to: String = env("PROBE_TO", "192.0.2.1:27599".to_string());
    let from: String = env("PROBE_FROM", "192.0.2.10:0".to_string());
    let mbps: f64 = env("PROBE_MBPS", 300.0);
    let duration = Duration::from_millis(env("PROBE_MS", 500));
    let frame_kb: usize = env("PROBE_FRAME_KB", 0);
    let fps: f64 = env("PROBE_FPS", 144.0);
    let socket = UdpSocket::bind(&from).expect("bind");
    let payload = vec![0u8; DATAGRAM_PAYLOAD];
    let bytes_per_sec = mbps * 1e6 / 8.0;
    let per_frame = if frame_kb > 0 { (frame_kb * 1000).div_ceil(DATAGRAM_PAYLOAD) } else { usize::MAX };
    let interval = Duration::from_secs_f64(1.0 / fps);
    let started = Instant::now();
    let (mut sent, mut errors, mut frames) = (0u64, 0u64, 0u64);
    let mut frame_start = started;
    let mut in_frame = 0usize;
    let mut paced_from = started;
    let mut paced_bytes = 0f64;
    while started.elapsed() < duration {
        if in_frame == per_frame {
            frames += 1;
            in_frame = 0;
            frame_start += interval;
            while Instant::now() < frame_start {
                std::hint::spin_loop();
            }
            paced_from = Instant::now();
            paced_bytes = 0.0;
        }
        while paced_bytes > paced_from.elapsed().as_secs_f64() * bytes_per_sec {
            std::hint::spin_loop();
        }
        match socket.send_to(&payload, &to) {
            Ok(_) => sent += 1,
            Err(_) => errors += 1,
        }
        paced_bytes += (DATAGRAM_PAYLOAD + 28) as f64;
        in_frame += 1;
    }
    let secs = started.elapsed().as_secs_f64();
    println!(
        "probe sent={sent} errors={errors} frames={frames} secs={secs:.3} offered_mbps={:.1} pace_mbps={mbps} frame_kb={frame_kb} fps={fps}",
        sent as f64 * (DATAGRAM_PAYLOAD + 28) as f64 * 8.0 / secs / 1e6
    );
}
