//! Paced UDP send queue, token-bucket flushing, and socket send-buffer sizing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::parity::parity_share;
use crate::state;

/// Hard pacing ceiling for the dongle link, 450 Mbit/s. The link carried 250
/// to 300 Mbit/s of 144 fps frame bursts paced at 450 on top of a live 130
/// Mbit/s stream at under 1 percent loss; bursts paced at 640 fell behind
/// 144 fps (E78).
pub const PACE_CEILING_BPS: u32 = 450_000_000;
/// Same ceiling in bytes per second.
const PACE_CEILING: f64 = (PACE_CEILING_BPS / 8) as f64;
/// Pacing rate over the bitrate. At 1.25 a 500 KB frame took 20 ms to leave;
/// at 2 capture-to-send fell by about 3 ms with no added loss.
const PACE_SCALE: f64 = 2.0;
/// One datagram. A 4500-byte refill sent three packets back to back, and the
/// dongle dropped the rest of the frame. The cap stays above one sealed
/// shard (~1500 bytes) and below two, so a refill can leave but cannot bunch.
const PACE_BURST: f64 = 2_000.0;
/// Kernel send buffer. A 4 MB buffer accepted a 160 Mbit/s dump, then the
/// dongle drained it in a lump. The headset treated that lump as loss
/// (about 60 shards a frame) because those datagrams had already left the
/// paced queue. 32 KB is enough for a few packets of wireless aggregation
/// and makes send_to wait when the dongle is behind, so the queue skip
/// still sees shards that have not reached the air.
const SEND_BUFFER: i32 = 32 * 1024;
const WSAENOBUFS: i32 = 10055;

pub(super) struct FrameEnd {
    pub(super) bytes: usize,
    pub(super) keyframe: bool,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) queued: Instant,
    pub(super) capture_us: u64,
}

pub(super) struct Datagram {
    pub(super) bytes: Vec<u8>,
    pub(super) end: Option<FrameEnd>,
    /// Set for video shards so a NACK can tell what is still sitting in the queue.
    pub(super) video: Option<(u32, u16)>,
}

pub(super) struct Outbox {
    pub(super) queue: VecDeque<Datagram>,
    pub(super) queued_bytes: usize,
    pub(super) tokens: f64,
    pub(super) refilled: Instant,
    /// Shards accepted into the queue and not yet handed to the socket.
    pub(super) queued_shards: HashMap<u32, Vec<u16>>,
    /// Frames that have had at least one shard handed to the socket. Such a
    /// frame is partway to the client, so latest-frame-wins must finish it
    /// (the client completes it with parity or a NACK) instead of dropping it.
    pub(super) started: HashSet<u32>,
    /// Frames re-queued for a NACK. The client asked for these, so they are
    /// never shed as stale.
    pub(super) resent: HashSet<u32>,
}

/// Shards a NACK may retransmit. A shard still in the outbox has not left
/// the PC, so sending it again only delays the original copy.
pub fn shards_worth_resending(missing: &[u16], still_queued: &[u16]) -> Vec<u16> {
    missing
        .iter()
        .copied()
        .filter(|index| !still_queued.contains(index))
        .collect()
}

