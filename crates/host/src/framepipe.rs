//! Pieces of the capture loop: where finished frames go, the per-second
//! tally, the `--dev` dump, and encoder recovery.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::capture::Capture;
use crate::devlog;
use crate::encode::{self, write_decoded_png, Encoder};
use crate::push;

pub fn reopen_encoder(
    err: anyhow::Error,
    capture: &Capture,
    encoder: &mut Encoder,
    last_encode: &mut Option<Instant>,
    want_key: &AtomicBool,
) {
    devlog::error(format!("encode: {err:#}"));
    match Encoder::open(capture) {
        Ok(next_encoder) => {
            *encoder = next_encoder;
            *last_encode = None;
            devlog::action("encoder reopened");
        }
        Err(open_err) => {
            devlog::error(format!("encoder reopen: {open_err:#}"));
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    want_key.store(true, Ordering::Relaxed);
}

/// Where finished frames go: the network queue, the `--dev` dump, and the
/// one decoded-back check image.
pub struct Delivery<'a> {
    pub frames: u64,
    pub saved: bool,
    pub dump: Option<Dump>,
    pub lines: &'a Arc<Mutex<Vec<String>>>,
    pub want_key: &'a AtomicBool,
    pub video_tx: &'a std::sync::mpsc::SyncSender<encode::EncodedFrame>,
    /// The frame just sent needs no idle refresh (`already_sharp`).
    pub sharp: bool,
}

impl Delivery<'_> {
    pub fn send(&mut self, encoded: encode::EncodedFrame, tally: &mut CaptureTally) {
        self.sharp = already_sharp(encoded.qp, encoded.data.len());
        if let Some(qp) = encoded.qp {
            tally.qp_sum += u64::from(qp);
            tally.qp_frames += 1;
        }
        self.frames += 1;
        let frames = self.frames;
        let lines = self.lines;
        if encoded.keyframe {
            let nal: Vec<String> = encode::nal_types(&encoded.data).iter().map(|t| t.to_string()).collect();
            devlog::action(format!(
                "keyframe {}x{} bytes={} nal={}",
                encoded.width,
                encoded.height,
                encoded.data.len(),
                nal.join(",")
            ));
            self.want_key.store(false, Ordering::Relaxed);
        }
        if let Some(open) = self.dump.as_mut() {
            if !open.write(&encoded) {
                self.dump = None;
            }
        }
        // Privacy: the decoded-back check image is a picture of the real
        // desktop. Only write it under `--dev`, and only into the OS temp
        // directory, never next to the executable or into the repo.
        if !self.saved && encoded.keyframe && devlog::requested() {
            self.saved = true;
            let path = Some(std::env::temp_dir().join("decoded-back.png"));
            if let Some(path) = path {
                let bytes = encoded.data.clone();
                let width = encoded.width;
                let height = encoded.height;
                let lines = lines.clone();
                std::thread::spawn(move || match write_decoded_png(&bytes, width, height, &path) {
                    Ok(()) => {
                        devlog::action(format!("wrote {}", path.display()));
                        push(&lines, format!("wrote {}", path.display()));
                    }
                    Err(err) => {
                        devlog::error(format!("decoded-back png failed: {err:#}"));
                        push(&lines, format!("decoded-back png failed: {err:#}"));
                    }
                });
            }
        }
        if frames % 30 == 0 {
            push(lines, format!("frames {frames}"));
        }
        // Backpressure above keeps this rare. A drop here is recovered by
        // FEC/NACK/reference recovery, never by forcing a keyframe (S1).
        tally.bytes += encoded.data.len() as u64;
        tally.largest = tally.largest.max(encoded.data.len() as u64);
        if let Err(std::sync::mpsc::TrySendError::Full(_)) = self.video_tx.try_send(encoded) {
            devlog::action("video queue full, frame dropped (recovery via FEC/NACK)");
        }
    }
}

/// One second of capture-loop outcomes, for the dev log.
#[derive(Default)]
pub struct CaptureTally {
    pub delivered: u32,
    pub early: u32,
    pub backpressure: u32,
    pub encoded: u32,
    /// Desktop presents behind the delivered frames, and delivered frames
    /// where only the pointer moved.
    pub presents: u32,
    pub pointer_only: u32,
    /// Re-encodes of a still picture (`idle_refresh_due`).
    pub refresh: u32,
    qp_sum: u64,
    qp_frames: u32,
    /// Unchanged frames encoded to keep the GPU clocks up (`keep_warm_due`).
    pub warm: u32,
    /// Time spent blocked on the frame already in the encoder.
    wait_us: u64,
    wait_max_us: u64,
    bytes: u64,
    largest: u64,
}

