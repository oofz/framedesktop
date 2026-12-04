//! Screen placement settings: angular size, distance, height and tilt.
//!
//! Pure math only — no graphics or tracking dependencies — so this module
//! compiles and tests standalone.

/// Minimum panel distance in metres.
pub const MIN_DISTANCE: f32 = 0.5;
/// Maximum panel distance in metres.
pub const MAX_DISTANCE: f32 = 10.0;
/// Minimum horizontal angular size in degrees.
pub const MIN_ANGULAR_WIDTH_DEG: f32 = 30.0;
/// Maximum horizontal angular size in degrees. Matches the Size slider's
/// top end, so a recenter never shrinks a panel the slider allowed.
pub const MAX_ANGULAR_WIDTH_DEG: f32 = 150.0;
/// Minimum height offset from eye height, in metres.
pub const MIN_HEIGHT_OFFSET: f32 = -3.0;
/// Maximum height offset from eye height, in metres.
pub const MAX_HEIGHT_OFFSET: f32 = 3.0;
/// Minimum tilt in degrees.
pub use framedesktop_protocol::screen::TILT_MIN as MIN_TILT_DEG;
/// Maximum tilt in degrees.
pub use framedesktop_protocol::screen::TILT_MAX as MAX_TILT_DEG;
/// Default panel distance in metres.
pub const DEFAULT_DISTANCE: f32 = 2.1;
/// Default eye height in metres.
pub const DEFAULT_EYE_HEIGHT: f32 = 1.45;
/// Target horizontal angular size for ultrawide (roughly 21:9) panels.
/// At the default distance this is about 3.5 m wide.
pub const ULTRAWIDE_ANGULAR_WIDTH_DEG: f32 = 80.0;
/// Target horizontal angular size for standard (roughly 16:9) panels.
pub const STANDARD_ANGULAR_WIDTH_DEG: f32 = 60.0;

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn sanitize_aspect(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0.1 { aspect } else { 16.0 / 9.0 }
}

/// Physical panel width (metres) subtending `angular_deg` at `distance`.
pub fn width_for_angular(distance: f32, angular_deg: f32) -> f32 {
    2.0 * distance * (angular_deg.to_radians() * 0.5).tan()
}

/// Horizontal angular size (degrees) of a `width`-metre panel at `distance`.
pub fn angular_for_width(width: f32, distance: f32) -> f32 {
    2.0 * ((width * 0.5) / distance.max(1e-6)).atan().to_degrees()
}

/// Placement settings for the virtual screen.
///
/// `width` is the stored size; its angular size is derived from `distance`
/// via [`ScreenSettings::angular_width`]. Use [`ScreenSettings::clamped`]
/// after mutating fields to re-apply every range (width is re-derived from
/// the clamped angular size, so the two never disagree after clamping).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenSettings {
    /// Physical panel width in metres.
    pub width: f32,
    /// Distance from the viewer in metres (`0.6..=8.0`).
    pub distance: f32,
    /// Eye height in metres; the panel centre sits at
    /// `eye_height + height_offset`.
    pub eye_height: f32,
    /// Vertical offset from eye height in metres (`-1.6..=2.4`).
    pub height_offset: f32,
    /// Tilt in degrees (`-45..=45`). Positive tilt rotates the panel about
    /// its local X axis, moving its top edge away from the viewer.
    pub tilt_deg: f32,
    /// Curvature, `0.0` (flat) to `1.0` (strongest curve).
    pub curve: f32,
    /// Panel aspect ratio, width / height (e.g. `21.0 / 9.0`).
    pub aspect: f32,
}

impl ScreenSettings {
    /// Default placement for a panel of the given aspect ratio.
    ///
    /// Ultrawide panels (aspect `>= 2.0`, e.g. 21:9) target about 80 degrees
    /// of horizontal field of view (about 3.5 m wide); narrower panels
    /// target about 60 degrees. Distance is about 2.1 m and the centre is
    /// at 1.45 m eye height, far larger than a legacy 1.6 m-wide panel
    /// placed 2 m away (about 44 degrees wide).
    pub fn default_for(aspect: f32) -> Self {
        let aspect = sanitize_aspect(aspect);
        let angular = if aspect >= 2.0 {
            ULTRAWIDE_ANGULAR_WIDTH_DEG
        } else {
            STANDARD_ANGULAR_WIDTH_DEG
        };
        Self {
            width: width_for_angular(DEFAULT_DISTANCE, angular),
            distance: DEFAULT_DISTANCE,
            eye_height: DEFAULT_EYE_HEIGHT,
            height_offset: 0.0,
            tilt_deg: 0.0,
            curve: 0.0,
            aspect,
        }
        .clamped()
    }

