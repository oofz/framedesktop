//! Frame sequencing: reorder window, stale-frame drops, latest-wins.
//!
//! Assembled frames can complete out of order (a small frame finishes
//! while a bigger earlier frame is still collecting shards). Presenting
//! in completion order would show newer video before older video, and
//! decoding a P-frame before its reference corrupts the picture. This
//! sequencer holds briefly-out-of-order frames for a short window,
//! releases them strictly in frame-id order, drops anything that
//! arrives after its successor was already presented (stale), and
//! resynchronises on keyframes. Frame ids double as the ordering key;
//! capture timestamps travel with the frames end-to-end and are checked
//! by the same rule (an older capture is never presented after a newer
//! one — ids and capture order agree on a single host).
//!
//! Pure logic (ids, flags, and a caller-supplied millisecond clock), so
//! the ordering rules are unit-tested without a stream.

use std::collections::BTreeMap;

/// How long an out-of-order frame waits for its predecessor before the
/// gap is declared lost and the held frame is dropped as stale. It must
/// cover a NACK (`clientnet::nack_ready`) plus the resend's round trip.
pub const REORDER_WINDOW_MS: u64 = 45;

/// What the host said it will do for a loss, on the control channel.
/// Absent means the loss still waits for a real IDR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRecovery {
    /// The next P frame predicts from a reference the client still holds.
    Invalidate,
    /// An intra-refresh wave of this many pictures. The image fills in
    /// over that many frames.
    Wave(u32),
}

impl HostRecovery {
    /// Pictures the recovery is allowed to take before a missing picture
    /// counts as a failure. An invalidation is one picture.
    pub fn frames(self) -> u32 {
        match self {
            Self::Invalidate => 1,
            Self::Wave(n) => n.max(1),
        }
    }
}

/// Result of telling the sequencer a frame was lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// Keep feeding the decoder. Do not ask for a keyframe.
    Ride,
    /// Hold non-keyframes until an IDR, and ask for one keyframe.
    Break,
    /// A second loss while a no-IDR recovery was already feeding.
    /// Same as [`Loss::Break`]: one keyframe, not a stack of them.
    BreakDuringWave,
}

/// A loss the host is recovering without an IDR.
#[derive(Debug, Clone, Copy)]
struct Ride {
    lost_id: u32,
    /// When the loss was declared, ms.
    since_ms: u64,
    /// When the recovery picture was released. `None` while still waiting
    /// for the host to name that picture.
    started_ms: Option<u64>,
    /// Id of that recovery picture, once it has been released.
    recover_id: Option<u32>,
    limit: u32,
    frames_fed: u32,
    pictures_at_start: u64,
    saw_picture: bool,
}

/// Sequencer state. Feed every assembled frame with [`Sequencer::offer`],
/// call [`Sequencer::expire`] regularly, and decode exactly the ids
/// returned, in the returned order.
#[derive(Debug, Clone, Default)]
pub struct Sequencer {
    /// Last frame id released for presentation (in-order).
    last_presented: Option<u32>,
    /// Capture timestamp of the last presented frame.
    last_capture_us: u64,
    /// Frames held waiting for a predecessor: id -> offer time (ms).
    held: BTreeMap<u32, u64>,
    /// Frames dropped because they arrived too late or their reference
    /// never arrived. Reported in the per-second summary.
    stale_drops: u64,
    /// True when the stream needs a keyframe to resynchronise.
    broken: bool,
    /// A decoder reset, a connect, or an unsignalled loss. Stays set until
    /// a real keyframe, so a recovery picture cannot paper over it.
    hard_break: bool,
    /// Host policy from `cmd=recovery`. `None` is today's IDR path.
    host: Option<HostRecovery>,
    ride: Option<Ride>,
    /// Frame id the host named (or flagged) as the first recovery picture.
    recovery_at: Option<u32>,
    /// A gap the caller should report with Lost, once, while riding.
    pending_loss: Option<u32>,
    /// Held frames skipped because they sit before the recovery picture.
    /// The caller drops them instead of decoding them.
    discarded: Vec<u32>,
    /// Pictures the decoder had produced the last time the caller said so.
    pictures: u64,
}

