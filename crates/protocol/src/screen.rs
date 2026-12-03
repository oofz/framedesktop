//! Screen limits shared by the SteamVR scene and the standalone client.

/// Space kept inside a selection border before the label's own margin, dp or px.
pub const SELECTION_PAD: f32 = 8.0;
/// Space around the label, inside that pad. The border must not cross the text.
pub const SELECTION_TEXT_MARGIN: f32 = 8.0;

/// Text rectangle inside a selection border. `outer` is the border's box.
pub fn label_in_selection(left: f32, top: f32, right: f32, bottom: f32) -> (f32, f32, f32, f32) {
    let inset = SELECTION_PAD + SELECTION_TEXT_MARGIN;
    let right = if right.is_finite() { right } else { left };
    let bottom = if bottom.is_finite() { bottom } else { top };
    ((left + inset).min(right), (top + SELECTION_PAD).min(bottom), (right - inset).max(left), (bottom - SELECTION_PAD).max(top))
}

/// Horizontal slices of the curved screen. Both modes draw this many.
pub const CURVE_COLUMNS: usize = 64;
/// Cylinder radius in metres at `curve == 1`.
pub const STRONG_RADIUS: f32 = 1.2;
/// Radius the curve interpolates away from. `curve == 0` is exactly flat.
pub const FLAT_RADIUS: f32 = 10.0;
/// Tilt, degrees. Negative moves the top edge away from the viewer.
pub const TILT_MIN: f32 = -40.0;
/// Tilt, degrees.
pub const TILT_MAX: f32 = 40.0;

/// Thumbstick deflection inside this radius does not resize a gripped panel.
pub const GRIP_STICK_DEADZONE: f32 = 0.2;
/// Angular degrees per second at full deflection past the deadzone.
pub const GRIP_STICK_DEG_PER_SEC: f32 = 50.0;

/// Next angular width while one grip holds the panel.
///
/// `stick_y` above the deadzone grows the panel and below it shrinks the
/// panel, in proportion to how far the stick is pushed. Inside the deadzone
/// the width stays put. The result stays inside `[min_deg, max_deg]`.
/// Horizontal stick is not an input.
pub fn grip_stick_width(width_deg: f32, stick_y: f32, dt_s: f32, min_deg: f32, max_deg: f32) -> f32 {
    let min_deg = if min_deg.is_finite() { min_deg } else { 0.0 };
    let max_deg = if max_deg.is_finite() { max_deg.max(min_deg) } else { min_deg };
    let current = if width_deg.is_finite() { width_deg.clamp(min_deg, max_deg) } else { min_deg };
    let y = if stick_y.is_finite() { stick_y } else { 0.0 };
    if y.abs() <= GRIP_STICK_DEADZONE {
        return current;
    }
    let dt = if dt_s.is_finite() { dt_s.clamp(0.0, 0.1) } else { 0.0 };
    if dt == 0.0 {
        return current;
    }
    let span = (1.0 - GRIP_STICK_DEADZONE).max(1e-3);
    let amount = ((y.abs() - GRIP_STICK_DEADZONE) / span).clamp(0.0, 1.0);
    let next = current + y.signum() * amount * GRIP_STICK_DEG_PER_SEC * dt;
    if next.is_finite() { next.clamp(min_deg, max_deg) } else { current }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: f32 = 30.0;
    const MAX: f32 = 150.0;

    fn step(width: f32, stick_y: f32, dt: f32) -> f32 {
        grip_stick_width(width, stick_y, dt, MIN, MAX)
    }

    #[test]
    fn selection_label_sits_inside_the_border() {
        let (left, top, right, bottom) = label_in_selection(0.0, 0.0, 200.0, 48.0);
        assert!(left >= SELECTION_PAD + SELECTION_TEXT_MARGIN - 0.01);
        assert!(top >= SELECTION_PAD - 0.01);
        assert!(right <= 200.0 - SELECTION_PAD - SELECTION_TEXT_MARGIN + 0.01);
        assert!(bottom <= 48.0 - SELECTION_PAD + 0.01);
        assert!(right > left && bottom > top);
    }

    #[test]
    fn grip_stick_y_grows_shrinks_holds_and_clamps() {
        let dt = 0.05;
        let full = GRIP_STICK_DEG_PER_SEC * dt;
        let width = 90.0;
        let up = step(width, 1.0, dt);
        assert!((up - (width + full)).abs() < 1e-4, "{up}");
        let down = step(width, -1.0, dt);
        assert!((down - (width - full)).abs() < 1e-4, "{down}");
        assert!(up > width);
        assert!(down < width);

        let partial = 0.6;
        let amount = (partial - GRIP_STICK_DEADZONE) / (1.0 - GRIP_STICK_DEADZONE);
        let nudged = step(width, partial, dt);
        assert!((nudged - (width + amount * full)).abs() < 1e-4, "{nudged}");
        assert!(nudged > width && nudged < up);

        assert_eq!(step(width, 0.0, dt), width);
        assert_eq!(step(width, 0.1, dt), width);
        assert_eq!(step(width, GRIP_STICK_DEADZONE, dt), width);
        assert_eq!(step(width, -GRIP_STICK_DEADZONE, dt), width);
        assert_eq!(step(width, f32::NAN, dt), width);

        let just = GRIP_STICK_DEADZONE + 0.01;
        assert!(step(width, just, dt) > width);
        assert!(step(width, -just, dt) < width);

        assert_eq!(step(MAX, 1.0, 1.0), MAX);
        assert_eq!(step(MIN, -1.0, 1.0), MIN);
        assert_eq!(step(MAX - 1.0, 1.0, 1.0), MAX);
        assert_eq!(step(MIN + 1.0, -1.0, 1.0), MIN);
    }
}