    /// Return a copy with every field forced into its allowed range.
    ///
    /// Width is clamped indirectly: the angular size implied by
    /// `width`/`distance` is clamped to `30..=150` degrees and the width is
    /// recomputed from the clamped distance, keeping size and distance
    /// consistent.
    pub fn clamped(mut self) -> Self {
        self.aspect = sanitize_aspect(self.aspect);
        self.distance = finite_or(self.distance, DEFAULT_DISTANCE)
            .clamp(MIN_DISTANCE, MAX_DISTANCE);
        self.eye_height = finite_or(self.eye_height, DEFAULT_EYE_HEIGHT);
        self.height_offset = finite_or(self.height_offset, 0.0)
            .clamp(MIN_HEIGHT_OFFSET, MAX_HEIGHT_OFFSET);
        self.tilt_deg = finite_or(self.tilt_deg, 0.0).clamp(MIN_TILT_DEG, MAX_TILT_DEG);
        self.curve = finite_or(self.curve, 0.0).clamp(0.0, 1.0);
        let angular = angular_for_width(finite_or(self.width, 0.0), self.distance)
            .clamp(MIN_ANGULAR_WIDTH_DEG, MAX_ANGULAR_WIDTH_DEG);
        self.width = width_for_angular(self.distance, angular);
        self
    }

    /// Set the size by angular width (degrees) at the current distance,
    /// applying all clamps.
    #[cfg(test)]
    pub fn with_angular_width_deg(mut self, angular_deg: f32) -> Self {
        let angular = finite_or(angular_deg, STANDARD_ANGULAR_WIDTH_DEG)
            .clamp(MIN_ANGULAR_WIDTH_DEG, MAX_ANGULAR_WIDTH_DEG);
        self.width = width_for_angular(
            finite_or(self.distance, DEFAULT_DISTANCE).clamp(MIN_DISTANCE, MAX_DISTANCE),
            angular,
        );
        self.clamped()
    }

    /// Horizontal angular size in degrees at the current distance.
    #[cfg(test)]
    pub fn angular_width(&self) -> f32 {
        angular_for_width(self.width, self.distance)
    }

