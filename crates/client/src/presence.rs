//! Headset user-presence debouncer (`XR_EXT_user_presence`).
//!
//! Taking the headset off briefly (adjusting the strap) must not blank the
//! screen or trigger a keyframe stall. Sustained absence pauses host capture,
//! encode, audio, and local GPU rendering; putting the headset back on resumes
//! immediately with a fresh keyframe.

use std::time::{Duration, Instant};

pub const ABSENCE_DEBOUNCE: Duration = Duration::from_millis(1500);

pub struct PresenceTracker {
    raw_present: bool,
    paused: bool,
    absent_since: Option<Instant>,
}

impl PresenceTracker {
    pub fn new() -> Self {
        Self {
            raw_present: true,
            paused: false,
            absent_since: None,
        }
    }

    /// Record a raw presence change from OpenXR. Returns `Some(true)` if the
    /// session was paused and should resume immediately.
    pub fn note_present(&mut self, present: bool, now: Instant) -> Option<bool> {
        self.raw_present = present;
        if present {
            self.absent_since = None;
            if self.paused {
                self.paused = false;
                return Some(true);
            }
            None
        } else {
            if self.absent_since.is_none() {
                self.absent_since = Some(now);
            }
            None
        }
    }

    /// Immediately pause (e.g., on `SessionState::STOPPING`) without waiting for debounce.
    pub fn force_absent(&mut self, now: Instant) -> Option<bool> {
        self.raw_present = false;
        self.absent_since.get_or_insert(now);
        if !self.paused {
            self.paused = true;
            Some(false)
        } else {
            None
        }
    }

    /// Advance debounce timer. Returns `Some(false)` once when sustained absence
    /// crosses `ABSENCE_DEBOUNCE`.
    pub fn tick(&mut self, now: Instant) -> Option<bool> {
        if !self.raw_present && !self.paused {
            if let Some(since) = self.absent_since {
                if now.saturating_duration_since(since) >= ABSENCE_DEBOUNCE {
                    self.paused = true;
                    return Some(false);
                }
            }
        }
        None
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }
}

pub fn control_message(present: bool) -> &'static str {
    if present {
        "cmd=presence;present=1"
    } else {
        "cmd=presence;present=0"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_removal_does_not_pause() {
        let mut t = PresenceTracker::new();
        let t0 = Instant::now();
        assert_eq!(t.note_present(false, t0), None);
        assert_eq!(t.tick(t0 + Duration::from_millis(800)), None);
        assert!(!t.is_paused());
        assert_eq!(t.note_present(true, t0 + Duration::from_millis(900)), None);
        assert_eq!(t.tick(t0 + Duration::from_secs(5)), None);
        assert!(!t.is_paused());
    }

    #[test]
    fn sustained_absence_pauses_once_and_resumes_immediately() {
        let mut t = PresenceTracker::new();
        let t0 = Instant::now();
        assert_eq!(t.note_present(false, t0), None);
        assert_eq!(t.tick(t0 + Duration::from_millis(1499)), None);
        assert_eq!(t.tick(t0 + ABSENCE_DEBOUNCE), Some(false));
        assert!(t.is_paused());
        assert_eq!(t.tick(t0 + Duration::from_secs(10)), None);
        assert_eq!(t.note_present(true, t0 + Duration::from_secs(11)), Some(true));
        assert!(!t.is_paused());
        assert_eq!(t.note_present(true, t0 + Duration::from_secs(12)), None);
    }

    #[test]
    fn force_absent_pauses_immediately_and_formats_control_cmd() {
        let mut t = PresenceTracker::new();
        let t0 = Instant::now();
        assert_eq!(t.force_absent(t0), Some(false));
        assert!(t.is_paused());
        assert_eq!(t.force_absent(t0), None);
        assert_eq!(t.note_present(true, t0 + Duration::from_millis(10)), Some(true));
        assert_eq!(control_message(false), "cmd=presence;present=0");
        assert_eq!(control_message(true), "cmd=presence;present=1");
    }
}
