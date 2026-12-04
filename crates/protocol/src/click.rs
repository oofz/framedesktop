//! Industry-standard click stabilization for VR laser pointers.
//!
//! Pulling a VR controller trigger causes three distinct failure modes for
//! desktop pointing:
//!
//! 1. **Pre-trigger squeeze dip:** the wrist pitches slightly in the 25-45 ms
//!    as the index finger loads the trigger before the click threshold trips.
//!    A short lookback ring buffer recovers the aim point from just before the
//!    squeeze when the hand was steady (and skips lookback during fast flicks).
//! 2. **Click-to-drag slip:** tiny tremor while the trigger is pressed moves
//!    the cursor by 5-20 px, turning intended clicks into micro-drags. Pinning
//!    the pointer at the press anchor until the ray leaves a resolution-scaled
//!    deadzone eliminates accidental drags while unlocking immediately for
//!    deliberate drags, text selection, and scrollbar pulls.
//! 3. **Double-click drift:** two quick clicks naturally land 10-25 px apart,
//!    outside Windows' 4x4 px double-click box. Locking a follow-up press
//!    within the double-click window and radius onto the first click's exact
//!    pixel makes double- and triple-clicks reliable.
//!
//! Pure, allocation-free, deterministic state machine shared by both the
//! standalone OpenXR client and the PC VR SteamVR scene.

/// Pre-trigger lookback window used to undo involuntary wrist pitch as the
/// finger begins squeezing the trigger.
pub const LOOKBACK_MS: u64 = 40;

/// Initial recoil grace window after trigger press where a slightly wider
/// deadzone absorbs the mechanical trigger-pull impulse.
pub const INITIAL_GRACE_MS: u64 = 160;

/// Deadzone multiplier applied during [`INITIAL_GRACE_MS`].
pub const INITIAL_DEADZONE_MULT: f32 = 1.35;

/// Click deadzone radius as a fraction of the desktop pixel height.
/// Scales angular tolerance consistently across 1080p (~17 px), 1440p (~23 px),
/// and 2160p (~35 px).
pub const DEADZONE_HEIGHT_FRAC: f32 = 0.016;

/// Lower clamp on click deadzone radius in desktop pixels.
pub const DEADZONE_MIN_PX: f32 = 16.0;

/// Upper clamp on click deadzone radius in desktop pixels.
pub const DEADZONE_MAX_PX: f32 = 44.0;

/// Lookback is skipped when the pointer moved farther than this multiple of
/// the deadzone over [`LOOKBACK_MS`], so intentional flick-clicks never lag.
pub const LOOKBACK_MAX_MULT: f32 = 2.0;

/// Time window after a completed click in which a nearby follow-up click
/// snaps to the exact same pixel so OS double- and triple-clicks succeed.
pub const DOUBLE_CLICK_WINDOW_MS: u64 = 450;

/// Spatial lock radius for follow-up clicks, as a multiple of the deadzone.
pub const DOUBLE_CLICK_RADIUS_MULT: f32 = 1.4;

const HISTORY_LEN: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
struct Sample {
    at_ms: u64,
    x: i32,
    y: i32,
    valid: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActivePress {
    anchor: (i32, i32),
    started_ms: u64,
    dragging: bool,
}

#[derive(Clone, Copy, Debug)]
struct LastClick {
    released_ms: u64,
    pos: (i32, i32),
}

/// Resolution-scaled click deadzone radius in desktop pixels.
pub fn deadzone_px(screen_h: u32) -> f32 {
    let h = screen_h.max(1) as f32;
    (h * DEADZONE_HEIGHT_FRAC).clamp(DEADZONE_MIN_PX, DEADZONE_MAX_PX)
}

fn dist_px(a: (i32, i32), b: (i32, i32)) -> f32 {
    let dx = (a.0 - b.0) as f32;
    let dy = (a.1 - b.1) as f32;
    (dx * dx + dy * dy).sqrt()
}

/// Stateful click stabilizer for one active desktop pointer.
#[derive(Clone, Debug)]
pub struct ClickStabilizer {
    history: [Sample; HISTORY_LEN],
    head: usize,
    press: Option<ActivePress>,
    last_click: Option<LastClick>,
}

impl Default for ClickStabilizer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClickStabilizer {
    pub fn new() -> Self {
        Self {
            history: [Sample::default(); HISTORY_LEN],
            head: 0,
            press: None,
            last_click: None,
        }
    }

    /// True while the trigger is held and still pinned inside the click deadzone.
    pub fn is_pinned(&self) -> bool {
        self.press.is_some_and(|p| !p.dragging)
    }

    /// True while the trigger is held and has broken out into an intentional drag.
    pub fn is_dragging(&self) -> bool {
        self.press.is_some_and(|p| p.dragging)
    }

