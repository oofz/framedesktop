//! Adaptive bitrate (ABR) and fast congestion backoff controllers.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::state;

/// Desktop bitrate floor, bit/s. A 3440x1440 desktop turned to mush at
/// the old 15 Mbit/s floor; text needs bits more than it needs the last
/// increment of smoothness, so adaptation never goes below this (or the
/// user's preset cap, when that is lower).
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
            return CongestionStep {
                bitrate: next,
                pace_floor: self.held_rate,
                backed_off: true,
            };
        }

        if in_cooldown {
            self.last_tick_ms = now_ms;
            return CongestionStep {
                bitrate: current,
                pace_floor: self.held_rate,
                backed_off: false,
            };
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
        CongestionStep {
            bitrate,
            pace_floor: 0,
            backed_off: false,
        }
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
pub(super) struct Abr {
    pub(super) bitrate: u32,
    pub(super) last_feedback: Instant,
    last_down: Instant,
    /// Consecutive feedback reports that asked for a step down.
    strikes: u32,
}

/// Reports in a row (about 50 ms apart) before loss or delay steps the rate
/// down, so one burst does not cost a second of quality.
const ABR_DOWN_STRIKES: u32 = 2;

impl Abr {
    pub(super) fn new() -> Self {
        Self {
            bitrate: state::BITRATE_BPS.load(Ordering::Relaxed),
            last_feedback: Instant::now(),
            last_down: Instant::now() - Duration::from_secs(2),
            strikes: 0,
        }
    }

    pub(super) fn on_feedback(&mut self, feedback: &framedesktop_protocol::Feedback) {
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
        self.strikes = if wanted.is_some() {
            self.strikes.saturating_add(1)
        } else {
            0
        };
        if self.strikes >= ABR_DOWN_STRIKES
            && self.last_down.elapsed() >= Duration::from_millis(500)
        {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::outbox::{Datagram, Outbox};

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
        assert_eq!(
            abr_step_down(100_000_000, 0.20, 0, 100_000_000),
            Some(90_000_000)
        );
        assert_eq!(
            abr_step_down(100_000_000, 0.50, 0, 100_000_000),
            Some(70_000_000)
        );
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
        let big_frames = [
            447_000.0, 457_000.0, 523_000.0, 343_000.0, 609_000.0, 631_000.0,
        ];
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
            let step = ctl.step(
                now_ms,
                TEST_CAP,
                TEST_CAP,
                drain_ms(queue),
                TEST_INTERVAL_MS,
                true,
            );
            if step.backed_off {
                backoffs += 1;
            }
            assert_eq!(
                step.bitrate, TEST_CAP,
                "the rate never leaves the cap on big frames"
            );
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
        assert!(
            rate >= good * 9 / 10,
            "recovered to {rate}, want >= {}",
            good * 9 / 10
        );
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
                assert!(
                    step.pace_floor > bitrate,
                    "pacing holds above the backed-off rate"
                );
            }
            now_ms += 10;
        }
        assert!(
            first_backoff_ms.unwrap() <= 100,
            "a real stall backs off within 100 ms"
        );
        assert_eq!(
            bitrate, floor,
            "a 3 s stall reaches the floor, one halving per cooldown"
        );

        // Stall clears: a shallow queue and a quiet link. Recovery is fast.
        let clear_ms = now_ms;
        while now_ms <= clear_ms + 3_000 {
            let step = ctl.step(now_ms, bitrate, cap, 1, TEST_INTERVAL_MS, false);
            bitrate = step.bitrate;
            assert_eq!(
                step.pace_floor, 0,
                "the pacing floor lifts once the stall clears"
            );
            now_ms += 100;
        }
        assert!(
            bitrate >= cap * 9 / 10,
            "recovered to 90 percent of the cap within 3 s: {bitrate}"
        );

        // Latest-frame-wins keeps the queue near one frame while blocked: each new
        // frame arrives and the older un-started ones are shed.
        let mut outbox = Outbox::new();
        let shard = vec![0u8; 1400];
        for frame_id in 1..=30u32 {
            for chunk in 0..10u16 {
                outbox.push_back(Datagram {
                    bytes: shard.clone(),
                    end: None,
                    video: Some((frame_id, chunk)),
                });
            }
            let dropped = outbox.drop_stale_frames(frame_id);
            assert!(
                outbox.queued_bytes <= 20 * shard.len(),
                "backlog stays within about one frame"
            );
            if frame_id > 1 {
                assert_eq!(
                    dropped,
                    vec![frame_id - 1],
                    "the previous un-started frame is shed"
                );
            }
        }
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
        assert_eq!(
            abr_from_retransmits(ABR_FLOOR_BPS, cap, 70, 70 * 90),
            ABR_FLOOR_BPS
        );
        assert_eq!(
            abr_from_retransmits(50_000_000, 40_000_000, 70, 0),
            40_000_000
        );
        // Too few frames in the window leaves the rate untouched (only clamped).
        assert_eq!(abr_from_retransmits(80_000_000, cap, 7, 10_000), 80_000_000);
    }
}