    /// Y coordinate of the panel centre in metres.
    pub fn center_y(&self) -> f32 {
        self.eye_height + self.height_offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 1e-4;

    fn assert_approx(actual: f32, expected: f32, eps: f32) {
        assert!(
            (actual - expected).abs() <= eps,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn ultrawide_default_is_much_larger_than_legacy() {
        // Legacy placement: 1.6 m wide at 2 m (~43.6 degrees).
        let legacy_angular = angular_for_width(1.6, 2.0);
        assert!(legacy_angular < 45.0);

        let s = ScreenSettings::default_for(21.0 / 9.0);
        assert_approx(s.distance, 2.1, EPS);
        assert!(
            s.angular_width() >= 78.0,
            "angular width {} should be >= 78 deg",
            s.angular_width()
        );
        assert_approx(s.angular_width(), 80.0, 0.01);
        assert!(s.angular_width() > legacy_angular);
        // About 3.5 m wide: inside the 3.2..=3.6 m target band and more
        // than twice the legacy 1.6 m panel.
        assert!((3.2..=3.6).contains(&s.width), "width {}", s.width);
        assert!(s.width > 2.0 * 1.6, "width {} should exceed 2x legacy", s.width);
    }

    #[test]
    fn size_slider_top_end_is_reachable_and_distance_keeps_size() {
        // The Size slider tops out at 150 degrees; clamping and recenter
        // geometry must not shrink that back down.
        let s = ScreenSettings::default_for(21.0 / 9.0).with_angular_width_deg(150.0);
        assert_approx(s.angular_width(), 150.0, 0.01);
        assert!(s.width > 3.0 * ScreenSettings::default_for(21.0 / 9.0).width);
        // Moving further at a fixed angular size never shrinks the panel.
        let default = ScreenSettings::default_for(21.0 / 9.0);
        let mut far = default;
        far.distance = MAX_DISTANCE;
        let far = far.with_angular_width_deg(ULTRAWIDE_ANGULAR_WIDTH_DEG);
        assert!(far.width > default.width, "far width {}", far.width);
    }

    #[test]
    fn ultrawide_aspect_2_39_hits_the_target() {
        let s = ScreenSettings::default_for(2.39);
        assert!(s.angular_width() >= 78.0);
        assert_approx(s.angular_width(), ULTRAWIDE_ANGULAR_WIDTH_DEG, 0.01);
        assert_approx(s.eye_height, 1.45, EPS);
        assert_approx(s.center_y(), 1.45, EPS);
    }

    #[test]
    fn standard_default_targets_60_degrees() {
        let s = ScreenSettings::default_for(16.0 / 9.0);
        assert_approx(s.angular_width(), 60.0, 0.01);
        assert_approx(s.distance, DEFAULT_DISTANCE, EPS);
        // width = 2 * 2.1 * tan(30 deg)
        assert_approx(s.width, width_for_angular(2.1, 60.0), EPS);
    }

    #[test]
    fn width_is_computed_from_distance_and_angle() {
        assert_approx(width_for_angular(1.6, 80.0), 2.0 * 1.6 * (40.0f32.to_radians()).tan(), EPS);
        assert_approx(angular_for_width(width_for_angular(2.0, 50.0), 2.0), 50.0, 0.01);
        let s = ScreenSettings::default_for(16.0 / 9.0);
        assert_approx(s.width, 2.0 * s.distance * (s.angular_width().to_radians() * 0.5).tan(), 1e-3);
    }

    #[test]
    fn clamps_hold_for_extreme_values() {
        let s = ScreenSettings {
            width: 100.0,
            distance: 99.0,
            eye_height: 1.45,
            height_offset: 5.0,
            tilt_deg: 180.0,
            curve: 7.0,
            aspect: 16.0 / 9.0,
        }
        .clamped();
        assert_approx(s.distance, MAX_DISTANCE, EPS);
        assert_approx(s.height_offset, MAX_HEIGHT_OFFSET, EPS);
        assert_approx(s.tilt_deg, MAX_TILT_DEG, EPS);
        assert_approx(s.curve, 1.0, EPS);
        assert_approx(s.angular_width(), MAX_ANGULAR_WIDTH_DEG, 0.01);

        let s = ScreenSettings {
            width: 0.01,
            distance: 0.0,
            eye_height: 1.45,
            height_offset: -5.0,
            tilt_deg: -180.0,
            curve: -2.0,
            aspect: 16.0 / 9.0,
        }
        .clamped();
        assert_approx(s.distance, MIN_DISTANCE, EPS);
        assert_approx(s.height_offset, MIN_HEIGHT_OFFSET, EPS);
        assert_approx(s.tilt_deg, MIN_TILT_DEG, EPS);
        assert_approx(s.curve, 0.0, EPS);
        assert_approx(s.angular_width(), MIN_ANGULAR_WIDTH_DEG, 0.01);
    }

    #[test]
    fn clamped_default_is_unchanged() {
        for aspect in [16.0 / 9.0, 21.0 / 9.0, 2.39, 4.0 / 3.0] {
            let s = ScreenSettings::default_for(aspect);
            let c = s.clamped();
            assert_approx(c.width, s.width, 1e-5);
            assert_approx(c.distance, s.distance, EPS);
            assert_approx(c.angular_width(), s.angular_width(), 0.01);
        }
    }

    #[test]
    fn invalid_aspect_falls_back_to_16_9() {
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let s = ScreenSettings::default_for(bad);
            assert_approx(s.aspect, 16.0 / 9.0, EPS);
            assert!(s.width.is_finite() && s.width > 0.0);
        }
    }

    #[test]
    fn height_offset_moves_centre_y() {
        let mut s = ScreenSettings::default_for(16.0 / 9.0);
        s.height_offset = 0.3;
        assert_approx(s.center_y(), 1.75, EPS);
        s.height_offset = -0.5;
        assert_approx(s.center_y(), 0.95, EPS);
    }
}