    /// Drops an in-progress press and stale hover history (for example when
    /// the ray leaves the panel or switches away from the desktop).
    pub fn reset_press(&mut self) {
        self.press = None;
        self.history = [Sample::default(); HISTORY_LEN];
        self.head = 0;
    }

    /// Clears all state including the double-click spatial anchor (for example
    /// when the physical mouse takes over or the active pointing hand changes).
    pub fn clear(&mut self) {
        self.reset_press();
        self.last_click = None;
    }

    /// Feeds one pointer frame at monotonic timestamp `now_ms` and returns the
    /// stabilized `(x, y)` desktop pixel to report to the OS and aim reticle.
    pub fn update(&mut self, now_ms: u64, x: i32, y: i32, down: bool, screen_h: u32) -> (i32, i32) {
        let base_radius = deadzone_px(screen_h);

        if down {
            if let Some(mut press) = self.press {
                if !press.dragging {
                    let held_ms = now_ms.saturating_sub(press.started_ms);
                    let radius = if held_ms <= INITIAL_GRACE_MS {
                        base_radius * INITIAL_DEADZONE_MULT
                    } else {
                        base_radius
                    };
                    if dist_px((x, y), press.anchor) > radius {
                        press.dragging = true;
                        self.press = Some(press);
                        return (x, y);
                    }
                    self.press = Some(press);
                    return press.anchor;
                }
                return (x, y);
            }

            // Rising edge: choose the press anchor using pre-trigger lookback,
            // then apply double-click spatial lock if a clean click just landed
            // nearby.
            let candidate = self.lookback_anchor(now_ms, (x, y), base_radius);
            let anchor = match self.last_click {
                Some(prev)
                    if now_ms.saturating_sub(prev.released_ms) <= DOUBLE_CLICK_WINDOW_MS
                        && dist_px(candidate, prev.pos) <= base_radius * DOUBLE_CLICK_RADIUS_MULT =>
                {
                    prev.pos
                }
                _ => candidate,
            };
            self.press = Some(ActivePress {
                anchor,
                started_ms: now_ms,
                dragging: false,
            });
            return anchor;
        }

        // Trigger is up.
        if let Some(press) = self.press.take() {
            self.history = [Sample::default(); HISTORY_LEN];
            self.head = 0;
            if !press.dragging {
                // Clean click release: record double-click anchor and emit the
                // pinned pixel one last time so mouse-up lands on the exact
                // pixel as mouse-down.
                self.last_click = Some(LastClick {
                    released_ms: now_ms,
                    pos: press.anchor,
                });
                self.push_history(now_ms, press.anchor.0, press.anchor.1);
                return press.anchor;
            }
            // Release after an intentional drag does not arm double-click lock.
            self.last_click = None;
            self.push_history(now_ms, x, y);
            return (x, y);
        }

        // Plain hover: record sample for pre-trigger lookback and pass through.
        self.push_history(now_ms, x, y);
        (x, y)
    }

    fn push_history(&mut self, at_ms: u64, x: i32, y: i32) {
        self.history[self.head] = Sample { at_ms, x, y, valid: true };
        self.head = (self.head + 1) % HISTORY_LEN;
    }

