//! Read-only link statistics for the desktop Connection details view.
//!
//! The network, encoder, and feedback paths call the `note_*` and
//! `record_second` hooks. Until `record_second` is wired, the window thread
//! feeds the same model from the once-per-second summary line in
//! `state::stats()`, so frame, byte, resend, FEC, and would_block rates still
//! show.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod history;
mod summary;

pub use history::Ring;

/// Seconds of history the view keeps.
pub const HISTORY_SECONDS: usize = 60;

/// Cumulative counters since the network loop started. `None` means the
/// current source does not count that value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub frames_sent: u64,
    pub bytes: u64,
    pub shards_sent: Option<u64>,
    pub nacks: Option<u64>,
    pub resent: u64,
    pub fec_repairs: u64,
    pub would_block: u64,
    pub errors: u64,
    /// Instantaneous outbox depth, not cumulative.
    pub backlog_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub avg_us: u32,
    pub max_us: u32,
    pub count: u32,
}

/// Sums of the headset feedback reports that arrived in one second, plus the
/// newest gauge values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeadsetSecond {
    pub reports: u32,
    pub frames_decoded: u32,
    pub frames_lost: u32,
    pub frames_repaired: u32,
    pub shards_received: u32,
    pub shards_lost: u32,
    pub bytes_received: u64,
    pub decode_ms_x10: u16,
    pub decoder_queue: u16,
    pub delay_gradient_us: i32,
}

impl HeadsetSecond {
    /// Frames out of the headset decoder in this second.
    pub fn decoded_fps(&self) -> u32 {
        self.frames_decoded
    }

    pub fn loss_permille(&self) -> Option<u32> {
        let total = u64::from(self.shards_received) + u64::from(self.shards_lost);
        (total > 0).then(|| (u64::from(self.shards_lost) * 1000 / total) as u32)
    }
}

/// Per-frame averages of the encoder stages over the last second, in
/// microseconds: GPU copy and NV12 conversion, waiting for the encoder to
/// take input, ProcessInput, and ProcessInput to the finished access unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncodeStages {
    pub gpu_prep_us: u32,
    pub need_input_us: u32,
    pub submit_us: u32,
    pub output_us: u32,
    pub output_max_us: u32,
}

/// One second of link activity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Second {
    pub frames: u64,
    pub bytes: u64,
    pub shards: Option<u64>,
    pub nacks: Option<u64>,
    pub resent: u64,
    pub fec_repairs: u64,
    pub would_block: u64,
    pub errors: u64,
    pub backlog_bytes: u64,
    /// Adaptive bitrate target when the second closed.
    pub abr_bps: u32,
    pub cap_bps: u32,
    pub encode: Option<Timing>,
    pub stages: Option<EncodeStages>,
    pub capture_to_send: Option<Timing>,
    pub headset: Option<HeadsetSecond>,
}

impl Second {
    pub fn sent_bps(&self) -> u64 {
        self.bytes.saturating_mul(8)
    }
}

/// Counter difference. A counter that went backwards means the network loop
/// restarted, so the new value is the whole count since then.
pub fn step(prev: u64, now: u64) -> u64 {
    if now >= prev {
        now - prev
    } else {
        now
    }
}

pub fn second_between(prev: &Totals, now: &Totals) -> Second {
    let optional = |a: Option<u64>, b: Option<u64>| match (a, b) {
        (Some(a), Some(b)) => Some(step(a, b)),
        _ => None,
    };
    Second {
        frames: step(prev.frames_sent, now.frames_sent),
        bytes: step(prev.bytes, now.bytes),
        shards: optional(prev.shards_sent, now.shards_sent),
        nacks: optional(prev.nacks, now.nacks),
        resent: step(prev.resent, now.resent),
        fec_repairs: step(prev.fec_repairs, now.fec_repairs),
        would_block: step(prev.would_block, now.would_block),
        errors: step(prev.errors, now.errors),
        backlog_bytes: now.backlog_bytes,
        ..Second::default()
    }
}

struct Accum {
    sum_us: AtomicU64,
    count: AtomicU32,
    max_us: AtomicU32,
}

impl Accum {
    const fn new() -> Self {
        Self { sum_us: AtomicU64::new(0), count: AtomicU32::new(0), max_us: AtomicU32::new(0) }
    }