impl Sequencer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stale_drops(&self) -> u64 {
        self.stale_drops
    }

    pub fn last_presented(&self) -> Option<u32> {
        self.last_presented
    }

    /// True while a keyframe is required before anything can be shown.
    /// A host no-IDR recovery in progress is not one of those times.
    pub fn needs_keyframe(&self) -> bool {
        if self.ride.is_some() && !self.hard_break {
            return false;
        }
        self.broken || (self.last_presented.is_none() && self.held.is_empty())
    }

    /// Forget the current reference (decoder reset, an unsignalled loss,
    /// an explicit keyframe request). Held frames are dropped as stale.
    /// The host recovery policy stays: the next loss can still ride it
    /// after a keyframe has resynchronised the stream.
    pub fn reset(&mut self) {
        self.stale_drops += self.held.len() as u64;
        self.held.clear();
        self.broken = true;
        self.hard_break = true;
        self.ride = None;
        self.recovery_at = None;
        self.pending_loss = None;
        self.discarded.clear();
    }

    /// Remember the host's no-IDR policy. `None` is the IDR path, which
    /// is what an older host and an unset `FRAME_DESKTOP_RECOVERY_FRAMES`
    /// both look like: they never send the notice.
    pub fn set_host_recovery(&mut self, mode: Option<HostRecovery>) {
        self.host = mode;
        if let (Some(mode), Some(ride)) = (mode, self.ride.as_mut()) {
            if ride.started_ms.is_none() {
                ride.limit = mode.frames();
            }
        }
    }

    /// The recovery picture the host named, if `offer` has not consumed it.
    pub fn recovery_target(&self) -> Option<u32> {
        self.recovery_at
    }

    /// The host named this frame as the first picture of a no-IDR recovery.
    /// The next [`Sequencer::offer`] of that id releases it across the gap.
    pub fn note_recovery_start(&mut self, frame_id: u32) {
        if self.hard_break {
            return;
        }
        self.recovery_at = Some(frame_id);
    }

    /// Pictures the decoder has handed back. A recovery that produces one
    /// is working; the wave is allowed to finish filling in.
    pub fn note_pictures(&mut self, pictures: u64) {
        self.pictures = pictures;
        if let Some(ride) = &mut self.ride {
            if pictures > ride.pictures_at_start {
                ride.saw_picture = true;
            }
        }
    }

    /// A frame was lost. With a host recovery notice, and no wave already
    /// feeding, the stream stays open and does not ask for a keyframe.
    /// A second loss once that wave is feeding, or any loss with no notice,
    /// breaks the stream until a real keyframe.
    pub fn on_loss(&mut self, frame_id: u32, now_ms: u64) -> Loss {
        if self.hard_break {
            return Loss::Break;
        }
        if self.host.is_none() || self.last_presented.is_none() {
            self.reset();
            return Loss::Break;
        }
        if let Some(ride) = self.ride {
            // A frame lost after the recovery picture has started feeding is
            // a second loss: the wave cannot cover it. The original gap, and
            // any further loss that still sits before that picture, is the
            // one wave we are already riding.
            if ride.started_ms.is_some() && frame_id != ride.lost_id {
                let during_wave = match ride.recover_id {
                    Some(at) => frame_id > at,
                    None => true,
                };
                if during_wave {
                    self.reset();
                    return Loss::BreakDuringWave;
                }
            }
            return Loss::Ride;
        }
        self.begin_wait(frame_id, now_ms);
        Loss::Ride
    }

    /// A gap the caller should report to the host, once. Set when a held
    /// run's predecessor expires while a host recovery is armed, which is
    /// the loss that has no partial frame of its own.
    pub fn take_pending_loss(&mut self) -> Option<u32> {
        self.pending_loss.take()
    }

    /// Frame ids [`Sequencer::offer`] skipped because they sit before the
    /// recovery picture. Drop them; do not decode them.
    pub fn take_discarded(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.discarded)
    }

    /// End a recovery that produced no picture for longer than its wave.
    /// Returns true when the stream just broke and one keyframe is due.
    pub fn poll_recovery(&mut self, now_ms: u64, frame_ms: u64) -> bool {
        let Some(ride) = self.ride else { return false };
        if ride.saw_picture {
            if ride.started_ms.is_some() && ride.frames_fed >= ride.limit {
                self.ride = None;
                self.recovery_at = None;
            }
            return false;
        }
        let frame_ms = frame_ms.max(1);
        let wave_ms = u64::from(ride.limit.max(1)).saturating_mul(frame_ms);
        let too_long = if let Some(started) = ride.started_ms {
            // Longer than the wave, plus one frame for the decoder to hand
            // the last refreshed picture back.
            now_ms.saturating_sub(started) > wave_ms.saturating_add(frame_ms)
        } else {
            // The recovery picture itself never arrived.
            now_ms.saturating_sub(ride.since_ms) > wave_ms.max(100)
        };
        if too_long {
            self.reset();
            true
        } else {
            false
        }
    }

    fn begin_wait(&mut self, lost_id: u32, now_ms: u64) {
        if self.ride.is_some() {
            return;
        }
        let limit = self.host.map(|mode| mode.frames()).unwrap_or(1);
        self.ride = Some(Ride {
            lost_id,
            since_ms: now_ms,
            started_ms: None,
            recover_id: None,
            limit,
            frames_fed: 0,
            pictures_at_start: self.pictures,
            saw_picture: false,
        });
        self.broken = false;
    }

    /// Offer one assembled frame. Returns the frame ids to decode now,
    /// in presentation order (possibly several, when a held run becomes
    /// releasable, or empty when this frame is held or dropped).
    pub fn offer(&mut self, frame_id: u32, keyframe: bool, capture_us: u64, now_ms: u64) -> Vec<u32> {
        if let Some(last) = self.last_presented {
            if frame_id <= last || capture_us < self.last_capture_us && frame_id == last {
                // Older than (or a duplicate of) what was already shown:
                // never present an older frame after a newer one.
                if self.recovery_at == Some(frame_id) {
                    self.recovery_at = None;
                }
                self.stale_drops += 1;
                return Vec::new();
            }
        }
        if keyframe {
            // A keyframe resynchronises from any state, as long as it is
            // not itself stale (checked above).
            if self.last_presented.is_some_and(|last| frame_id <= last) {
                self.stale_drops += 1;
                return Vec::new();
            }
            self.held.retain(|id, _| *id > frame_id);
            self.broken = false;
            self.hard_break = false;
            self.ride = None;
            self.recovery_at = None;
            self.pending_loss = None;
            self.last_presented = Some(frame_id);
            self.last_capture_us = capture_us;
            let mut out = vec![frame_id];
            self.drain_consecutive(&mut out);
            return out;
        }
        if self.recovery_at == Some(frame_id) && self.host.is_some() && !self.hard_break && self.last_presented.is_some() {
            return self.release_recovery(frame_id, capture_us, now_ms);
        }
        let Some(last) = self.last_presented else {
            // No reference yet: a P-frame cannot be decoded. Hold it
            // briefly in case the keyframe completes just after it.
            self.held.insert(frame_id, now_ms);
            return Vec::new();
        };
        if self.broken {
            self.held.insert(frame_id, now_ms);
            return Vec::new();
        }
        if frame_id == last + 1 {
            // The frame we had given up on arrived after all. The chain
            // is intact, so the recovery is unnecessary.
            if self.recovery_at == Some(frame_id) {
                self.recovery_at = None;
            }
            if self.ride.as_ref().is_some_and(|ride| ride.started_ms.is_none() && ride.lost_id == frame_id) {
                self.ride = None;
                self.recovery_at = None;
                self.pending_loss = None;
            }
            self.last_presented = Some(frame_id);
            self.last_capture_us = capture_us;
            let mut out = vec![frame_id];
            self.drain_consecutive(&mut out);
            self.note_fed(out.len() as u32);
            out
        } else {
            // Ahead of the reference: hold for the reorder window.
            self.held.insert(frame_id, now_ms);
            Vec::new()
        }
    }

    /// Release `frame_id` as the recovery picture, skipping the gap in
    /// front of it. Frames held before it referenced the lost picture
    /// and are discarded.
    fn release_recovery(&mut self, frame_id: u32, capture_us: u64, now_ms: u64) -> Vec<u32> {
        self.recovery_at = None;
        let mut skipped = Vec::new();
        self.held.retain(|id, _| {
            if *id <= frame_id {
                if *id != frame_id {
                    skipped.push(*id);
                }
                false
            } else {
                true
            }
        });
        self.stale_drops += skipped.len() as u64;
        self.discarded.extend(skipped);
        self.broken = false;
        if self.ride.is_none() {
            self.begin_wait(frame_id, now_ms);
        }
        if let Some(ride) = &mut self.ride {
            if ride.started_ms.is_none() {
                ride.started_ms = Some(now_ms);
            }
            ride.recover_id = Some(frame_id);
        }
        self.last_presented = Some(frame_id);
        self.last_capture_us = capture_us;
        let mut out = vec![frame_id];
        self.drain_consecutive(&mut out);
        if let Some(ride) = &mut self.ride {
            ride.frames_fed = ride.frames_fed.saturating_add(out.len() as u32);
        }
        out
    }

    fn note_fed(&mut self, n: u32) {
        if let Some(ride) = &mut self.ride {
            if ride.started_ms.is_some() {
                ride.frames_fed = ride.frames_fed.saturating_add(n);
            }
        }
    }

    fn drain_consecutive(&mut self, out: &mut Vec<u32>) {
        while let Some(last) = self.last_presented {
            let next = last + 1;
            if self.held.remove(&next).is_some() {
                self.last_presented = Some(next);
                out.push(next);
            } else {
                break;
            }
        }
    }

    /// Drop held frames whose predecessor has not arrived within the
    /// reorder window. Returns the dropped ids. Afterwards a keyframe
    /// is required (the held frames reference the missing one).
    pub fn expire(&mut self, now_ms: u64) -> Vec<u32> {
        let mut dropped = Vec::new();
        let expected = self.last_presented.map(|last| last + 1);
        for (id, offered) in self.held.iter() {
            if now_ms.saturating_sub(*offered) >= REORDER_WINDOW_MS && Some(*id) != expected {
                dropped.push(*id);
            }
        }
        // A held run with a missing head is undecodable as a whole, unless
        // the host is recovering that gap without an IDR. Then the frames
        // stay held until the recovery picture is named.
        if !dropped.is_empty() {
            let riding = self.ride.as_ref().is_some_and(|ride| ride.started_ms.is_some());
            if self.host.is_some() && !self.hard_break && !riding {
                if self.ride.is_none() {
                    if let Some(lost) = self.last_presented.map(|last| last + 1) {
                        self.begin_wait(lost, now_ms);
                        self.pending_loss = Some(lost);
                    }
                }
                return Vec::new();
            }
            for id in &dropped {
                self.held.remove(id);
            }
            self.stale_drops += dropped.len() as u64;
            self.broken = true;
            self.hard_break = true;
            self.ride = None;
            self.recovery_at = None;
            self.pending_loss = None;
        }
        dropped
    }
}

