//! UDP on the Frame dongle, protocol v2 (S1/S2/S3).
//!
//! Per-session keys are derived from HELLO nonces; sequence numbers are
//! 64-bit and never repeat under one key. Video frames carry Reed-Solomon
//! parity shards, the host keeps a 250 ms retransmit ring, and feedback
//! drives adaptive bitrate plus the token-bucket pacer (at most ~160 Mbit/s).

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use framedesktop_protocol::handshake::{ct_eq, Dh};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{
    chunk_video_fec, frame_hello, hello_payload, hello_transcript_bytes, is_hello_frame,
    is_version_mismatch, parse_hello, seal, AudioPacket, CursorPos, Hello, InputState, Packet,
    Session, DIR_HOST, FLAG_KEYFRAME, FLAG_RECOVERY, HELLO_FLAG_DONE_FILTER,
};

use crate::control::ControlHub;
use crate::encode::EncodedFrame;
use crate::input::{self, MonitorRect};
use crate::parity::parity_share;
use crate::state;

mod link;
#[cfg(test)]
mod link_tests;

use link::{HelloSeen, Link, Opened};

/// Stream and control listen on every local adapter.
pub const DEFAULT_BIND: &str = "0.0.0.0:27500";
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

struct FrameEnd {
    bytes: usize,
    keyframe: bool,
    width: u32,
    height: u32,
    queued: Instant,
    capture_us: u64,
}

struct Datagram {
    bytes: Vec<u8>,
    end: Option<FrameEnd>,
    /// Set for video shards so a NACK can tell what is still sitting in the queue.
    video: Option<(u32, u16)>,
}

struct Outbox {
    queue: VecDeque<Datagram>,
    queued_bytes: usize,
    tokens: f64,
    refilled: Instant,
    /// Shards accepted into the queue and not yet handed to the socket.
    queued_shards: HashMap<u32, Vec<u16>>,
    /// Frames that have had at least one shard handed to the socket. Such a
    /// frame is partway to the client, so latest-frame-wins must finish it
    /// (the client completes it with parity or a NACK) instead of dropping it.
    started: HashSet<u32>,
    /// Frames re-queued for a NACK. The client asked for these, so they are
    /// never shed as stale.
    resent: HashSet<u32>,
}

/// Shards a NACK may retransmit. A shard still in the outbox has not left
/// the PC, so sending it again only delays the original copy.
pub fn shards_worth_resending(missing: &[u16], still_queued: &[u16]) -> Vec<u16> {
    missing.iter().copied().filter(|index| !still_queued.contains(index)).collect()
}

