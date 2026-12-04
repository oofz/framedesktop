//! Desktop pointer smoothing and click/double-click stabilization.

use super::math::{hit_pixel, ray_hit, surface_point_world, Hit, Screen, Vec3};

/// Desktop pointer state combining continuous One Euro ray smoothing (no reset
/// jump on trigger press) with click-freeze, pre-trigger lookback, drag
/// deadzone, and double-click spatial lock.
#[derive(Clone, Debug)]
pub struct DesktopAim {
    smoother: crate::pointer::RaySmoother,
    click: framedesktop_protocol::click::ClickStabilizer,
    hand: Option<usize>,
    elapsed_ms: u64,
}

/// Stabilized desktop aim result for one frame.
#[derive(Clone, Copy, Debug)]
pub struct DesktopAimSample {
    pub hit: Hit,
    pub pixel: (i32, i32),
    pub world_point: Vec3,
    #[cfg(test)]
    pub pinned: bool,
}

const DESK_HOVER_CUTOFF: f32 = 3.5;
const DESK_HOVER_BETA: f32 = 25.0;
const DESK_DRAG_CUTOFF: f32 = 2.0;
const DESK_DRAG_BETA: f32 = 18.0;

impl Default for DesktopAim {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopAim {
    pub fn new() -> Self {
        Self {
            smoother: crate::pointer::RaySmoother::new(DESK_HOVER_CUTOFF, DESK_HOVER_BETA),
            click: framedesktop_protocol::click::ClickStabilizer::new(),
            hand: None,
            elapsed_ms: 0,
        }
    }

    /// Clears smoothing and click-stabilization history (for example when the
    /// laser leaves the desktop panel or enters a UI sheet).
    pub fn clear(&mut self) {
        self.smoother.reset();
        self.click.clear();
        self.hand = None;
    }