impl CaptureTally {
    pub fn note_wait(&mut self, took: Duration) {
        let us = took.as_micros() as u64;
        self.wait_us += us;
        self.wait_max_us = self.wait_max_us.max(us);
    }

    pub fn line(&self) -> String {
        format!(
            "delivered={} presents={} pointer_only={} early={} backpressure={} encoded={} wait_avg_us={} wait_max_us={} kbytes={} largest_kb={} refresh={} qp_avg={} warm={}",
            self.delivered,
            self.presents,
            self.pointer_only,
            self.early,
            self.backpressure,
            self.encoded,
            self.wait_us / u64::from(self.encoded.max(1)),
            self.wait_max_us,
            self.bytes / 1000,
            self.largest / 1000,
            self.refresh,
            self.qp_sum / u64::from(self.qp_frames.max(1)),
            self.warm
        )
    }
}

/// The GPU drops to its idle clocks between sparse desktop updates, and an
/// update then takes 25 ms to convert and encode instead of 5. Re-encoding
/// the unchanged picture (an all-skip frame of a few hundred bytes) every
/// `interval` keeps the clocks up for `WARM_WINDOW` after real activity,
/// so a second keystroke is as quick as a game frame. 0 turns it off.
pub const WARM_WINDOW: Duration = Duration::from_secs(2);

pub fn warm_interval() -> Option<Duration> {
    let ms = crate::devknob::dev_knob("FRAME_DESKTOP_WARM_MS").unwrap_or(0);
    (ms > 0).then(|| Duration::from_millis(u64::from(ms)))
}

pub fn keep_warm_due(interval: Option<Duration>, since_encode: Duration, since_real: Duration) -> bool {
    interval.is_some_and(|interval| since_encode >= interval && since_real < WARM_WINDOW)
}

/// Quantizer at which a refreshed picture counts as near lossless: on the
/// dense text page, H.264 reaches a mean error of about 0.5 there.
pub const SHARP_QP: u32 = 10;

/// Whether a frame leaves nothing for the idle refresh to fix. Media
/// Foundation does not report its quantizer, so a frame well under its
/// budget stands in for a fine one.
pub fn already_sharp(qp: Option<u32>, bytes: usize) -> bool {
    match qp {
        Some(qp) => qp <= SHARP_QP,
        None => {
            let fps = crate::state::TARGET_FPS.load(Ordering::Relaxed).max(1);
            let budget = crate::state::BITRATE_BPS.load(Ordering::Relaxed) / 8 / fps;
            bytes < budget as usize / 8
        }
    }
}

/// Re-encodes of the last picture after the desktop goes still. Each one
/// refines the same image, so text left soft by motion-limited frames
/// sharpens to near lossless. Sharpness follows the bytes spent, and the
/// link is otherwise idle, so each refresh frame gets `IDLE_REFRESH_BOOST`
/// times the frame budget.
pub const IDLE_REFRESH_FRAMES: u32 = 8;
pub const IDLE_REFRESH_BOOST: u32 = 3;

pub fn idle_refresh_frames() -> u32 {
    crate::devknob::dev_knob("FRAME_DESKTOP_REFRESH").unwrap_or(IDLE_REFRESH_FRAMES)
}

pub fn idle_refresh_boost() -> u32 {
    crate::devknob::dev_knob("FRAME_DESKTOP_REFRESH_X").unwrap_or(IDLE_REFRESH_BOOST).clamp(1, 4)
}

/// Bitrate to ask the encoder for while a still picture is refined.
///
/// `boost` times a 300 Mbit/s controller rate is 900 Mbit/s at the default
/// of 3, and an 8 times multiple would be higher. NVENC refused 900 Mbit/s
/// with invalid param, so the request stops at the pacing ceiling. The
/// controller rate and the link cap are not changed: pacing stays on the
/// stream cap while one still frame may be larger.
pub fn still_boost_bitrate(base_bps: u32, boost: u32) -> u32 {
    let wanted = u64::from(base_bps).saturating_mul(u64::from(boost));
    wanted.min(u64::from(crate::net::PACE_CEILING_BPS)).min(u64::from(u32::MAX)) as u32
}

