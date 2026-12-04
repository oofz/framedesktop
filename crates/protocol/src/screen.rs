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
/// Latched clearance (metres) kept between the settings menu and the nearest
/// point of the desktop screen behind it so curved edges or pull-in motion
/// never cut through the sheet.
pub const SETTINGS_CLEARANCE_M: f32 = 0.08;
/// Minimum distance (metres) kept between a latched settings sheet and the
/// viewer so extreme curve/distance combinations never push the menu behind
/// the user's eyes.
pub const SETTINGS_MIN_VIEWER_M: f32 = 0.30;
/// Extra horizontal pad (metres per side) when computing curved-surface bulge
/// behind a flat overlay so stereo eye separation and small head shifts never
/// clip the menu's outer edges.
const CURVE_EDGE_PAD_M: f32 = 0.06;

/// Cylinder radius in metres for `curve` in `0..=1`, or `None` when flat.
pub fn curve_radius_m(curve: f32) -> Option<f32> {
    if !curve.is_finite() || curve <= 0.0 {
        return None;
    }
    let c = curve.clamp(0.0, 1.0);
    Some(FLAT_RADIUS + (STRONG_RADIUS - FLAT_RADIUS) * c)
}

/// Exact forward `+Z` bulge (metres, toward the viewer) of the curved desktop
/// surface within `|x| <= overlay_w * 0.5 + CURVE_EDGE_PAD_M`.
///
/// Uses the true chord-circle height `R - sqrt(R^2 - x^2)` rather than the arc
/// approximation `R * (1 - cos(x / R))`, and also accounts for tightly wrapped
/// panels (`panel_w / (2 R) > pi / 2`) whose outer edges bend back inward in
/// front of the overlay.
pub fn curved_surface_front_z(panel_w: f32, overlay_w: f32, curve: f32) -> f32 {
    let Some(r) = curve_radius_m(curve) else {
        return 0.0;
    };
    if !panel_w.is_finite() || panel_w.abs() <= 1e-6 {
        return 0.0;
    }
    let ow = if overlay_w.is_finite() { overlay_w.abs() } else { 0.0 };
    let half_x = ow * 0.5 + CURVE_EDGE_PAD_M;
    let half_arc = (panel_w.abs() * 0.5) / r;
    if half_arc <= std::f32::consts::FRAC_PI_2 {
        let x_panel_max = r * half_arc.sin();
        let x_hit = half_x.min(x_panel_max).min(r);
        r - (r * r - x_hit * x_hit).max(0.0).sqrt()
    } else {
        let clamped_arc = half_arc.min(std::f32::consts::PI);
        let x_end = r * clamped_arc.sin();
        if half_arc >= std::f32::consts::PI || half_x >= r || x_end <= half_x {
            r * (1.0 - clamped_arc.cos())
        } else {
            r - (r * r - half_x * half_x).max(0.0).sqrt()
        }
    }
}

/// Latched `+Z` offset (metres in front of the panel centre plane) for a flat
/// settings sheet of width `overlay_w` in front of a panel of width `panel_w`,
/// curvature `curve`, at viewing distance `distance_m`.
pub fn settings_front_z(panel_w: f32, overlay_w: f32, curve: f32, distance_m: f32) -> f32 {
    let want = curved_surface_front_z(panel_w, overlay_w, curve) + SETTINGS_CLEARANCE_M;
    if distance_m.is_finite() && distance_m > 0.0 {
        let max_front = (distance_m - SETTINGS_MIN_VIEWER_M).max(SETTINGS_CLEARANCE_M);
        want.min(max_front)
    } else {
        want
    }
}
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

    #[test]
    fn curved_surface_front_z_clears_exact_chord_and_extreme_wrap() {
        // Flat panel has zero surface bulge and keeps exact latch clearance.
        assert_eq!(curved_surface_front_z(3.0, 1.2, 0.0), 0.0);
        assert!((settings_front_z(3.0, 1.2, 0.0, 2.0) - SETTINGS_CLEARANCE_M).abs() < 1e-6);

        // Wide overlay on a tight curve: true cylinder Z at x = 0.80 m with R = 1.2 m is
        // 1.2 - sqrt(1.44 - 0.64) = 0.3056 m (larger than the arc approx 0.257 m).
        let r = STRONG_RADIUS;
        let overlay_w = 1.6;
        let exact_edge_z = r - (r * r - (overlay_w * 0.5f32).powi(2)).sqrt();
        let bulge = curved_surface_front_z(2.4, overlay_w, 1.0);
        assert!(
            bulge > exact_edge_z,
            "bulge {bulge} must exceed true chord edge z {exact_edge_z}"
        );
        let front = settings_front_z(2.4, overlay_w, 1.0, 2.0);
        assert!(
            front >= exact_edge_z + SETTINGS_CLEARANCE_M,
            "settings front {front} must stay at least {SETTINGS_CLEARANCE_M} m clear of edge {exact_edge_z}"
        );

        // Extreme wrap where panel_w / (2 R) >= pi (8 m wide at R = 1.2 m): surface
        // reaches 2 R = 2.4 m toward the viewer and front stays in front of it.
        let extreme = curved_surface_front_z(8.0, 2.2, 1.0);
        assert!((extreme - 2.0 * STRONG_RADIUS).abs() < 1e-4, "extreme={extreme}");
        assert!(settings_front_z(8.0, 2.2, 1.0, 4.0) > 2.0 * STRONG_RADIUS);

        // Very close panel clamps safely in front of viewer without losing minimum clearance.
        let close = settings_front_z(8.0, 2.2, 1.0, 0.6);
        assert!((close - (0.6 - SETTINGS_MIN_VIEWER_M)).abs() < 1e-5, "close={close}");
        let ultra_close = settings_front_z(1.0, 0.4, 0.0, 0.32);
        assert!((ultra_close - SETTINGS_CLEARANCE_M).abs() < 1e-6, "ultra_close={ultra_close}");

        // Non-finite inputs never produce NaN.
        assert_eq!(curved_surface_front_z(f32::NAN, 1.0, 0.5), 0.0);
        assert_eq!(curved_surface_front_z(2.0, 1.0, f32::NAN), 0.0);
        assert!((settings_front_z(f32::NAN, f32::NAN, f32::NAN, f32::NAN) - SETTINGS_CLEARANCE_M).abs() < 1e-6);
    }
}