impl Outbox {
    fn new() -> Self {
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

    fn clear(&mut self) {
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
    fn drop_stale_frames(&mut self, newest: u32) -> Vec<u32> {
        let mut dropped = Vec::new();
        self.queue.retain(|datagram| {
            let Some((frame, _)) = datagram.video else { return true };
            let shed = frame != newest && !self.started.contains(&frame) && !self.resent.contains(&frame);
            if shed && !dropped.contains(&frame) {
                dropped.push(frame);
            }
            !shed
        });
        for frame in &dropped {
            self.queued_shards.remove(frame);
        }
        self.queued_bytes = self.queue.iter().map(|datagram| datagram.bytes.len()).sum();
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
        let Some((frame, chunk)) = datagram.video else { return };
        let Some(list) = self.queued_shards.get_mut(&frame) else { return };
        if let Some(index) = list.iter().position(|item| *item == chunk) {
            list.swap_remove(index);
        }
        if list.is_empty() {
            self.queued_shards.remove(&frame);
        }
    }

    fn queued_indices(&self, frame: u32) -> Vec<u16> {
        self.queued_shards.get(&frame).cloned().unwrap_or_default()
    }

    fn push_back(&mut self, datagram: Datagram) {
        self.track(&datagram);
        self.queued_bytes += datagram.bytes.len();
        self.queue.push_back(datagram);
        state::OUTBOX_BYTES.store(self.queued_bytes as u64, Ordering::Relaxed);
    }

    fn push_front(&mut self, datagram: Datagram) {
        self.track(&datagram);
        self.queued_bytes += datagram.bytes.len();
        self.queue.push_front(datagram);
        state::OUTBOX_BYTES.store(self.queued_bytes as u64, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Stats {
    frames_sent: u64,
    bytes: u64,
    errors: u64,
    would_block: u64,
    fec_repairs: u64,
    retransmits: u64,
    /// Video datagrams handed to the socket, parity and resends included.
    shards_sent: u64,
    nacks: u64,
    send_codes: Vec<i32>,
    /// From headset feedback: frames out of its decoder, frames it gave up on,
    /// and the slowest decode it reported. The first two are running totals.
    client_decoded: u64,
    client_lost: u64,
    decode_ms_x10_max: u16,
    /// Most access units the headset reported inside its decoder.
    decoder_queue_max: u16,
    key_requests: u64,
}

/// Desktop bitrate floor, bit/s. A 3440x1440 desktop turned to mush at
/// the old 15 Mbit/s floor; text needs bits more than it needs the last
/// increment of smoothness, so adaptation never goes below this (or the
/// user's preset cap, when that is lower).
#[allow(dead_code)]
pub const ABR_FLOOR_BPS: u32 = 40_000_000;
/// Loss above this fraction (or a large queueing-delay gradient) is the
/// only reason to step down. A few lost datagrams must not crater the
/// rate: at the old 2% threshold, feedback every 50 ms multiplied the
/// bitrate by 0.85 each time and hit the floor in half a second.
pub const ABR_DOWN_LOSS: f64 = 0.10;

/// Floor for `cap`. A preset already under the floor, such as Battery, stays there.
pub fn abr_floor(cap: u32) -> u32 {
    ABR_FLOOR_BPS.min(cap.max(1)).max(1)
}

/// One ABR step-down decision, pure for tests. Returns the new bitrate
/// when a step down is warranted, else `None`. The preset cap is the
/// ceiling. Heavy loss steps below it, and stops at the floor.
pub fn abr_step_down(bitrate: u32, loss: f64, delay_gradient_us: i32, cap: u32) -> Option<u32> {
    if !(loss > ABR_DOWN_LOSS || delay_gradient_us > 5_000) {
        return None;
    }
    let floor = abr_floor(cap);
    if bitrate <= floor {
        return None;
    }
    let factor_num = if loss > 0.30 { 70u64 } else { 90 };
    let next = ((u64::from(bitrate) * factor_num / 100) as u32).max(floor);
    (next < bitrate).then_some(next)
}

/// How long the send queue must stay deep before the fast controller halves
/// the rate (E83). Shorter than the 100 ms the real-stall requirement allows,
/// and long enough that one big frame draining through does not trip it.
pub const BACKOFF_PERSIST_MS: u64 = 60;
/// After a backoff, hold the threshold and the pacing rate at the pre-backoff
/// value for this long, so a single event cannot chain down to the floor (E82).
pub const BACKOFF_COOLDOWN_MS: u64 = 500;
/// The queue is "deep" when it would take longer than this many frame intervals
/// to drain at the current pacing rate. Measured as time, not a frame count at
/// the base rate, so the stretched 1.6x budget and keyframes do not trip it.
pub const BACKOFF_DRAIN_FRAMES_X10: u64 = 15;
/// Fraction of the gap to the last-good rate left after one second of recovery
/// (E83). 0.4 closes about 60 percent of the gap a second, so a drop to the
/// 40 Mbit/s floor climbs back to 90 percent of a 300 Mbit/s cap inside 3 s.
pub const RECOVER_GAP_KEEP: f64 = 0.4;

/// Pacing rate the send path uses, bytes per second: PACE_SCALE times the
/// larger of the set bitrate, the encoder's stretched budget and any backoff
/// pacing floor, grossed up for parity, capped at the dongle ceiling. Shared by
/// `flush` and the congestion controller so both measure the same drain speed.
fn pacing_rate_bytes() -> f64 {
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

/// Recovery toward the last known-good rate. Closes the gap geometrically so the
/// climb is fast when far below and eases in near the top; never steps down, and
/// never past `last_good`. Pure for tests.
pub fn recover_bitrate(current: u32, last_good: u32, dt_s: f64) -> u32 {
    if current >= last_good {
        return last_good;
    }
    let keep = RECOVER_GAP_KEEP.powf(dt_s.max(0.0));
    let gap = f64::from(last_good - current);
    let next = f64::from(last_good) - gap * keep;
    (next.round() as u32).clamp(current, last_good)
}

/// What the fast controller decided this tick.
#[derive(Debug, PartialEq)]
pub struct CongestionStep {
    /// Bitrate to set now (unchanged, backed off, or recovered).
    pub bitrate: u32,
    /// Pacing floor to publish: the held pre-backoff rate during a cooldown,
    /// else 0.
    pub pace_floor: u32,
    /// True on the tick a backoff fires, so the caller forces a recovery frame.
    pub backed_off: bool,
}

/// Fast congestion controller (E83). Sits between the 1 Hz retransmit rule and
/// the 50 ms feedback rule and reacts to the send backlog measured as drain time
/// at the real pacing rate. It halves the rate only when the queue stays deep for
/// `BACKOFF_PERSIST_MS` with a corroborating link signal (a blocked socket,
/// would_block, a NACK, loss), holds for a cooldown so one event cannot cascade,
/// and recovers fast toward the rate that worked before. Timestamps are
/// milliseconds from a monotonic clock, so it is fully testable.
pub struct BackoffCtl {
    deep_since_ms: Option<u64>,
    cooldown_until_ms: u64,
    held_rate: u32,
    last_good: Option<u32>,
    last_tick_ms: u64,
}

impl BackoffCtl {
    pub fn new(now_ms: u64) -> Self {
        Self {
            deep_since_ms: None,
            cooldown_until_ms: 0,
            held_rate: 0,
            last_good: None,
            last_tick_ms: now_ms,
        }
    }

    /// `drain_ms` is queued bytes divided by the pacing rate; `interval_ms` the
    /// frame interval; `corroborated` whether a link signal backs the backlog up.
    pub fn step(
        &mut self,
        now_ms: u64,
        current: u32,
        cap: u32,
        drain_ms: u64,
        interval_ms: u64,
        corroborated: bool,
    ) -> CongestionStep {
        let floor = abr_floor(cap);
        let in_cooldown = now_ms < self.cooldown_until_ms;
        let threshold = interval_ms.max(1) * BACKOFF_DRAIN_FRAMES_X10 / 10;
        let deep = drain_ms > threshold;
        if deep {
            self.deep_since_ms.get_or_insert(now_ms);
        } else {
            self.deep_since_ms = None;
        }
        let persisted = self
            .deep_since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= BACKOFF_PERSIST_MS);

        if !in_cooldown && persisted && corroborated && current > floor {
            // One halving, then a cooldown that holds pacing at the old rate so
            // the queue drains at the old speed and the next tick cannot chain.
            self.last_good.get_or_insert(current);
            self.held_rate = current;
            self.cooldown_until_ms = now_ms + BACKOFF_COOLDOWN_MS;
            self.deep_since_ms = None;
            self.last_tick_ms = now_ms;
            let next = (current / 2).max(floor);
            return CongestionStep { bitrate: next, pace_floor: self.held_rate, backed_off: true };
        }

        if in_cooldown {
            self.last_tick_ms = now_ms;
            return CongestionStep { bitrate: current, pace_floor: self.held_rate, backed_off: false };
        }

        // Out of cooldown: pacing floor lifts. Recover toward the last-good rate
        // only while the link is quiet, so recovery never fights a real loss
        // step-down from the feedback controller.
        let dt_s = (now_ms.saturating_sub(self.last_tick_ms)) as f64 / 1000.0;
        self.last_tick_ms = now_ms;
        let mut bitrate = current;
        if !deep && !corroborated {
            if let Some(good) = self.last_good {
                bitrate = recover_bitrate(current, good.min(cap.max(floor)), dt_s);
                if bitrate >= good {
                    self.last_good = None;
                }
            }
        }
        CongestionStep { bitrate, pace_floor: 0, backed_off: false }
    }
}

/// Bitrate for the next second from how many shards were resent.
/// More than 40 resent shards per frame steps down hard, more than 15
/// steps down gently, and fewer than 3 steps up toward `cap`.
pub fn abr_from_retransmits(bitrate: u32, cap: u32, frames: u64, retried: u64) -> u32 {
    let floor = abr_floor(cap);
    let cap = cap.max(floor);
    let bitrate = bitrate.clamp(floor, cap);
    if frames < 8 {
        return bitrate;
    }
    let per = retried / frames;
    let next = if per > 40 {
        u64::from(bitrate) * 70 / 100
    } else if per > 15 {
        u64::from(bitrate) * 90 / 100
    } else if per < 3 {
        u64::from(bitrate) * 105 / 100
    } else {
        u64::from(bitrate)
    };
    (next as u32).clamp(floor, cap)
}

/// Adaptive bitrate controller state (S2).
struct Abr {
    bitrate: u32,
    last_feedback: Instant,
    last_down: Instant,
    /// Consecutive feedback reports that asked for a step down.
    strikes: u32,
}

/// Reports in a row (about 50 ms apart) before loss or delay steps the rate
/// down, so one burst does not cost a second of quality.
const ABR_DOWN_STRIKES: u32 = 2;

impl Abr {
    fn new() -> Self {
        Self {
            bitrate: state::BITRATE_BPS.load(Ordering::Relaxed),
            last_feedback: Instant::now(),
            last_down: Instant::now() - Duration::from_secs(2),
            strikes: 0,
        }
    }

    fn on_feedback(&mut self, feedback: &framedesktop_protocol::Feedback) {
        self.last_feedback = Instant::now();
        if feedback.refresh_millihz > 0 {
            crate::note_headset_hz(feedback.refresh_millihz);
        }
        let total = feedback.shards_received + feedback.shards_lost;
        let loss = if total > 0 {
            feedback.shards_lost as f64 / total as f64
        } else {
            0.0
        };
        state::LOSS_PERMILLE.store((loss * 1000.0) as u32, Ordering::Relaxed);
        // FEC share follows measured loss: 5% baseline, 10% above 0.5% loss.
        // (Stored in LOSS_PERMILLE consumer-side as permille of shards; the
        // capture path reads the same value to size parity.)
        let cap = state::BITRATE_CAP_BPS.load(Ordering::Relaxed).max(1);
        // The link controller may be under the cap. A preset change can
        // lower the ceiling; it does not jump the rate back up.
        if self.bitrate > cap {
            self.bitrate = cap;
            state::BITRATE_BPS.store(cap, Ordering::Relaxed);
        }
        let wanted = abr_step_down(self.bitrate, loss, feedback.delay_gradient_us, cap);
        self.strikes = if wanted.is_some() { self.strikes.saturating_add(1) } else { 0 };
        if self.strikes >= ABR_DOWN_STRIKES && self.last_down.elapsed() >= Duration::from_millis(500) {
            if let Some(next) = wanted {
                self.bitrate = next;
                self.last_down = Instant::now();
                state::BITRATE_BPS.store(self.bitrate, Ordering::Relaxed);
                crate::devlog::action(format!(
                    "abr down bitrate={} loss={:.3} delay_us={}",
                    self.bitrate, loss, feedback.delay_gradient_us
                ));
            }
        }
    }
}

struct RingEntry {
    at: Instant,
    chunks: Vec<framedesktop_protocol::VideoChunk>,
}

/// Builds a fresh host handshake HELLO: a new ephemeral X25519 key pair and
/// nonce, frozen for the session so its exact bytes bind the transcript.
/// Returns (ephemeral secret, HELLO, serialized HELLO payload), or `None` if
/// the OS RNG fails a draw. A failed draw MUST abort the session, never fall
/// back to a zero (and therefore fixed) ephemeral or nonce.
fn new_host_hello(width: u16, height: u16, codec: u8) -> Option<([u8; 32], Hello, Vec<u8>)> {
    let mut secret = [0u8; 32];
    if !crate::rng::os_random(&mut secret) {
        crate::devlog::error("RNG draw failed for host ephemeral; aborting session");
        return None;
    }
    let mut nonce = [0u8; 32];
    if !crate::rng::os_random(&mut nonce) {
        crate::devlog::error("RNG draw failed for host nonce; aborting session");
        return None;
    }
    let mut hello = Hello::new(DIR_HOST, width, height, nonce);
    hello.codecs = vec![codec];
    hello.ephemeral_public = X25519::public_from_secret(&secret);
    let bytes = hello_payload(&hello);
    Some((secret, hello, bytes))
}

/// Applies what a confirmed client's HELLO advertises: parity support,
/// software AV1 speed, codecs and refresh.
fn apply_client_hello(hello: &Hello, want_key: &AtomicBool, fresh: bool) {
    if hello.resume {
        want_key.store(true, Ordering::Relaxed);
        crate::devlog::action("client resumed after PC VR, keyframe armed");
    }
    let fec_safe = hello.flags & HELLO_FLAG_DONE_FILTER != 0;
    if state::CLIENT_FEC_SAFE.swap(fec_safe, Ordering::Relaxed) != fec_safe || fresh {
        crate::devlog::action(format!("client parity {}", if fec_safe { "on" } else { "off" }));
    }
    let soft_av1 = u32::from(hello.soft_av1_mpix);
    if state::HEADSET_AV1_SOFT_MPIX.swap(soft_av1, Ordering::Relaxed) != soft_av1 {
        crate::devlog::action(format!(
            "client AV1 software decode {soft_av1} Mpixel/s, cap {:?} fps",
            state::soft_av1_fps()
        ));
        crate::apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
    }
    if !hello.codecs.is_empty() {
        // Saved encoder when the headset listed it.
        // Otherwise H.264, then HEVC. AV1 only when chosen.
        let saved = state::CODEC.load(Ordering::Relaxed);
        let mut chosen = crate::control::negotiate_codec(saved, &hello.codecs);
        // `--dev` measurement only: the saved encoder stays the user's choice.
        if let Some(forced) = dev_codec().filter(|codec| hello.codecs.contains(codec)) {
            chosen = forced;
        }
        if chosen != state::CODEC.load(Ordering::Relaxed) {
            state::CODEC.store(chosen, Ordering::Relaxed);
            crate::devlog::action(format!("codec negotiated {chosen}"));
        }
    }
    if hello.refresh_millihz > 0 {
        crate::note_headset_hz(hello.refresh_millihz);
    }
}

/// Starts streaming to a newly attached client from a clean outbox and a keyframe.
fn attach_client(
    from: SocketAddr,
    outbox: &mut Outbox,
    skip_until_key: &mut bool,
    want_key: &AtomicBool,
    audio_started: &mut bool,
    audio_tx: &Sender<Vec<u8>>,
) {
    outbox.clear();
    *skip_until_key = true;
    want_key.store(true, Ordering::Relaxed);
    state::CLIENT_CONNECTED.store(true, Ordering::Relaxed);
    if let Ok(mut addr) = state::CLIENT_ADDR.lock() {
        *addr = from.to_string();
    }
    crate::hostsys::keep_awake(true);
    if !*audio_started {
        *audio_started = true;
        crate::audio::spawn(audio_tx.clone());
    }
    crate::devlog::action(format!("client hello {from}, keyframe forced"));
}

#[allow(clippy::too_many_arguments)]
pub fn serve(
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    geometry: Arc<Mutex<MonitorRect>>,
    want_key: Arc<AtomicBool>,
    bind: &str,
    video_rx: Receiver<EncodedFrame>,
    hub: Arc<ControlHub>,
) -> Result<()> {
    let socket = match UdpSocket::bind(bind) {
        Ok(socket) => socket,
        Err(err) => {
            crate::devlog::error(format!("bind {bind} failed: {err}"));
            return Err(err.into());
        }
    };
    socket.set_nonblocking(true)?;
    crate::devlog::action(format!("bind {bind}"));
    crate::devlog::action(format!("socket sndbuf {}", raise_send_buffer(&socket)));

    // Audio packets arrive from the WASAPI capture thread once connected.
    let (audio_tx, audio_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut audio_started = false;
    // Microphone uplink render (W9): renders into a user-chosen endpoint.
    let (mic_tx, mic_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    crate::micrender::spawn(mic_rx);
    let mut audio_index = 0u32;
    let mut audio_prev: Vec<u8> = Vec::new();

    // The OS CSPRNG must be healthy before any ephemeral key is drawn; a weak
    // or stuck RNG would undermine every session, so refuse to serve.
    if let Err(fault) = crate::rng::startup_health_check() {
        crate::devlog::error(format!("RNG health check failed ({fault:?}); refusing to serve"));
        return Err(anyhow::anyhow!("OS RNG unhealthy"));
    }
    let mut long_term = *hub.long_term.lock().unwrap();
    // Forward-secret handshake state. The ephemeral key, nonce and HELLO are
    // regenerated per client session; the long-term secret is only a PSK mixed
    // into the key schedule, never an AEAD key.
    let mut link = Link::default();
    let mut client: Option<SocketAddr> = None;
    let mut outbox = Outbox::new();
    let mut skip_until_key = true;
    let mut seq = 1u64;
    let mut frame_id = 1u32;
    let mut last_hello = Instant::now() - Duration::from_secs(3);
    let mut last_seen = Instant::now();
    let mut last_summary = Instant::now();
    let mut decrypt_log = Instant::now() - Duration::from_secs(3);
    let mut decrypt_since = 0u32;
    let mut stats = Stats::default();
    let mut abr = Abr::new();
    let loop_start = Instant::now();
    let mut backoff = BackoffCtl::new(0);
    let mut cong_wb_prev = 0u64;
    let mut cong_nack_prev = 0u64;
    let mut cong_retrans_prev = 0u64;
    let mut paced_frames = 0u64;
    let mut paced_retried = 0u64;
    let mut ring: VecDeque<RingEntry> = VecDeque::new();
    let mut prev_input = InputState::default();
    let mut last_cursor: Option<CursorPos> = None;
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    let drop_permille: u32 = if crate::devlog::requested() {
        std::env::var("FRAME_DESKTOP_DROP_PERMILLE").ok().and_then(|v| v.parse().ok()).unwrap_or(0)
    } else {
        0
    };
    if drop_permille > 0 {
        crate::devlog::action(format!("dev drop injection {drop_permille} permille"));
    }
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        loop {
            match socket.recv_from(&mut buf) {
                Ok((size, from)) => {
                    // Windows loops the beacon's subnet broadcast back to this socket.
                    if is_own_beacon(&buf[..size]) {
                        continue;
                    }
                    let current = *hub.long_term.lock().unwrap();
                    if current != long_term {
                        long_term = current;
                        link = Link::default();
                        client = None;
                        crate::devlog::action("long-term secret replaced");
                    }
                    // A peer speaking a different protocol version: reject with a
                    // clear message rather than a silent decrypt failure.
                    if is_version_mismatch(&buf[..size]) {
                        state::PROTOCOL_MISMATCH.store(true, Ordering::Relaxed);
                        if decrypt_log.elapsed() >= Duration::from_secs(2) {
                            crate::devlog::action(format!("rejected {from}: incompatible app version"));
                            decrypt_log = Instant::now();
                        }
                        continue;
                    }
                    // HELLO is plaintext (no session key exists yet); it carries
                    // the peer's ephemeral public and bootstraps the handshake.
                    if is_hello_frame(&buf[..size]) {
                        let client_hello_bytes = hello_transcript_bytes(&buf[..size]).to_vec();
                        let hello = match parse_hello(&buf[..size]) {
                            Ok(hello) => hello,
                            Err(_) => {
                                stats.errors += 1;
                                continue;
                            }
                        };
                        hub.note_client_hello();
                        state::PROTOCOL_MISMATCH.store(false, Ordering::Relaxed);
                        let seen = link.on_hello(&hello, &client_hello_bytes, &long_term, || {
                            let monitor = *geometry.lock().unwrap();
                            new_host_hello(monitor.width as u16, monitor.height as u16, state::CODEC.load(Ordering::Relaxed))
                        });
                        match seen {
                            HelloSeen::Keepalive => {
                                // Only a timed-out session re-attaches on a
                                // HELLO; an unauthenticated copy from another
                                // address must not redirect a live stream.
                                let fresh = client.is_none();
                                if client.is_some_and(|addr| addr != from) {
                                    continue;
                                }
                                client = Some(from);
                                apply_client_hello(&hello, &want_key, fresh);
                                push(&lines, format!("client {from}"));
                                if fresh {
                                    attach_client(from, &mut outbox, &mut skip_until_key, &want_key, &mut audio_started, &audio_tx);
                                }
                            }
                            HelloSeen::Answer(host_hello) => {
                                // Our own confirmation waits for the client's, so
                                // the client opens its control channel only after
                                // the TCP keys below have been published.
                                let _ = socket.send_to(&frame_hello(&host_hello), from);
                                crate::devlog::action(format!("client hello {from}, candidate session awaiting confirmation"));
                            }
                            HelloSeen::Rejected(reason) => {
                                crate::devlog::action(format!("handshake rejected from {from}: {reason}"));
                            }
                        }
                        continue;
                    }
                    // Everything else is sealed. Only the confirmed session's
                    // packets are honored; a candidate's only promote it.
                    let packet = match link.open(&buf[..size]) {
                        Opened::Packet(_, packet) => packet,
                        Opened::Promoted => {
                            let Some(active) = link.active.as_ref() else { continue };
                            // The control channel gets its own per-session TCP
                            // keys; the long-term secret is never an AEAD key.
                            *hub.session.lock().unwrap() = Some(active.tcp);
                            let bytes = seal(&active.udp.send, DIR_HOST, seq, &Packet::Confirm(active.tag));
                            seq = seq.wrapping_add(1);
                            let _ = socket.send_to(&bytes, from);
                            crate::devlog::action(format!("client confirmed {from}, forward-secret session installed"));
                            client = Some(from);
                            last_seen = Instant::now();
                            apply_client_hello(&active.client, &want_key, true);
                            push(&lines, format!("client {from}"));
                            // The outbox holds datagrams sealed under the
                            // replaced keys, so the new session starts clean.
                            attach_client(from, &mut outbox, &mut skip_until_key, &want_key, &mut audio_started, &audio_tx);
                            continue;
                        }
                        Opened::Pending => continue,
                        Opened::Replay(pkt_seq) => {
                            crate::devlog::action(format!("replay dropped seq={pkt_seq}"));
                            continue;
                        }
                        Opened::ConfirmMismatch => {
                            crate::devlog::action("confirmation mismatch from client");
                            continue;
                        }
                        Opened::Undecryptable => {
                            stats.errors += 1;
                            decrypt_since = decrypt_since.saturating_add(1);
                            if decrypt_log.elapsed() >= Duration::from_secs(2) {
                                crate::devlog::action(format!("decrypt failure from {from} x{decrypt_since}"));
                                decrypt_since = 0;
                                decrypt_log = Instant::now();
                            }
                            continue;
                        }
                    };
                    let Some((session, mine)) = link.active.as_ref().map(|active| (active.udp, active.tag)) else {
                        continue;
                    };
                    last_seen = Instant::now();
                    match packet {
                        Packet::Confirm(tag) => {
                            if ct_eq(&tag, &mine) {
                                // Echo our confirmation so a client that lost
                                // the first one (and is therefore resending
                                // its own) still receives ours.
                                let bytes = seal(&session.send, DIR_HOST, seq, &Packet::Confirm(mine));
                                seq = seq.wrapping_add(1);
                                let _ = socket.send_to(&bytes, from);
                            } else {
                                crate::devlog::action("confirmation mismatch from client");
                            }
                        }
                        Packet::KeyRequest => {
                            stats.key_requests += 1;
                            want_key.store(true, Ordering::Relaxed);
                            crate::devlog::action(format!("keyframe request (last resort) from {from}"));
                        }
                        Packet::Feedback(feedback) => {
                            abr.on_feedback(&feedback);
                            crate::linkstats::note_feedback(&feedback);
                            stats.fec_repairs += feedback.frames_repaired as u64;
                            stats.client_decoded += u64::from(feedback.frames_decoded);
                            stats.client_lost += u64::from(feedback.frames_lost);
                            stats.decode_ms_x10_max = stats.decode_ms_x10_max.max(feedback.decode_ms_x10);
                            stats.decoder_queue_max = stats.decoder_queue_max.max(feedback.decoder_queue);
                        }
                        Packet::Nack(nack) => {
                            stats.nacks += 1;
                            let resent = resend(&mut outbox, &ring, &nack, &session, &mut seq);
                            stats.retransmits += resent as u64;
                            if resent > 0 {
                                crate::devlog::action(format!("retransmit frame {} shards={}", nack.frame_id, resent));
                            }
                        }
                        Packet::Lost(lost) => {
                            state::WANT_RECOVERY.store(true, Ordering::Relaxed);
                            crate::devlog::action(format!(
                                "lost frame {} last_decoded={} recovery requested",
                                lost.frame_id, lost.last_decoded
                            ));
                        }
                        // Microphone audio is routed to a real output device, so
                        // it waits for the peer's confirmation like other media.
                        Packet::Audio(audio) => {
                            if audio.stream_id == framedesktop_protocol::AUDIO_STREAM_MIC {
                                let mut message = audio.first_frame.to_le_bytes().to_vec();
                                message.extend_from_slice(&audio.data);
                                let _ = mic_tx.send(message);
                            }
                        }
                        Packet::Ping(value) => {
                            let bytes = seal(&session.send, DIR_HOST, seq, &Packet::Pong(value));
                            seq = seq.wrapping_add(1);
                            let _ = socket.send_to(&bytes, from);
                        }
                        // Input is injected into the real desktop, so it is
                        // refused until the peer's confirmation has been verified.
                        Packet::Input(input) => {
                            let monitor = *geometry.lock().unwrap();
                            if let Err(err) = input::apply_input(monitor, &input, &mut prev_input) {
                                stats.errors += 1;
                                crate::devlog::error(format!("input state: {err:#}"));
                            }
                        }
                        Packet::Mouse(mouse) => {
                            let monitor = *geometry.lock().unwrap();
                            match input::apply_mouse(monitor, &mouse) {
                                Ok(()) => crate::devlog::action(format!("input injected mouse {},{}", mouse.x, mouse.y)),
                                Err(err) => {
                                    stats.errors += 1;
                                    crate::devlog::error(format!("input mouse: {err:#}"));
                                }
                            }
                        }
                        Packet::Button(button) => match input::apply_button(&button) {
                            Ok(()) => crate::devlog::action(format!(
                                "input injected button {} down={}",
                                button.button, button.down
                            )),
                            Err(err) => {
                                stats.errors += 1;
                                crate::devlog::error(format!("input button: {err:#}"));
                            }
                        },
                        Packet::Wheel(wheel) => match input::apply_wheel(&wheel) {
                            Ok(()) => crate::devlog::action(format!("input injected wheel {} h={}", wheel.delta, wheel.h_delta)),
                            Err(err) => {
                                stats.errors += 1;
                                crate::devlog::error(format!("input wheel: {err:#}"));
                            }
                        },
                        _ => {}
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => {
                    stats.errors += 1;
                    crate::devlog::error(format!("recv: {err}"));
                    break;
                }
            }
        }
        // Disconnect housekeeping: restore PC state after 5 s of silence.
        if state::CLIENT_CONNECTED.load(Ordering::Relaxed) && last_seen.elapsed() > Duration::from_secs(5) {
            state::CLIENT_CONNECTED.store(false, Ordering::Relaxed);
            if let Ok(mut addr) = state::CLIENT_ADDR.lock() {
                addr.clear();
            }
            client = None;
            crate::hostsys::keep_awake(false);
            if hub.settings.lock().map(|s| s.flag("lock_on_disconnect")).unwrap_or(false) {
                crate::hostsys::lock_workstation();
            }
            crate::devlog::action("client timeout, pc state restored");
        }
        // Media only ever goes out under the confirmed session; a client
        // address is only set once one exists.
        let session = link.session().filter(|_| client.is_some());
        if let (Some(addr), Some(session), Some(active)) = (client, session, link.active.as_ref()) {
            if last_hello.elapsed() >= Duration::from_secs(1) {
                // Plaintext HELLO carrying our frozen ephemeral public. It must
                // be the exact bytes used in the transcript, so we resend the
                // frozen HELLO rather than rebuilding it.
                let _ = socket.send_to(&frame_hello(&active.host_hello), addr);
                last_hello = Instant::now();
            }
            // Cursor position packets (Q4 step 2), sent on change.
            let current_cursor = state::CURSOR.lock().ok().and_then(|g| g.clone());
            if current_cursor != last_cursor {
                if let Some(cursor) = &current_cursor {
                    let bytes = seal(&session.send, DIR_HOST, seq, &Packet::CursorPos(cursor.clone()));
                    seq = seq.wrapping_add(1);
                    outbox.push_front(Datagram { bytes, end: None, video: None });
                }
                last_cursor = current_cursor;
            }
        }
        // Audio goes out promptly, ahead of queued video.
        if let (Some(addr), Some(session)) = (client, session) {
            while let Ok(pcm) = audio_rx.try_recv() {
                let mut payload = audio_prev.clone();
                payload.extend_from_slice(&pcm);
                audio_prev = pcm;
                let packet = Packet::Audio(AudioPacket {
                    stream_id: framedesktop_protocol::AUDIO_STREAM_PLAYBACK,
                    codec: 0,
                    flags: framedesktop_protocol::AUDIO_FLAG_REDUNDANCY,
                    channels: 2,
                    first_frame: audio_index.wrapping_mul(240),
                    capture_us: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_micros() as u64)
                        .unwrap_or(0),
                    data: payload,
                });
                audio_index = audio_index.wrapping_add(1);
                let bytes = seal(&session.send, DIR_HOST, seq, &packet);
                seq = seq.wrapping_add(1);
                let _ = socket.send_to(&bytes, addr);
            }
        }
        while let Ok(frame) = video_rx.try_recv() {
            // No video until a client is connected and its confirmation has
            // been verified (media before confirmation would leak the desktop
            // to an unauthenticated peer).
            let Some(session) = session else {
                if frame.keyframe {
                    crate::devlog::action(format!("keyframe skipped bytes={} not confirmed", frame.data.len()));
                }
                continue;
            };
            // Backpressure is applied on the capture side (it skips encode
            // while the outbox is deep). Here an encoded frame is never
            // discarded: dropping a P-frame would force a keyframe (S1).
            if skip_until_key && !frame.keyframe {
                continue;
            }
            skip_until_key = false;
            let ring_frame = queue_video(&mut outbox, &session, &mut seq, &mut frame_id, &frame);
            ring.push_back(RingEntry { at: Instant::now(), chunks: ring_frame });
            while ring.front().is_some_and(|entry| entry.at.elapsed() > Duration::from_millis(250)) {
                ring.pop_front();
            }
        }
        let blocked = if let Some(addr) = client {
            flush(&socket, addr, &mut outbox, &mut stats, &mut rng, drop_permille)
        } else {
            false
        };
        // Fast congestion response (E83), between the 1 Hz retransmit controller
        // and the 50 ms feedback one. The backlog is measured as drain time at
        // the real pacing rate, so a stretched or keyframe-sized frame draining
        // through does not look like congestion; only a backlog that stays deep
        // with a corroborating link signal (a blocked socket, would_block, a
        // NACK, loss) backs the rate off, and then only once per cooldown.
        if client.is_some() {
            let now_ms = loop_start.elapsed().as_millis() as u64;
            let fps = state::TARGET_FPS.load(Ordering::Relaxed).max(1);
            let interval_ms = u64::from(1000 / fps.max(1));
            let cap = state::BITRATE_CAP_BPS.load(Ordering::Relaxed).max(1);
            let current = state::BITRATE_BPS.load(Ordering::Relaxed);
            let rate = pacing_rate_bytes().max(1.0);
            let drain_ms = (outbox.queued_bytes as f64 * 1000.0 / rate) as u64;
            let wb_delta = stats.would_block.saturating_sub(cong_wb_prev);
            let nack_delta = stats.nacks.saturating_sub(cong_nack_prev);
            let retrans_delta = stats.retransmits.saturating_sub(cong_retrans_prev);
            cong_wb_prev = stats.would_block;
            cong_nack_prev = stats.nacks;
            cong_retrans_prev = stats.retransmits;
            let corroborated = blocked
                || wb_delta > 0
                || nack_delta > 0
                || retrans_delta > 0
                || state::LOSS_PERMILLE.load(Ordering::Relaxed) > 0;
            let step = backoff.step(now_ms, current, cap, drain_ms, interval_ms, corroborated);
            state::PACE_FLOOR_BPS.store(step.pace_floor, Ordering::Relaxed);
            if step.bitrate != current {
                state::BITRATE_BPS.store(step.bitrate, Ordering::Relaxed);
                abr.bitrate = step.bitrate;
            }
            if step.backed_off {
                crate::devlog::action(format!(
                    "congestion backoff bitrate={} drain_ms={drain_ms} backlog={} blocked={blocked}",
                    step.bitrate, outbox.queued_bytes
                ));
            }
            // Latest-frame-wins: on a real stall (socket blocked) with the queue
            // staying deep, shed whole un-started older frames so latency does not
            // pile up, then force a recovery the next picture can reference (the
            // shed frame never reaches the client's decoder).
            if blocked && drain_ms > interval_ms * BACKOFF_DRAIN_FRAMES_X10 / 10 {
                let dropped = outbox.drop_stale_frames(frame_id.wrapping_sub(1));
                if !dropped.is_empty() {
                    state::WANT_RECOVERY.store(true, Ordering::Relaxed);
                    crate::devlog::action(format!("stale frames dropped {} recovery requested", dropped.len()));
                }
            }
        }
        if last_summary.elapsed() >= Duration::from_secs(1) {
            let text = format!(
                "frames_sent={} bytes={} errors={} retransmits={} fec_repaired={} bitrate={} backlog={} would_block={} client_decoded={} client_lost={} key_requests={} decode_ms_max={:.1} decoder_queue_max={} shards_sent={} nacks={}",
                stats.frames_sent,
                stats.bytes,
                stats.errors,
                stats.retransmits,
                stats.fec_repairs,
                state::BITRATE_BPS.load(Ordering::Relaxed),
                outbox.queued_bytes,
                stats.would_block,
                stats.client_decoded,
                stats.client_lost,
                stats.key_requests,
                f32::from(stats.decode_ms_x10_max) / 10.0,
                stats.decoder_queue_max,
                stats.shards_sent,
                stats.nacks
            );
            stats.decode_ms_x10_max = 0;
            stats.decoder_queue_max = 0;
            let frames_now = stats.frames_sent;
            let retried_now = stats.retransmits;
            let cap = state::BITRATE_CAP_BPS.load(Ordering::Relaxed).max(1);
            let current = state::BITRATE_BPS.load(Ordering::Relaxed);
            let next = abr_from_retransmits(
                current,
                cap,
                frames_now.saturating_sub(paced_frames),
                retried_now.saturating_sub(paced_retried),
            );
            if next != current {
                let frames = frames_now.saturating_sub(paced_frames).max(1);
                let per = retried_now.saturating_sub(paced_retried) / frames;
                state::BITRATE_BPS.store(next, Ordering::Relaxed);
                abr.bitrate = next;
                crate::devlog::action(format!("abr link bitrate={next} retried_per_frame={per}"));
            }
            paced_frames = frames_now;
            paced_retried = retried_now;
            crate::linkstats::record_second(crate::linkstats::Totals {
                frames_sent: stats.frames_sent,
                bytes: stats.bytes,
                shards_sent: Some(stats.shards_sent),
                nacks: Some(stats.nacks),
                resent: stats.retransmits,
                fec_repairs: stats.fec_repairs,
                would_block: stats.would_block,
                errors: stats.errors,
                backlog_bytes: outbox.queued_bytes as u64,
            });
            let capture_us = crate::linkstats::snapshot().last.and_then(|second| second.capture_to_send).map(|timing| timing.avg_us);
            let text = state::with_headset_fields(&text, state::BITRATE_CAP_BPS.load(Ordering::Relaxed), capture_us);
            crate::devlog::action(format!("summary {text}"));
            state::set_stats(text);
            if let Some(Some(sent)) = crate::linkstats::snapshot().last.map(|second| second.capture_to_send) {
                crate::devlog::action(format!("capture_to_send us avg={} max={}", sent.avg_us, sent.max_us));
            }
            push(&lines, format!("frames {}", stats.frames_sent));
            last_summary = Instant::now();
        }
        // Safety IDR only when no feedback has arrived for 30 s (S1 part 5).
        if client.is_some() && abr.last_feedback.elapsed() > Duration::from_secs(30) {
            want_key.store(true, Ordering::Relaxed);
            abr.last_feedback = Instant::now();
            crate::devlog::action("safety keyframe after 30s without feedback");
        }
        let nap = if outbox.queue.is_empty() {
            1000
        } else if blocked {
            // The dongle has not taken the last datagram. Waiting here keeps
            // the rest in the paced queue instead of spinning on WouldBlock.
            500
        } else {
            0
        };
        if nap == 0 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_micros(nap));
        }
    }
    crate::hostsys::keep_awake(false);
    Ok(())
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
        let scale = knob("FRAME_DESKTOP_PACE_X100").map(|v| v / 100.0).unwrap_or(PACE_SCALE);
        let ceiling = knob("FRAME_DESKTOP_PACE_CEIL_MBPS").map(|v| v * 1_000_000.0 / 8.0).unwrap_or(PACE_CEILING);
        crate::devlog::action(format!("pace scale {scale} ceiling {} Mbit/s", ceiling * 8.0 / 1_000_000.0));
        (scale, ceiling)
    })
}

fn dev_codec() -> Option<u8> {
    crate::devknob::dev_knob("FRAME_DESKTOP_CODEC").and_then(|v| u8::try_from(v).ok())
}

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn resend(
    outbox: &mut Outbox,
    ring: &VecDeque<RingEntry>,
    nack: &framedesktop_protocol::Nack,
    session: &Session,
    seq: &mut u64,
) -> usize {
    let Some(entry) = ring.iter().rev().find(|entry| {
        entry.chunks.first().is_some_and(|chunk| chunk.frame_id == nack.frame_id)
    }) else {
        return 0;
    };
    let queued = outbox.queued_indices(nack.frame_id);
    let wanted = shards_worth_resending(&nack.missing, &queued);
    let mut sent = 0;
    for chunk in &entry.chunks {
        if !wanted.contains(&chunk.chunk_index) {
            continue;
        }
        // Fresh sequence number and fresh seal: never resend ciphertext.
        // Queued through the paced outbox (ahead of new video), never
        // blasted straight at the socket: un-paced bursts of ~110
        // shards crowded out the very frames they were repairing.
        // Shards still in the queue are skipped: a NACK can list them
        // before a large frame has finished leaving the PC.
        let bytes = seal(&session.send, DIR_HOST, *seq, &Packet::Video(chunk.clone()));
        *seq = seq.wrapping_add(1);
        outbox.resent.insert(nack.frame_id);
        outbox.push_front(Datagram { bytes, end: None, video: Some((nack.frame_id, chunk.chunk_index)) });
        sent += 1;
    }
    sent
}

/// A plaintext host beacon, which no client sends.
fn is_own_beacon(datagram: &[u8]) -> bool {
    framedesktop_protocol::parse_beacon(datagram).is_some()
}

fn queue_video(
    outbox: &mut Outbox,
    session: &Session,
    seq: &mut u64,
    frame_id: &mut u32,
    frame: &EncodedFrame,
) -> Vec<framedesktop_protocol::VideoChunk> {
    let flags = frame_flags(frame.keyframe, frame.recovery_frames.is_some());
    if let Some(frames) = frame.recovery_frames {
        state::publish_recovery(frames, *frame_id);
    }
    let parity_permille = parity_share(
        state::CLIENT_FEC_SAFE.load(Ordering::Relaxed),
        frame.keyframe,
        state::LOSS_PERMILLE.load(Ordering::Relaxed),
    );
    let codec = state::CODEC.load(Ordering::Relaxed);
    let chunks = chunk_video_fec(
        codec,
        flags,
        *frame_id,
        frame.capture_us,
        frame.width as u16,
        frame.height as u16,
        &frame.data,
        parity_permille,
    );
    *frame_id = frame_id.wrapping_add(1);
    let last = chunks.len().saturating_sub(1);
    // Interleave parity shards through the send window so a burst loss hits
    // data and parity evenly.
    let (data_chunks, parity_chunks): (Vec<_>, Vec<_>) = chunks
        .iter()
        .partition(|chunk| (chunk.chunk_index) < chunk.chunk_count);
    let mut ordered: Vec<&framedesktop_protocol::VideoChunk> = Vec::with_capacity(chunks.len());
    let mut parity_iter = parity_chunks.iter();
    let stride = if parity_chunks.is_empty() {
        usize::MAX
    } else {
        (data_chunks.len() / (parity_chunks.len() + 1)).max(1)
    };
    for (i, chunk) in data_chunks.iter().enumerate() {
        ordered.push(chunk);
        if (i + 1) % stride == 0 {
            if let Some(parity) = parity_iter.next() {
                ordered.push(parity);
            }
        }
    }
    for parity in parity_iter {
        ordered.push(parity);
    }
    for (index, chunk) in ordered.into_iter().enumerate() {
        let bytes = seal(&session.send, DIR_HOST, *seq, &Packet::Video(chunk.clone()));
        *seq = seq.wrapping_add(1);
        let end = (index == last).then(|| FrameEnd {
            bytes: frame.data.len(),
            keyframe: frame.keyframe,
            width: frame.width,
            height: frame.height,
            queued: Instant::now(),
            // A repeated picture has no capture of its own to time.
            capture_us: if frame.repeat { 0 } else { frame.capture_us },
        });
        outbox.push_back(Datagram { bytes, end, video: Some((chunk.frame_id, chunk.chunk_index)) });
    }
    chunks
}

/// Sends what the token bucket allows. Returns true when the socket refused
/// a datagram, leaving it at the front of the queue.
fn flush(socket: &UdpSocket, addr: SocketAddr, outbox: &mut Outbox, stats: &mut Stats, rng: &mut XorShift, drop_permille: u32) -> bool {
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

fn frame_flags(keyframe: bool, recovery: bool) -> u8 {
    let mut flags = 0;
    if keyframe {
        flags |= FLAG_KEYFRAME;
    }
    if recovery {
        flags |= FLAG_RECOVERY;
    }
    flags
}

fn note_send_error(stats: &mut Stats, err: &std::io::Error) {
    let code = err.raw_os_error().unwrap_or(0);
    if !stats.send_codes.contains(&code) {
        stats.send_codes.push(code);
        crate::devlog::action(format!("send error {code} first seen: {err}"));
    }
}

fn raise_send_buffer(socket: &UdpSocket) -> i32 {
    use windows::Win32::Networking::WinSock::{getsockopt, setsockopt, SOCKET, SOL_SOCKET, SO_SNDBUF};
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

fn push(lines: &Mutex<Vec<String>>, line: String) {
    let mut guard = lines.lock().unwrap();
    let key = line.split_whitespace().next().unwrap_or("").to_string();
    guard.retain(|item| item.split_whitespace().next() != Some(key.as_str()));
    guard.push(line);
}

#[cfg(test)]
mod tests {
    use super::*;
    use framedesktop_protocol::DIR_CLIENT;

    #[test]
    fn a_recovery_picture_carries_the_recovery_flag() {
        assert_eq!(frame_flags(false, false), 0);
        assert_eq!(frame_flags(true, false), FLAG_KEYFRAME);
        assert_eq!(frame_flags(false, true), FLAG_RECOVERY);
        assert_eq!(frame_flags(true, true), FLAG_KEYFRAME | FLAG_RECOVERY);
    }

    #[test]
    fn the_looped_back_beacon_is_not_a_decrypt_failure() {
        assert!(is_own_beacon(&framedesktop_protocol::beacon("0123456789abcdef", "ROOT")));
        let key = [7u8; 32];
        let sealed = seal(&key, DIR_CLIENT, 1, &Packet::KeyRequest);
        assert!(!is_own_beacon(&sealed));
    }

    #[test]
    fn a_nack_skips_shards_still_in_the_queue() {
        let missing = [0, 1, 2, 40, 41];
        let still_queued = [2, 40, 41, 42];
        assert_eq!(shards_worth_resending(&missing, &still_queued), vec![0, 1]);
        assert!(shards_worth_resending(&missing, &missing).is_empty());
        assert_eq!(shards_worth_resending(&[7, 8], &[]), vec![7, 8]);
    }

    #[test]
    fn abr_steps_below_the_cap_when_loss_stays_high() {
        let cap = 100_000_000u32;
        let mut bitrate = cap;
        for _ in 0..200 {
            if let Some(next) = abr_step_down(bitrate, 0.40, 0, cap) {
                bitrate = next;
            }
        }
        assert_eq!(bitrate, ABR_FLOOR_BPS);
        let battery = 40_000_000u32;
        assert_eq!(abr_step_down(battery, 0.40, 0, battery), None);
        assert_eq!(battery, ABR_FLOOR_BPS);
    }

    #[test]
    fn abr_tolerates_a_few_lost_datagrams() {
        assert_eq!(abr_step_down(100_000_000, 0.02, 0, 100_000_000), None);
        assert_eq!(abr_step_down(100_000_000, 0.09, 0, 100_000_000), None);
        assert_eq!(abr_step_down(100_000_000, 0.0, 2_000, 100_000_000), None);
        assert_eq!(abr_step_down(100_000_000, 0.20, 0, 100_000_000), Some(90_000_000));
        assert_eq!(abr_step_down(100_000_000, 0.50, 0, 100_000_000), Some(70_000_000));
    }

    // A 144 fps HEVC link paced at the 450 Mbit/s dongle ceiling: 6 ms frame
    // interval, so the 1.5-interval backoff threshold is 9 ms of drain.
    const TEST_RATE_BPS: f64 = 56_250_000.0;
    const TEST_INTERVAL_MS: u64 = 6;
    const TEST_CAP: u32 = 300_000_000;
    fn drain_ms(queued: f64) -> u64 {
        (queued * 1000.0 / TEST_RATE_BPS) as u64
    }

    #[test]
    fn big_frames_and_scene_cuts_do_not_trip_the_fast_backoff() {
        // The E82 regression: keyframes (447 to 523 KB), the desktop-to-game cut
        // (343 to 609 KB) and the 1.6x budget (about 631 KB at 300 Mbit/s, 95 fps)
        // each tripped a backoff. They are single frames that drain in one or two
        // intervals, so with a drain-time threshold, persistence and a clean link
        // they must not back off at all.
        let mut ctl = BackoffCtl::new(0);
        let drained_per_tick = TEST_RATE_BPS * 0.002; // a 2 ms tick
        let mut queue = 100_000.0f64;
        let big_frames = [447_000.0, 457_000.0, 523_000.0, 343_000.0, 609_000.0, 631_000.0];
        let mut backoffs = 0;
        let mut now_ms = 0u64;
        for (i, big) in big_frames.iter().cycle().take(600).enumerate() {
            // A normal 144 fps frame every ~3 ticks, a big one every 60 ticks.
            if i % 3 == 0 {
                queue += TEST_RATE_BPS / 2.0 / 144.0; // one P frame at the base rate
            }
            if i % 60 == 0 {
                queue += *big;
            }
            queue = (queue - drained_per_tick).max(0.0);
            // Corroborate every tick (a steady would_block) to prove persistence
            // alone holds the line even when a link signal is present.
            let step = ctl.step(now_ms, TEST_CAP, TEST_CAP, drain_ms(queue), TEST_INTERVAL_MS, true);
            if step.backed_off {
                backoffs += 1;
            }
            assert_eq!(step.bitrate, TEST_CAP, "the rate never leaves the cap on big frames");
            now_ms += 2;
        }
        assert_eq!(backoffs, 0, "big frames and scene cuts cause no backoffs");
    }

    #[test]
    fn recover_bitrate_closes_the_gap_fast() {
        let good = TEST_CAP;
        let floor = abr_floor(TEST_CAP);
        // From the floor, 3 s of 100 ms steps reaches 90 percent of the cap.
        let mut rate = floor;
        for _ in 0..30 {
            rate = recover_bitrate(rate, good, 0.1);
        }
        assert!(rate >= good * 9 / 10, "recovered to {rate}, want >= {}", good * 9 / 10);
        // Never overshoots or steps down.
        assert_eq!(recover_bitrate(good, good, 1.0), good);
        assert_eq!(recover_bitrate(good + 1, good, 1.0), good);
    }

    #[test]
    fn a_sustained_stall_backs_off_within_100ms_sheds_and_recovers() {
        let cap = TEST_CAP;
        let floor = abr_floor(cap);
        let mut ctl = BackoffCtl::new(0);
        let mut bitrate = cap;
        let mut first_backoff_ms = None;
        // Socket blocked for 3 s: a deep queue and a blocked socket every 10 ms.
        let deep = drain_ms(2_000_000.0); // ~284 ms, far over threshold
        let mut now_ms = 0u64;
        while now_ms <= 3_000 {
            let step = ctl.step(now_ms, bitrate, cap, deep, TEST_INTERVAL_MS, true);
            bitrate = step.bitrate;
            if step.backed_off {
                first_backoff_ms.get_or_insert(now_ms);
                // Pacing is held at the pre-backoff rate through the cooldown.
                assert!(step.pace_floor > bitrate, "pacing holds above the backed-off rate");
            }
            now_ms += 10;
        }
        assert!(first_backoff_ms.unwrap() <= 100, "a real stall backs off within 100 ms");
        assert_eq!(bitrate, floor, "a 3 s stall reaches the floor, one halving per cooldown");

        // Stall clears: a shallow queue and a quiet link. Recovery is fast.
        let clear_ms = now_ms;
        while now_ms <= clear_ms + 3_000 {
            let step = ctl.step(now_ms, bitrate, cap, 1, TEST_INTERVAL_MS, false);
            bitrate = step.bitrate;
            assert_eq!(step.pace_floor, 0, "the pacing floor lifts once the stall clears");
            now_ms += 100;
        }
        assert!(bitrate >= cap * 9 / 10, "recovered to 90 percent of the cap within 3 s: {bitrate}");

        // Latest-frame-wins keeps the queue near one frame while blocked: each new
        // frame arrives and the older un-started ones are shed.
        let mut outbox = Outbox::new();
        let shard = vec![0u8; 1400];
        for frame_id in 1..=30u32 {
            for chunk in 0..10u16 {
                outbox.push_back(Datagram { bytes: shard.clone(), end: None, video: Some((frame_id, chunk)) });
            }
            let dropped = outbox.drop_stale_frames(frame_id);
            assert!(outbox.queued_bytes <= 20 * shard.len(), "backlog stays within about one frame");
            if frame_id > 1 {
                assert_eq!(dropped, vec![frame_id - 1], "the previous un-started frame is shed");
            }
        }
    }

    #[test]
    fn stale_drop_keeps_started_resent_and_the_newest_frame() {
        let mut outbox = Outbox::new();
        let shard = vec![0u8; 1000];
        for frame_id in 1..=4u32 {
            outbox.push_back(Datagram { bytes: shard.clone(), end: None, video: Some((frame_id, 0)) });
            outbox.push_back(Datagram { bytes: shard.clone(), end: None, video: Some((frame_id, 1)) });
        }
        // Frame 1 is partway to the client; frame 2 was asked for by a NACK.
        outbox.started.insert(1);
        outbox.resent.insert(2);
        let dropped = outbox.drop_stale_frames(4);
        assert_eq!(dropped, vec![3], "only the old un-started, un-resent frame 3 goes");
        let left: HashSet<u32> = outbox.queue.iter().filter_map(|d| d.video.map(|(f, _)| f)).collect();
        assert_eq!(left, HashSet::from([1, 2, 4]));
        assert_eq!(outbox.queued_bytes, outbox.queue.iter().map(|d| d.bytes.len()).sum::<usize>());
        assert!(!outbox.queued_shards.contains_key(&3));
    }

    #[test]
    fn link_loss_lowers_bitrate_and_a_clean_second_raises_it() {
        let cap = 144_000_000u32;
        let down = abr_from_retransmits(cap, cap, 70, 70 * 90);
        assert_eq!(down, 100_800_000);
        let held = abr_from_retransmits(80_000_000, cap, 70, 70 * 10);
        assert_eq!(held, 80_000_000);
        let up = abr_from_retransmits(80_000_000, cap, 70, 70 * 2);
        assert_eq!(up, 84_000_000);
        assert_eq!(abr_from_retransmits(ABR_FLOOR_BPS, cap, 70, 70 * 90), ABR_FLOOR_BPS);
        assert_eq!(abr_from_retransmits(50_000_000, 40_000_000, 70, 0), 40_000_000);
    }
}