/// Rate to open the encoder at. A session opened at the controller rate
/// cannot later be raised, so this is the highest still-boost rate the
/// capture loop will reconfigure to, and at least the rate in use. The loop
/// sets the controller rate before the first frame. Nothing above the pacing
/// ceiling is requested unless `operating_bps` is already above it.
pub fn encoder_open_bitrate(operating_bps: u32, cap_bps: u32, boost: u32) -> u32 {
    let headroom = still_boost_bitrate(operating_bps.max(cap_bps), boost);
    operating_bps.max(headroom)
}

/// The first refresh waits 50 ms, so the gaps of a game drawing at 20 fps or
/// more never count as stillness; the rest follow at the frame rate.
pub fn idle_refresh_due(left: u32, total: u32, since_last: Duration, interval: Duration) -> bool {
    const STILL: Duration = Duration::from_millis(50);
    left > 0 && since_last >= if left == total { STILL.max(interval) } else { interval }
}

/// `--dev`: the first frames as raw Annex-B, starting with the first keyframe.
pub struct Dump {
    file: std::fs::File,
    path: std::path::PathBuf,
    frames: u32,
    bytes: usize,
}

impl Dump {
    const FRAMES: u32 = 120;

    pub fn open() -> Option<Self> {
        if !devlog::requested() {
            return None;
        }
        let path = std::env::current_exe().ok()?.parent()?.join("framedesktop-dump.hevc");
        match std::fs::File::create(&path) {
            Ok(file) => Some(Self { file, path, frames: 0, bytes: 0 }),
            Err(err) => {
                devlog::error(format!("dump {}: {err}", path.display()));
                None
            }
        }
    }

    /// Returns false once the dump is complete or failed.
    fn write(&mut self, frame: &encode::EncodedFrame) -> bool {
        use std::io::Write;
        if self.frames == 0 && !frame.keyframe {
            return true;
        }
        if let Err(err) = self.file.write_all(&frame.data) {
            devlog::error(format!("dump {}: {err}", self.path.display()));
            return false;
        }
        self.frames += 1;
        self.bytes += frame.data.len();
        if self.frames < Self::FRAMES {
            return true;
        }
        devlog::action(format!(
            "dump wrote {} frames bytes={} {}",
            self.frames,
            self.bytes,
            self.path.display()
        ));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_refresh_waits_for_stillness_then_runs_at_the_frame_rate() {
        let interval = Duration::from_micros(6_944);
        assert!(!idle_refresh_due(6, 6, Duration::from_millis(40), interval));
        assert!(idle_refresh_due(6, 6, Duration::from_millis(50), interval));
        assert!(idle_refresh_due(5, 6, interval, interval));
        assert!(!idle_refresh_due(5, 6, interval / 2, interval));
        assert!(!idle_refresh_due(0, 6, interval * 10, interval));
    }

    #[test]
    fn still_boost_does_not_request_900_megabits() {
        let link_cap = framedesktop_protocol::rate::LINK_CAP_MBPS * 1_000_000;
        assert_eq!(link_cap, 300_000_000, "the link cap stays 300 Mbit/s");
        let requested = still_boost_bitrate(link_cap, IDLE_REFRESH_BOOST);
        assert_ne!(requested, 900_000_000);
        assert!(requested <= crate::net::PACE_CEILING_BPS);
        assert_eq!(requested, 450_000_000);
        assert_eq!(u64::from(link_cap) * u64::from(IDLE_REFRESH_BOOST), 900_000_000);
        // Eight refresh frames, and an 8 times multiple, stay under the same ceiling.
        assert!(still_boost_bitrate(link_cap, IDLE_REFRESH_FRAMES) <= crate::net::PACE_CEILING_BPS);
        assert_ne!(still_boost_bitrate(link_cap, 8), 900_000_000);
        assert_eq!(still_boost_bitrate(40_000_000, IDLE_REFRESH_BOOST), 120_000_000);
        let open = encoder_open_bitrate(link_cap, link_cap, IDLE_REFRESH_BOOST);
        assert_eq!(open, 450_000_000);
        assert!(open <= crate::net::PACE_CEILING_BPS);
        assert_eq!(encoder_open_bitrate(40_000_000, link_cap, IDLE_REFRESH_BOOST), 450_000_000);
    }
}