    /// Advances the pointer by one frame for `hand_index` aiming at `screen`.
    /// Returns `None` when the ray misses `screen`.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        hand_index: usize,
        screen: &Screen,
        origin: Vec3,
        raw_dir: Vec3,
        trigger: bool,
        dt: f32,
        px_w: u32,
        px_h: u32,
    ) -> Option<DesktopAimSample> {
        let dt_safe = if dt.is_finite() && dt > 0.0 {
            dt.min(0.25)
        } else {
            1.0 / 90.0
        };
        self.elapsed_ms = self
            .elapsed_ms
            .saturating_add((dt_safe * 1000.0).round() as u64);

        // Require the raw ray to hit the panel before priming/updating.
        let raw_hit = ray_hit(screen, origin, raw_dir)?;
        if self.hand != Some(hand_index) {
            self.smoother.reset();
            self.click.clear();
            self.hand = Some(hand_index);
        }

        if trigger {
            self.smoother.set_params(DESK_DRAG_CUTOFF, DESK_DRAG_BETA);
        } else {
            self.smoother.set_params(DESK_HOVER_CUTOFF, DESK_HOVER_BETA);
        }
        let smoothed = self.smoother.smooth(
            crate::pointer::Vec3::new(raw_dir.x, raw_dir.y, raw_dir.z),
            dt_safe,
        );
        let dir = Vec3::new(smoothed.x, smoothed.y, smoothed.z);
        let hit = ray_hit(screen, origin, dir).unwrap_or(raw_hit);

        let (px, py, world_point) = if px_w > 0 && px_h > 0 {
            let (raw_x, raw_y) = hit_pixel(&hit, screen, px_w, px_h);
            let (sx, sy) = self
                .click
                .update(self.elapsed_ms, raw_x, raw_y, trigger, px_h);
            let u = (sx as f32 / px_w.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0);
            let v = (sy as f32 / px_h.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0);
            (sx, sy, surface_point_world(screen, u, v))
        } else {
            (0, 0, origin.add(dir.scale(hit.distance)))
        };

        Some(DesktopAimSample {
            hit,
            pixel: (px, py),
            world_point,
            #[cfg(test)]
            pinned: self.click.is_pinned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grab::math::default_screen;

    #[test]
    fn desktop_aim_stabilizes_clicks_unlocks_drags_and_locks_double_clicks() {
        let mut aim = DesktopAim::new();
        let screen = default_screen(16.0 / 9.0);
        let origin = Vec3::new(0.0, screen.center.y, 0.0);
        let dt = 1.0 / 90.0;
        let (w, h) = (2560, 1440);

        // Settle hover straight at screen center.
        let center_dir = Vec3::new(0.0, 0.0, -1.0);
        let mut hover_px = (0, 0);
        for _ in 0..10 {
            let s = aim
                .step(1, &screen, origin, center_dir, false, dt, w, h)
                .unwrap();
            hover_px = s.pixel;
            assert!(!s.pinned);
        }

        // Pull trigger with a slight recoil jitter (~0.5 deg down): stays pinned at pre-squeeze aim.
        let jitter_dir = Vec3::new(0.004, -0.009, -1.0);
        let press = aim
            .step(1, &screen, origin, jitter_dir, true, dt, w, h)
            .unwrap();
        assert_eq!(
            press.pixel, hover_px,
            "pre-trigger lookback pins exact hover pixel"
        );
        assert!(press.pinned);

        for frame in 0..6 {
            let s = if frame % 2 == 0 { 0.008 } else { -0.008 };
            let wobble = Vec3::new(s, -0.007, -1.0);
            let held = aim
                .step(1, &screen, origin, wobble, true, dt, w, h)
                .unwrap();
            assert_eq!(held.pixel, hover_px, "jitter during click never drags");
            assert!(held.pinned);
        }

        // Release stays on the pinned pixel.
        let release = aim
            .step(1, &screen, origin, jitter_dir, false, dt, w, h)
            .unwrap();
        assert_eq!(release.pixel, hover_px);
        assert!(!release.pinned);

        // Quick second click ~100 ms later with ~0.6 deg wrist drift locks to click 1.
        let drifted = Vec3::new(0.009, 0.006, -1.0);
        for _ in 0..8 {
            aim.step(1, &screen, origin, drifted, false, dt, w, h);
        }
        let click2 = aim
            .step(1, &screen, origin, drifted, true, dt, w, h)
            .unwrap();
        assert_eq!(click2.pixel, hover_px, "double-click locks onto click 1");
        assert!(click2.pinned);

        // Intentional drag 6 deg to the right breaks out of the deadzone cleanly.
        let drag_dir = Vec3::new(0.11, 0.0, -1.0);
        let mut dragged = click2;
        for _ in 0..12 {
            dragged = aim
                .step(1, &screen, origin, drag_dir, true, dt, w, h)
                .unwrap();
        }
        assert!(!dragged.pinned, "deliberate drag unlocks deadzone");
        assert!(
            dragged.pixel.0 > hover_px.0 + 100,
            "drag moved right: {:?}",
            dragged.pixel
        );
    }

    #[test]
    fn desktop_aim_returns_none_on_miss_and_resets_on_hand_switch() {
        let mut aim = DesktopAim::new();
        let screen = default_screen(16.0 / 9.0);
        let origin = Vec3::new(0.0, screen.center.y, 0.0);
        assert!(aim
            .step(0, &screen, origin, Vec3::new(0.0, 0.0, 1.0), false, 0.016, 1920, 1080)
            .is_none());
        let first = aim
            .step(0, &screen, origin, Vec3::new(0.0, 0.0, -1.0), true, 0.016, 1920, 1080)
            .unwrap();
        assert!(first.pinned);
        // Switching to the other hand clears click pinning and smoothing state.
        let switched = aim
            .step(1, &screen, origin, Vec3::new(0.0, 0.0, -1.0), false, 0.016, 1920, 1080)
            .unwrap();
        assert!(!switched.pinned);
    }
}