impl Outbox {
    pub(super) fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            queued_bytes: 0,
            tokens: PACE_BURST,
            refilled: Instant::now(),
            queued_shards: HashMap::new(),
            started: HashSet::new(),
            resent: HashSet::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.queued_bytes = 0;
        self.queued_shards.clear();
        self.started.clear();
        self.resent.clear();
        state::OUTBOX_BYTES.store(0, Ordering::Relaxed);
    }

    /// Drops whole queued frames older than `newest` that have not started
    /// leaving the PC, so a stalled link does not pile latency onto frames
    /// the client cannot use yet. Started frames (partway to the client) and
    /// NACK resends are kept, as is `newest`. Returns the frames dropped, so
    /// the caller can force a recovery frame the next picture can reference.
    pub(super) fn drop_stale_frames(&mut self, newest: u32) -> Vec<u32> {
        let mut dropped = Vec::new();
        self.queue.retain(|datagram| {
            let Some((frame, _)) = datagram.video else {
                return true;
            };
            let shed = frame != newest
                && !self.started.contains(&frame)
                && !self.resent.contains(&frame);
            if shed && !dropped.contains(&frame) {
                dropped.push(frame);
            }
            !shed
        });
        for frame in &dropped {
            self.queued_shards.remove(frame);
        }
        self.queued_bytes = self
            .queue
            .iter()
            .map(|datagram| datagram.bytes.len())
            .sum();
        let live: HashSet<u32> = self.queued_shards.keys().copied().collect();
        self.started.retain(|frame| live.contains(frame));
        self.resent.retain(|frame| live.contains(frame));
        state::OUTBOX_BYTES.store(self.queued_bytes as u64, Ordering::Relaxed);
        dropped
    }

    fn track(&mut self, datagram: &Datagram) {
        if let Some((frame, chunk)) = datagram.video {
            self.queued_shards.entry(frame).or_default().push(chunk);
        }
    }

    fn forget(&mut self, datagram: &Datagram) {
        let Some((frame, chunk)) = datagram.video else {
            return;
        };
        let Some(list) = self.queued_shards.get_mut(&frame) else {
            return;
        };
        if let Some(index) = list.iter().position(|item| *item == chunk) {
            list.swap_remove(index);
        }
        if list.is_empty() {
            self.queued_shards.remove(&frame);
        }
    }

    pub(super) fn queued_indices(&self, frame: u32) -> Vec<u16> {
        self.queued_shards.get(&frame).cloned().unwrap_or_default()
    }

    pub(super) fn push_back(&mut self, datagram: Datagram) {
        self.track(&datagram);
        self.queued_bytes += datagram.bytes.len();
        self.queue.push_back(datagram);
        state::OUTBOX_BYTES.store(self.queued_bytes as u64, Ordering::Relaxed);
    }

    pub(super) fn push_front(&mut self, datagram: Datagram) {
        self.track(&datagram);
        self.queued_bytes += datagram.bytes.len();
        self.queue.push_front(datagram);
        state::OUTBOX_BYTES.store(self.queued_bytes as u64, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Stats {
    pub(super) frames_sent: u64,
    pub(super) bytes: u64,
    pub(super) errors: u64,
    pub(super) would_block: u64,
    pub(super) fec_repairs: u64,
    pub(super) retransmits: u64,
    /// Video datagrams handed to the socket, parity and resends included.
    pub(super) shards_sent: u64,
    pub(super) nacks: u64,
    pub(super) send_codes: Vec<i32>,
    /// From headset feedback: frames out of its decoder, frames it gave up on,
    /// and the slowest decode it reported. The first two are running totals.
    pub(super) client_decoded: u64,
    pub(super) client_lost: u64,
    pub(super) decode_ms_x10_max: u16,
    /// Most access units the headset reported inside its decoder.
    pub(super) decoder_queue_max: u16,
    pub(super) key_requests: u64,
}

pub(super) struct XorShift(pub(super) u64);

impl XorShift {
    pub(super) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

/// Pacing rate the send path uses, bytes per second: PACE_SCALE times the
/// larger of the set bitrate, the encoder's stretched budget and any backoff
/// pacing floor, grossed up for parity, capped at the dongle ceiling. Shared by
/// `flush` and the congestion controller so both measure the same drain speed.
pub(super) fn pacing_rate_bytes() -> f64 {
    let bitrate = f64::from(
        state::BITRATE_BPS
            .load(Ordering::Relaxed)
            .max(state::ENCODE_BPS.load(Ordering::Relaxed))
            .max(state::PACE_FLOOR_BPS.load(Ordering::Relaxed)),
    );
    let fec_share = f64::from(parity_share(
        state::CLIENT_FEC_SAFE.load(Ordering::Relaxed),
        false,
        state::LOSS_PERMILLE.load(Ordering::Relaxed),
    )) / 1000.0;
    let (scale, ceiling) = pace_scale();
    (scale * bitrate * (1.0 + fec_share) / 8.0).min(ceiling)
}

/// Pacing rate as a multiple of the bitrate, and its ceiling in bytes per
/// second. `--dev` may set FRAME_DESKTOP_PACE_X100 (125 is 1.25 times) and
/// FRAME_DESKTOP_PACE_CEIL_MBPS.
fn pace_scale() -> (f64, f64) {
    static CHOSEN: std::sync::OnceLock<(f64, f64)> = std::sync::OnceLock::new();
    *CHOSEN.get_or_init(|| {
        let knob = |name: &str| {
            crate::devlog::requested()
                .then(|| std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok()))
                .flatten()
        };
        let scale = knob("FRAME_DESKTOP_PACE_X100")
            .map(|v| v / 100.0)
            .unwrap_or(PACE_SCALE);
        let ceiling = knob("FRAME_DESKTOP_PACE_CEIL_MBPS")
            .map(|v| v * 1_000_000.0 / 8.0)
            .unwrap_or(PACE_CEILING);
        crate::devlog::action(format!(
            "pace scale {scale} ceiling {} Mbit/s",
            ceiling * 8.0 / 1_000_000.0
        ));
        (scale, ceiling)
    })
}

/// Sends what the token bucket allows. Returns true when the socket refused
/// a datagram, leaving it at the front of the queue.
pub(super) fn flush(
    socket: &UdpSocket,
    addr: SocketAddr,
    outbox: &mut Outbox,
    stats: &mut Stats,
    rng: &mut XorShift,
    drop_permille: u32,
) -> bool {
    let now = Instant::now();
    // Token bucket at min(PACE_SCALE x bitrate x (1 + FEC share), PACE_CEILING).
    // The frame budget stretch can give the encoder more than the base rate,
    // and a backoff cooldown holds a floor; pacing at the larger of those keeps
    // a bigger frame from leaving later and the queue draining during a cooldown.
    let rate = pacing_rate_bytes();
    let earned = now.duration_since(outbox.refilled).as_secs_f64() * rate;
    outbox.tokens = (outbox.tokens + earned).min(PACE_BURST);
    outbox.refilled = now;
    while let Some(front) = outbox.queue.front() {
        let size = front.bytes.len();
        if outbox.tokens < size as f64 {
            break;
        }
        if drop_permille > 0 && (rng.next() % 1000) < u64::from(drop_permille) {
            // Dev-only loss injection (S1 acceptance knob).
            outbox.tokens -= size as f64;
            outbox.queued_bytes -= size;
            let dropped = outbox.queue.pop_front().unwrap();
            outbox.forget(&dropped);
            continue;
        }
        match socket.send_to(&front.bytes, addr) {
            Ok(_) => {
                outbox.tokens -= size as f64;
                outbox.queued_bytes -= size;
                state::OUTBOX_BYTES.store(outbox.queued_bytes as u64, Ordering::Relaxed);
                let datagram = outbox.queue.pop_front().unwrap();
                outbox.forget(&datagram);
                if let Some((frame, _)) = datagram.video {
                    outbox.started.insert(frame);
                    stats.shards_sent += 1;
                }
                if let Some(end) = datagram.end {
                    crate::linkstats::note_frame_sent(end.width, end.height, end.capture_us);
                    stats.frames_sent += 1;
                    stats.bytes += end.bytes as u64;
                    if end.keyframe {
                        crate::devlog::action(format!(
                            "keyframe sent {}x{} bytes={} ms={}",
                            end.width,
                            end.height,
                            end.bytes,
                            end.queued.elapsed().as_millis()
                        ));
                    }
                }
            }
            Err(err) if retry_later(&err) => {
                stats.would_block += 1;
                note_send_error(stats, &err);
                return true;
            }
            Err(err) => {
                stats.errors += 1;
                note_send_error(stats, &err);
                outbox.queued_bytes -= size;
                state::OUTBOX_BYTES.store(outbox.queued_bytes as u64, Ordering::Relaxed);
                let dropped = outbox.queue.pop_front().unwrap();
                outbox.forget(&dropped);
            }
        }
    }
    false
}

fn retry_later(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::WouldBlock || err.raw_os_error() == Some(WSAENOBUFS)
}

fn note_send_error(stats: &mut Stats, err: &std::io::Error) {
    let code = err.raw_os_error().unwrap_or(0);
    if !stats.send_codes.contains(&code) {
        stats.send_codes.push(code);
        crate::devlog::action(format!("send error {code} first seen: {err}"));
    }
}

pub(super) fn raise_send_buffer(socket: &UdpSocket) -> i32 {
    use windows::Win32::Networking::WinSock::{
        getsockopt, setsockopt, SOCKET, SOL_SOCKET, SO_SNDBUF,
    };
    let raw = SOCKET(socket.as_raw_socket() as usize);
    unsafe {
        if setsockopt(raw, SOL_SOCKET, SO_SNDBUF, Some(&SEND_BUFFER.to_ne_bytes())) != 0 {
            crate::devlog::error(format!(
                "setsockopt SO_SNDBUF: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mut value = 0i32;
        let mut len = std::mem::size_of::<i32>() as i32;
        getsockopt(
            raw,
            SOL_SOCKET,
            SO_SNDBUF,
            windows::core::PSTR((&mut value as *mut i32).cast()),
            &mut len,
        );
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nack_skips_shards_still_in_the_queue() {
        let missing = [0, 1, 2, 40, 41];
        let still_queued = [2, 40, 41, 42];
        assert_eq!(shards_worth_resending(&missing, &still_queued), vec![0, 1]);
        assert!(shards_worth_resending(&missing, &missing).is_empty());
        assert_eq!(shards_worth_resending(&[7, 8], &[]), vec![7, 8]);
    }

    #[test]
    fn stale_drop_keeps_started_resent_and_the_newest_frame() {
        let mut outbox = Outbox::new();
        let shard = vec![0u8; 1000];
        for frame_id in 1..=4u32 {
            outbox.push_back(Datagram {
                bytes: shard.clone(),
                end: None,
                video: Some((frame_id, 0)),
            });
            outbox.push_back(Datagram {
                bytes: shard.clone(),
                end: None,
                video: Some((frame_id, 1)),
            });
        }
        // Frame 1 is partway to the client; frame 2 was asked for by a NACK.
        outbox.started.insert(1);
        outbox.resent.insert(2);
        let dropped = outbox.drop_stale_frames(4);
        assert_eq!(dropped, vec![3], "only the old un-started, un-resent frame 3 goes");
        let left: HashSet<u32> = outbox
            .queue
            .iter()
            .filter_map(|d| d.video.map(|(f, _)| f))
            .collect();
        assert_eq!(left, HashSet::from([1, 2, 4]));
        assert_eq!(
            outbox.queued_bytes,
            outbox.queue.iter().map(|d| d.bytes.len()).sum::<usize>()
        );
        assert!(!outbox.queued_shards.contains_key(&3));
    }

    #[test]
    fn retry_later_recognizes_would_block_and_wsaenobufs() {
        assert!(retry_later(&std::io::Error::from(
            std::io::ErrorKind::WouldBlock
        )));
        assert!(retry_later(&std::io::Error::from_raw_os_error(WSAENOBUFS)));
        assert!(!retry_later(&std::io::Error::from(
            std::io::ErrorKind::ConnectionReset
        )));
    }
}
