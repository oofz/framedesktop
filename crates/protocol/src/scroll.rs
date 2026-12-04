//! Shared thumbstick vertical scrolling for SteamVR and Standalone modes.
//!
//! Converts thumbstick Y deflection into smooth, high-resolution Windows
//! mouse-wheel units (`120` = one standard detent). Emits per-frame
//! velocity-proportional deltas with a quadratic speed ramp, an explicit
//! deadzone, and immediate accumulator clears on reversal or disable so drift
//! and mode switches never produce delayed jumps.

/// Thumbstick magnitude inside this radius is treated as neutral rest.
pub const DEADZONE: f32 = 0.08;
/// One standard Windows mouse-wheel detent (`WHEEL_DELTA`).
pub const WHEEL_DELTA: f32 = 120.0;
/// Gentle linear base speed at light stick deflection (notches/sec).
pub const LINEAR_NOTCHES_PER_SEC: f32 = 2.5;
/// Quadratic boost up to full stick deflection (notches/sec).
pub const QUAD_NOTCHES_PER_SEC: f32 = 15.5;

/// Picks the vertical thumbstick deflection to scroll with: prefers the aiming
/// hand (`primary`) when outside [`DEADZONE`], otherwise falls back to the
/// other hand (`secondary`).
pub fn pick_stick_y(primary: Option<f32>, secondary: Option<f32>) -> f32 {
    primary
        .filter(|y| y.is_finite() && y.abs() > DEADZONE)
        .or_else(|| secondary.filter(|y| y.is_finite() && y.abs() > DEADZONE))
        .unwrap_or(0.0)
}

/// Advances fractional Windows wheel-unit accumulation for one frame and
/// returns the vertical wheel delta (`120` = one standard detent) to inject.
pub fn step(accum: &mut f32, stick_y: f32, dt: f32, allowed: bool) -> i16 {
    if !allowed || !stick_y.is_finite() || !dt.is_finite() || dt <= 0.0 || stick_y.abs() <= DEADZONE {
        *accum = 0.0;
        return 0;
    }
    if *accum != 0.0 && accum.signum() != stick_y.signum() {
        *accum = 0.0;
    }
    let mag = ((stick_y.abs() - DEADZONE) / (1.0 - DEADZONE)).clamp(0.0, 1.0);
    let notches_per_sec = LINEAR_NOTCHES_PER_SEC * mag + QUAD_NOTCHES_PER_SEC * mag * mag;
    *accum += stick_y.signum() * notches_per_sec * WHEEL_DELTA * dt;
    let units = accum.trunc();
    if units == 0.0 {
        return 0;
    }
    *accum -= units;
    (units as i32).clamp(-1200, 1200) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_ignores_drift_and_clears_accumulator() {
        let mut accum = 55.0;
        for _ in 0..120 {
            assert_eq!(step(&mut accum, 0.06, 1.0 / 90.0, true), 0);
            assert_eq!(accum, 0.0);
        }
    }

    #[test]
    fn smooth_per_frame_rate_and_quadratic_ramp() {
        let mut accum = 0.0;
        let mut light_total = 0i32;
        let mut light_events = 0usize;
        for _ in 0..90 {
            let d = step(&mut accum, -0.25, 1.0 / 90.0, true) as i32;
            if d != 0 {
                light_events += 1;
                light_total += d;
                assert!(d < 0 && d.abs() < 120, "smooth fractional delta: {d}");
            }
        }
        assert!(light_events > 20, "light tilt scrolls smoothly across frames: {light_events}");
        assert!(light_total < 0);

        let mut up_total = 0i32;
        let mut up_events = 0usize;
        for _ in 0..90 {
            let d = step(&mut accum, 1.0, 1.0 / 90.0, true) as i32;
            if d != 0 {
                up_events += 1;
                up_total += d;
            }
        }
        assert_eq!(up_events, 90, "full tilt emits smooth delta every frame");
        assert!(up_total >= 16 * 120 && up_total <= 20 * 120, "1s full tilt: {up_total}");
        assert!(up_total.abs() > light_total.abs() * 10, "quadratic boost at full tilt");
    }

    #[test]
    fn reversal_and_disallow_clear_remainder() {
        let mut accum = 0.0;
        let _ = step(&mut accum, 1.0, 0.001, true);
        assert!(accum > 0.0);
        // Reversal resets positive remainder before accumulating negative.
        let d = step(&mut accum, -0.5, 1.0 / 90.0, true);
        assert!(d <= 0 && accum <= 0.0);
        assert_eq!(step(&mut accum, -1.0, 0.05, false), 0);
        assert_eq!(accum, 0.0);
    }

    #[test]
    fn pick_stick_prefers_primary_and_falls_back_to_secondary() {
        assert_eq!(pick_stick_y(Some(0.5), Some(-0.9)), 0.5);
        assert_eq!(pick_stick_y(Some(0.05), Some(-0.6)), -0.6);
        assert_eq!(pick_stick_y(None, Some(0.4)), 0.4);
        assert_eq!(pick_stick_y(Some(0.04), Some(-0.07)), 0.0);
        assert_eq!(pick_stick_y(Some(f32::NAN), Some(0.3)), 0.3);
    }
}