    fn note(&self, us: u64) {
        let us32 = us.min(u64::from(u32::MAX)) as u32;
        self.sum_us.fetch_add(us, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.max_us.fetch_max(us32, Ordering::Relaxed);
    }

    fn take(&self) -> Option<Timing> {
        let count = self.count.swap(0, Ordering::Relaxed);
        let sum = self.sum_us.swap(0, Ordering::Relaxed);
        let max_us = self.max_us.swap(0, Ordering::Relaxed);
        (count > 0).then(|| Timing { avg_us: (sum / u64::from(count)) as u32, max_us, count })
    }
}

struct FeedbackAccum {
    reports: AtomicU32,
    frames_decoded: AtomicU32,
    frames_lost: AtomicU32,
    frames_repaired: AtomicU32,
    shards_received: AtomicU32,
    shards_lost: AtomicU32,
    bytes_received: AtomicU64,
    decode_ms_x10: AtomicU32,
    decoder_queue: AtomicU32,
    delay_gradient_us: AtomicI32,
}

impl FeedbackAccum {
    const fn new() -> Self {
        Self {
            reports: AtomicU32::new(0),
            frames_decoded: AtomicU32::new(0),
            frames_lost: AtomicU32::new(0),
            frames_repaired: AtomicU32::new(0),
            shards_received: AtomicU32::new(0),
            shards_lost: AtomicU32::new(0),
            bytes_received: AtomicU64::new(0),
            decode_ms_x10: AtomicU32::new(0),
            decoder_queue: AtomicU32::new(0),
            delay_gradient_us: AtomicI32::new(0),
        }
    }

    fn take(&self) -> Option<HeadsetSecond> {
        let reports = self.reports.swap(0, Ordering::Relaxed);
        let second = HeadsetSecond {
            reports,
            frames_decoded: self.frames_decoded.swap(0, Ordering::Relaxed),
            frames_lost: self.frames_lost.swap(0, Ordering::Relaxed),
            frames_repaired: self.frames_repaired.swap(0, Ordering::Relaxed),
            shards_received: self.shards_received.swap(0, Ordering::Relaxed),
            shards_lost: self.shards_lost.swap(0, Ordering::Relaxed),
            bytes_received: self.bytes_received.swap(0, Ordering::Relaxed),
            decode_ms_x10: self.decode_ms_x10.load(Ordering::Relaxed) as u16,
            decoder_queue: self.decoder_queue.load(Ordering::Relaxed) as u16,
            delay_gradient_us: self.delay_gradient_us.load(Ordering::Relaxed),
        };
        (reports > 0).then_some(second)
    }
}

static HOOKED: AtomicBool = AtomicBool::new(false);
static ENCODE: Accum = Accum::new();
static CAPTURE_TO_SEND: Accum = Accum::new();
static FEEDBACK: FeedbackAccum = FeedbackAccum::new();
static FEEDBACK_SEEN: AtomicBool = AtomicBool::new(false);
static STAGES: Mutex<Option<EncodeStages>> = Mutex::new(None);
/// Width in the high 32 bits, height in the low 32. Zero until a frame is sent.
static FRAME_SIZE: AtomicU64 = AtomicU64::new(0);

struct Recorder {
    prev: Option<Totals>,
    last: Option<Second>,
    at: Option<Instant>,
    history: Ring<Second>,
}

static RECORDER: Mutex<Recorder> =
    Mutex::new(Recorder { prev: None, last: None, at: None, history: Ring::new(HISTORY_SECONDS) });

/// Network loop hook, once per second with the loop's cumulative counters.
pub fn record_second(totals: Totals) {
    HOOKED.store(true, Ordering::Relaxed);
    record_totals(totals, Instant::now());
}

/// Encoder hook, once per finished access unit.
pub fn note_encode(took: Duration) {
    ENCODE.note(took.as_micros() as u64);
}

/// Encoder hook, once per second with the stage averages.
pub fn note_stages(stages: EncodeStages) {
    *STAGES.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(stages);
}

/// Network hook, when the last shard of a frame leaves the socket.
/// `capture_us` is the frame's wall-clock capture stamp; 0 skips the timing.
pub fn note_frame_sent(width: u32, height: u32, capture_us: u64) {
    FRAME_SIZE.store((u64::from(width) << 32) | u64::from(height), Ordering::Relaxed);
    if capture_us == 0 {
        return;
    }
    let took = wall_us().saturating_sub(capture_us);
    if took < 10_000_000 {
        CAPTURE_TO_SEND.note(took);
    }
}

/// Network hook, once per headset feedback report.
pub fn note_feedback(feedback: &framedesktop_protocol::Feedback) {
    FEEDBACK_SEEN.store(true, Ordering::Relaxed);
    FEEDBACK.reports.fetch_add(1, Ordering::Relaxed);
    FEEDBACK.frames_decoded.fetch_add(feedback.frames_decoded, Ordering::Relaxed);
    FEEDBACK.frames_lost.fetch_add(feedback.frames_lost, Ordering::Relaxed);
    FEEDBACK.frames_repaired.fetch_add(feedback.frames_repaired, Ordering::Relaxed);
    FEEDBACK.shards_received.fetch_add(feedback.shards_received, Ordering::Relaxed);
    FEEDBACK.shards_lost.fetch_add(feedback.shards_lost, Ordering::Relaxed);
    FEEDBACK.bytes_received.fetch_add(feedback.bytes_received, Ordering::Relaxed);
    FEEDBACK.decode_ms_x10.store(u32::from(feedback.decode_ms_x10), Ordering::Relaxed);
    FEEDBACK.decoder_queue.store(u32::from(feedback.decoder_queue), Ordering::Relaxed);
    FEEDBACK.delay_gradient_us.store(feedback.delay_gradient_us, Ordering::Relaxed);
}

/// Window-thread fallback while `record_second` is not wired.
pub fn poll_summary(text: &str, now: Instant) {
    if HOOKED.load(Ordering::Relaxed) {
        return;
    }
    if let Some(totals) = summary::poll(text, now) {
        record_totals(totals, now);
    }
}

fn record_totals(totals: Totals, now: Instant) {
    let encode = ENCODE.take();
    let capture_to_send = CAPTURE_TO_SEND.take();
    let headset = FEEDBACK.take();
    let stages = STAGES.lock().unwrap_or_else(|poison| poison.into_inner()).take();
    let mut recorder = RECORDER.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(prev) = recorder.prev {
        let mut second = second_between(&prev, &totals);
        second.abr_bps = crate::state::BITRATE_BPS.load(Ordering::Relaxed);
        second.cap_bps = crate::state::BITRATE_CAP_BPS.load(Ordering::Relaxed);
        second.encode = encode;
        second.stages = stages;
        second.capture_to_send = capture_to_send;
        second.headset = headset;
        recorder.history.push(second);
        recorder.last = Some(second);
    }
    recorder.prev = Some(totals);
    recorder.at = Some(now);
}

/// What the hooks have wired so far, for labelling missing values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wired {
    pub per_second: bool,
    pub feedback: bool,
    pub frame_size: bool,
}