    /// Picks the oldest recent hover sample within [`LOOKBACK_MS`] whose
    /// distance from the press sample indicates steady aim rather than a fast
    /// intentional sweep.
    fn lookback_anchor(&self, now_ms: u64, current: (i32, i32), base_radius: f32) -> (i32, i32) {
        let max_jump = base_radius * LOOKBACK_MAX_MULT;
        let mut chosen: Option<Sample> = None;
        for sample in &self.history {
            if !sample.valid {
                continue;
            }
            let age = now_ms.saturating_sub(sample.at_ms);
            if age > LOOKBACK_MS {
                continue;
            }
            if dist_px((sample.x, sample.y), current) > max_jump {
                continue;
            }
            let is_older = match chosen {
                None => true,
                Some(prev) => sample.at_ms < prev.at_ms,
            };
            if is_older {
                chosen = Some(*sample);
            }
        }
        chosen.map(|s| (s.x, s.y)).unwrap_or(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_scales_with_resolution_and_clamps() {
        let dz_1080 = deadzone_px(1080);
        let dz_1440 = deadzone_px(1440);
        let dz_2160 = deadzone_px(2160);
        assert!((dz_1080 - 17.28).abs() < 0.1, "1080p deadzone {dz_1080}");
        assert!((dz_1440 - 23.04).abs() < 0.1, "1440p deadzone {dz_1440}");
        assert!((dz_2160 - 34.56).abs() < 0.1, "2160p deadzone {dz_2160}");
        assert_eq!(deadzone_px(480), DEADZONE_MIN_PX);
        assert_eq!(deadzone_px(8000), DEADZONE_MAX_PX);
    }

    #[test]
    fn hover_passes_through_and_click_pins_through_recoil_and_release() {
        let mut stab = ClickStabilizer::new();
        let h = 1440;
        // Hover over target button at (800, 500).
        assert_eq!(stab.update(100, 800, 500, false, h), (800, 500));
        assert_eq!(stab.update(111, 801, 500, false, h), (801, 500));
        assert_eq!(stab.update(122, 800, 501, false, h), (800, 501));

        // Finger starts squeezing: wrist pitches 14 px down right before trigger clicks.
        assert_eq!(stab.update(133, 802, 514, true, h), (800, 500), "lookback recovers pre-squeeze aim");
        assert!(stab.is_pinned());
        assert!(!stab.is_dragging());

        // Trigger recoil shakes the hand up to 28 px away during the 160 ms impulse grace.
        assert_eq!(stab.update(150, 808, 526, true, h), (800, 500), "recoil stays pinned");
        assert_eq!(stab.update(190, 792, 520, true, h), (800, 500), "jitter stays pinned");
        assert!(stab.is_pinned());

        // Release emits the exact pinned coordinate so mouse-up matches mouse-down.
        assert_eq!(stab.update(210, 806, 512, false, h), (800, 500), "release lands on anchor");
        assert!(!stab.is_pinned());
        assert!(!stab.is_dragging());

        // Next hover frame resumes tracking live aim.
        assert_eq!(stab.update(221, 830, 520, false, h), (830, 520));
    }

    #[test]
    fn fast_flick_click_does_not_lag_behind_via_lookback() {
        let mut stab = ClickStabilizer::new();
        let h = 1440;
        // Sweeping rapidly from x=400 to x=620 over 22 ms.
        stab.update(100, 400, 500, false, h);
        stab.update(111, 510, 500, false, h);
        // Click mid-flick at (620, 500): distance from earlier samples exceeds 2x deadzone.
        assert_eq!(stab.update(122, 620, 500, true, h), (620, 500));
    }

    #[test]
    fn deliberate_drag_unlocks_past_deadzone_and_does_not_arm_double_click() {
        let mut stab = ClickStabilizer::new();
        let h = 1440;
        stab.update(100, 300, 200, false, h);
        assert_eq!(stab.update(111, 300, 200, true, h), (300, 200));
        assert!(stab.is_pinned());

        // Move 45 px right: past even the initial grace deadzone (~31 px on 1440p).
        assert_eq!(stab.update(140, 345, 200, true, h), (345, 200));
        assert!(stab.is_dragging());
        assert!(!stab.is_pinned());

        // Continues following 1:1 even if dragged back near the start.
        assert_eq!(stab.update(160, 305, 200, true, h), (305, 200));
        assert!(stab.is_dragging());

        // Release at (310, 200) after a drag.
        assert_eq!(stab.update(180, 310, 200, false, h), (310, 200));
        assert!(!stab.is_dragging());

        // A quick click 100 ms later at (318, 205) does NOT snap to the old drag anchor.
        assert_eq!(stab.update(280, 318, 205, true, h), (318, 205));
    }

    #[test]
    fn double_and_triple_clicks_lock_to_the_first_clicks_exact_pixel() {
        let mut stab = ClickStabilizer::new();
        let h = 1440;

        // First click at (1200, 700).
        stab.update(100, 1200, 700, false, h);
        assert_eq!(stab.update(111, 1200, 700, true, h), (1200, 700));
        assert_eq!(stab.update(160, 1205, 708, false, h), (1200, 700));

        // Second click 180 ms later, hand drifted 22 px to (1216, 715) (within 1.4x ~32 px).
        assert_eq!(stab.update(320, 1216, 715, false, h), (1216, 715));
        assert_eq!(stab.update(340, 1216, 715, true, h), (1200, 700), "second click locks to click 1");
        assert_eq!(stab.update(390, 1220, 718, false, h), (1200, 700));

        // Third click 150 ms later also locks for triple-click paragraph selection.
        assert_eq!(stab.update(540, 1188, 690, true, h), (1200, 700), "triple click locks too");
        assert_eq!(stab.update(580, 1190, 692, false, h), (1200, 700));

        // Click after the 450 ms window expires starts fresh at the new location.
        assert_eq!(stab.update(1100, 1215, 712, false, h), (1215, 712));
        assert_eq!(stab.update(1111, 1215, 712, true, h), (1215, 712));
    }

    #[test]
    fn second_click_far_away_starts_fresh_instead_of_snapping() {
        let mut stab = ClickStabilizer::new();
        let h = 1440;
        stab.update(100, 400, 400, false, h);
        assert_eq!(stab.update(111, 400, 400, true, h), (400, 400));
        assert_eq!(stab.update(150, 400, 400, false, h), (400, 400));

        // 150 ms later, user clicks a neighbouring button 80 px away.
        assert_eq!(stab.update(280, 480, 400, false, h), (480, 400));
        assert_eq!(stab.update(300, 480, 400, true, h), (480, 400));
    }
}