/// Whether to send a keyframe request now. A request stays in flight until a
/// keyframe arrives (`needs` goes false) or a second passes, so a stall asks
/// once and waits instead of flooding the stalled link (E81).
pub fn key_request_due(needs: bool, in_flight: bool, since_ms: u128) -> bool {
    needs && (!in_flight || since_ms >= 1000)
}

/// `cmd=recovery;mode=wave;frames=N` or `mode=invalidate`, optionally naming
/// the first recovery picture with `frame=`. Anything else is not a notice.
pub fn parse_recovery(text: &str) -> Option<(HostRecovery, Option<u32>)> {
    if framedesktop_protocol::control_get(text, "cmd") != Some("recovery") {
        return None;
    }
    let frame = framedesktop_protocol::control_get(text, "frame").and_then(|value| value.parse().ok());
    let mode = match framedesktop_protocol::control_get(text, "mode")? {
        "invalidate" => HostRecovery::Invalidate,
        "wave" => {
            let frames = framedesktop_protocol::control_get(text, "frames")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(1);
            HostRecovery::Wave(frames.max(1))
        }
        _ => return None,
    };
    Some((mode, frame))
}

/// Latest-wins selection for a burst of decoded frames waiting to be
/// presented: only the newest (highest id) is worth showing; the rest
/// are stale by definition. Returns the kept id (if any) and how many
/// were dropped.
pub fn latest_only(ids: &[u32]) -> (Option<u32>, u64) {
    match ids.iter().max() {
        Some(max) => (Some(*max), ids.len() as u64 - 1),
        None => (None, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_order_1_3_2_4_presents_1_3_4_in_id_order() {
        // Frames complete 1, 3, 2, 4: presentation must be 1, then
        // 2+3 (released in order when 2 lands), then 4 — i.e. the
        // viewer sees 1, 3's content only after 2, never 3 before 2.
        let mut seq = Sequencer::new();
        assert_eq!(seq.offer(1, true, 100, 0), vec![1]);
        assert_eq!(seq.offer(3, false, 300, 1), Vec::<u32>::new(), "3 is held");
        assert_eq!(seq.offer(2, false, 200, 2), vec![2, 3], "2 releases the run");
        assert_eq!(seq.offer(4, false, 400, 3), vec![4]);
        assert_eq!(seq.stale_drops(), 0);
    }

    #[test]
    fn frame_older_than_presented_is_dropped_stale() {
        let mut seq = Sequencer::new();
        seq.offer(1, true, 100, 0);
        seq.offer(2, false, 200, 1);
        seq.offer(3, false, 300, 2);
        // A retransmitted duplicate of frame 2 completes late.
        assert_eq!(seq.offer(2, false, 200, 3), Vec::<u32>::new());
        assert_eq!(seq.stale_drops(), 1);
        // And the stream continues unaffected.
        assert_eq!(seq.offer(4, false, 400, 4), vec![4]);
    }

    #[test]
    fn held_frame_expires_when_its_reference_never_arrives() {
        let mut seq = Sequencer::new();
        seq.offer(1, true, 100, 0);
        seq.offer(3, false, 300, 0); // frame 2 never completes
        assert_eq!(seq.expire(REORDER_WINDOW_MS - 1), Vec::<u32>::new());
        assert_eq!(seq.expire(REORDER_WINDOW_MS + 1), vec![3]);
        assert_eq!(seq.stale_drops(), 1);
        assert!(seq.needs_keyframe());
        // A fresh keyframe resynchronises.
        assert_eq!(seq.offer(9, true, 900, 40), vec![9]);
        assert_eq!(seq.offer(10, false, 1000, 41), vec![10]);
    }

    #[test]
    fn stall_then_burst_decodes_only_the_newest() {
        // The decoder stalls, then a burst of decoded frames is waiting:
        // presenting anything but the newest would show old video.
        let (kept, dropped) = latest_only(&[41, 42, 43, 44, 45]);
        assert_eq!(kept, Some(45));
        assert_eq!(dropped, 4);
        assert_eq!(latest_only(&[]), (None, 0));
        assert_eq!(latest_only(&[7]), (Some(7), 0));
    }

    #[test]
    fn p_frames_before_any_keyframe_are_not_presented() {
        let mut seq = Sequencer::new();
        assert_eq!(seq.offer(5, false, 500, 0), Vec::<u32>::new());
        assert!(seq.needs_keyframe() || seq.expire(REORDER_WINDOW_MS + 1) == vec![5]);
        assert_eq!(seq.offer(6, true, 600, 50), vec![6]);
    }

    #[test]
    fn keyframe_that_is_itself_stale_is_dropped() {
        let mut seq = Sequencer::new();
        seq.offer(10, true, 1000, 0);
        seq.offer(11, false, 1100, 1);
        assert_eq!(seq.offer(10, true, 1000, 2), Vec::<u32>::new());
        assert_eq!(seq.stale_drops(), 1);
        assert_eq!(seq.offer(12, false, 1200, 3), vec![12]);
    }

    fn requests(seq: &Sequencer) -> (u32, bool) {
        let mut in_flight = false;
        let mut sent = 0u32;
        // One pass at the moment of the loss, then a few checks inside the
        // second the previous request is still in flight.
        for wait in [0u128, 100, 500, 900] {
            if key_request_due(seq.needs_keyframe(), in_flight, wait) {
                sent += 1;
                in_flight = true;
            }
            if !seq.needs_keyframe() {
                in_flight = false;
            }
        }
        (sent, in_flight)
    }

    fn arm_and_show(seq: &mut Sequencer, mode: HostRecovery) {
        seq.set_host_recovery(Some(mode));
        seq.note_pictures(4);
        assert_eq!(seq.offer(1, true, 100, 0), vec![1]);
        assert_eq!(seq.offer(2, false, 200, 5), vec![2]);
    }

    #[test]
    fn a_loss_with_a_host_recovery_signal_keeps_frames_flowing() {
        for mode in [HostRecovery::Wave(16), HostRecovery::Invalidate] {
            let mut seq = Sequencer::new();
            arm_and_show(&mut seq, mode);
            assert_eq!(seq.on_loss(3, 20), Loss::Ride);
            assert!(seq.offer(4, false, 400, 25).is_empty(), "held until the host names the recovery picture");
            assert!(!seq.needs_keyframe());
            seq.note_recovery_start(4);
            assert_eq!(seq.offer(4, false, 400, 30), vec![4], "picture resumes at the recovery frame");
            assert_eq!(seq.take_discarded(), Vec::<u32>::new());
            assert_eq!(seq.offer(5, false, 500, 35), vec![5]);
            assert_eq!(seq.offer(6, false, 600, 40), vec![6]);
            assert!(!seq.needs_keyframe());
            assert_eq!(requests(&seq), (0, false), "{mode:?} does not ask for a keyframe");
        }
    }

    #[test]
    fn a_loss_with_no_signal_holds_and_asks_once() {
        let mut seq = Sequencer::new();
        assert!(seq.needs_keyframe(), "connect still wants a keyframe");
        seq.set_host_recovery(None);
        assert_eq!(seq.offer(1, true, 100, 0), vec![1]);
        assert_eq!(seq.offer(2, false, 200, 5), vec![2]);
        assert_eq!(seq.on_loss(3, 20), Loss::Break);
        assert!(seq.offer(4, false, 400, 25).is_empty(), "non-keyframes stay held");
        assert!(seq.offer(5, false, 500, 30).is_empty());
        assert!(seq.needs_keyframe());
        assert_eq!(requests(&seq), (1, true));
    }

    #[test]
    fn a_wave_with_no_picture_by_its_deadline_asks_once() {
        let mut seq = Sequencer::new();
        arm_and_show(&mut seq, HostRecovery::Wave(4));
        assert_eq!(seq.on_loss(3, 0), Loss::Ride);
        seq.note_recovery_start(4);
        // Recovery picture released at t = 10. Wave is 4 frames of 10 ms,
        // and the budget is one frame longer than that.
        assert_eq!(seq.offer(4, false, 400, 10), vec![4]);
        assert_eq!(seq.offer(5, false, 500, 20), vec![5]);
        assert_eq!(seq.offer(6, false, 600, 30), vec![6]);
        assert_eq!(seq.offer(7, false, 700, 40), vec![7]);
        seq.note_pictures(4);
        let frame_ms = 10u64;
        let budget = 4 * frame_ms + frame_ms;
        assert!(!seq.poll_recovery(10 + budget, frame_ms), "exactly the budget is not yet too long");
        assert!(seq.poll_recovery(10 + budget + 1, frame_ms));
        assert!(seq.needs_keyframe());
        assert_eq!(requests(&seq), (1, true));
    }

    #[test]
    fn a_second_loss_during_a_wave_asks_once() {
        let mut seq = Sequencer::new();
        arm_and_show(&mut seq, HostRecovery::Wave(16));
        assert_eq!(seq.on_loss(3, 20), Loss::Ride);
        // Another gap before the recovery picture is the same wave.
        assert_eq!(seq.on_loss(4, 25), Loss::Ride);
        seq.note_recovery_start(6);
        assert_eq!(seq.offer(6, false, 600, 40), vec![6]);
        assert_eq!(seq.on_loss(8, 50), Loss::BreakDuringWave);
        assert!(seq.needs_keyframe());
        assert!(seq.offer(9, false, 900, 55).is_empty());
        let (sent, in_flight) = requests(&seq);
        assert_eq!(sent, 1);
        assert!(in_flight);
        // A further loss while that request is in flight does not stack.
        assert_eq!(seq.on_loss(10, 60), Loss::Break);
        assert!(!key_request_due(seq.needs_keyframe(), true, 100));
        assert!(!key_request_due(seq.needs_keyframe(), true, 500));
    }

    #[test]
    fn a_decoder_reset_or_fresh_connect_still_wants_a_keyframe() {
        let mut seq = Sequencer::new();
        seq.set_host_recovery(Some(HostRecovery::Wave(16)));
        assert!(seq.needs_keyframe(), "connect wants a real keyframe");
        arm_and_show(&mut seq, HostRecovery::Wave(16));
        assert_eq!(seq.on_loss(3, 20), Loss::Ride);
        seq.note_recovery_start(4);
        assert_eq!(seq.offer(4, false, 400, 30), vec![4]);
        seq.reset();
        assert!(seq.needs_keyframe());
        assert!(seq.offer(5, false, 500, 40).is_empty(), "a reset is not papered over by the wave");
        assert_eq!(requests(&seq), (1, true));
    }

    #[test]
    fn recovery_notice_parses_wave_and_invalidate() {
        assert_eq!(
            parse_recovery("cmd=recovery;mode=wave;frames=16"),
            Some((HostRecovery::Wave(16), None))
        );
        assert_eq!(
            parse_recovery("cmd=recovery;mode=wave;frames=16;frame=40"),
            Some((HostRecovery::Wave(16), Some(40)))
        );
        assert_eq!(
            parse_recovery("cmd=recovery;mode=invalidate;frame=9"),
            Some((HostRecovery::Invalidate, Some(9)))
        );
        assert_eq!(parse_recovery("cmd=stats;game=0"), None);
        assert_eq!(parse_recovery("cmd=recovery;mode=idr"), None);
    }
}