pub struct Snapshot {
    pub last: Option<Second>,
    pub age: Option<Duration>,
    pub history: Vec<Second>,
    pub frame_size: Option<(u32, u32)>,
    pub wired: Wired,
}

/// Last finished second's capture-to-send average, microseconds.
pub fn last_capture_to_send_us() -> Option<u32> {
    RECORDER
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .last
        .and_then(|second| second.capture_to_send)
        .map(|timing| timing.avg_us)
}

pub fn snapshot() -> Snapshot {
    let recorder = RECORDER.lock().unwrap_or_else(|poison| poison.into_inner());
    let size = FRAME_SIZE.load(Ordering::Relaxed);
    let frame_size = (size != 0).then(|| ((size >> 32) as u32, size as u32));
    Snapshot {
        last: recorder.last,
        age: recorder.at.map(|at| at.elapsed()),
        history: recorder.history.iter().copied().collect(),
        frame_size,
        wired: Wired {
            per_second: HOOKED.load(Ordering::Relaxed),
            feedback: FEEDBACK_SEEN.load(Ordering::Relaxed),
            frame_size: frame_size.is_some(),
        },
    }
}

fn wall_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_is_the_difference_of_two_totals() {
        let prev = Totals { frames_sent: 100, bytes: 1_000, resent: 5, would_block: 2, shards_sent: Some(900), ..Totals::default() };
        let now = Totals {
            frames_sent: 172,
            bytes: 9_000,
            resent: 17,
            would_block: 2,
            shards_sent: Some(1_500),
            backlog_bytes: 4_096,
            ..Totals::default()
        };
        let second = second_between(&prev, &now);
        assert_eq!(second.frames, 72);
        assert_eq!(second.bytes, 8_000);
        assert_eq!(second.sent_bps(), 64_000);
        assert_eq!(second.resent, 12);
        assert_eq!(second.would_block, 0);
        assert_eq!(second.shards, Some(600));
        assert_eq!(second.nacks, None);
        assert_eq!(second.backlog_bytes, 4_096);
    }

    #[test]
    fn a_restarted_counter_counts_from_zero() {
        assert_eq!(step(500, 40), 40);
        assert_eq!(step(40, 500), 460);
    }

    #[test]
    fn timing_averages_and_resets() {
        let acc = Accum::new();
        assert_eq!(acc.take(), None);
        acc.note(1_000);
        acc.note(3_000);
        assert_eq!(acc.take(), Some(Timing { avg_us: 2_000, max_us: 3_000, count: 2 }));
        assert_eq!(acc.take(), None);
    }

    #[test]
    fn headset_loss_is_per_mille_of_shards() {
        let second = HeadsetSecond { shards_received: 990, shards_lost: 10, ..HeadsetSecond::default() };
        assert_eq!(second.loss_permille(), Some(10));
        assert_eq!(HeadsetSecond::default().loss_permille(), None);
    }
}
