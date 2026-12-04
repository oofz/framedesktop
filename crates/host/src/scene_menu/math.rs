//! Pure numeric, animation, scale-snapping, and formatting helpers for `scene_menu`.

use super::spec::{DEFAULT_SCALE, MENU_TEX_W, SCALES, SLIDE_S, YAW_MAX, YAW_MIN};

/// Ease `open_t` toward 0 or 1. A full slide takes about 0.22 s.
pub fn slide_open(open_t: f32, dt_s: f32, want_open: bool) -> f32 {
    let current = if open_t.is_finite() { open_t.clamp(0.0, 1.0) } else { 0.0 };
    if !dt_s.is_finite() || dt_s <= 0.0 {
        return current;
    }
    let target = if want_open { 1.0 } else { 0.0 };
    if (current - target).abs() <= 1e-6 {
        return target;
    }
    let step = dt_s / SLIDE_S;
    let next_u = if want_open {
        (inverse_smoothstep(current) + step).min(1.0)
    } else {
        (inverse_smoothstep(current) - step).max(0.0)
    };
    let next = smoothstep(next_u);
    if want_open { next.clamp(current, 1.0) } else { next.clamp(0.0, current) }
}

fn smoothstep(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn inverse_smoothstep(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    let x = (1.0 - 2.0 * p).clamp(-1.0, 1.0);
    (0.5 - (x.asin() / 3.0).sin()).clamp(0.0, 1.0)
}

pub(super) fn nudge_range(value: f32, min: f32, max: f32, step: f32, dir: f32) -> f32 {
    let span = ((max - min) / step).round().max(0.0);
    let n = (((value - min) / step).round() + dir).clamp(0.0, span);
    if n <= 0.0 {
        min
    } else if n >= span {
        max
    } else {
        min + n * step
    }
}

pub(super) fn wrap_yaw(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let mut wrapped = value % 360.0;
    if wrapped > YAW_MAX {
        wrapped -= 360.0;
    }
    if wrapped < YAW_MIN {
        wrapped += 360.0;
    }
    wrapped
}

pub(super) fn finite_clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

pub(super) fn write_moved(slot: &mut f32, next: f32) -> bool {
    if !next.is_finite() || (*slot - next).abs() <= 1e-4 {
        return false;
    }
    *slot = next;
    true
}

pub(super) fn parse_f32(text: Option<&str>) -> Option<f32> {
    let value = text?.parse::<f32>().ok()?;
    value.is_finite().then_some(value)
}

pub(super) fn snap_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_SCALE;
    }
    let mut best = DEFAULT_SCALE;
    let mut best_d = f32::MAX;
    for candidate in SCALES {
        let distance = (scale - candidate).abs();
        if distance < best_d {
            best_d = distance;
            best = candidate;
        }
    }
    best
}

pub(super) fn scale_index(scale: f32) -> usize {
    let snapped = snap_scale(scale);
    SCALES.iter().position(|item| *item == snapped).unwrap_or(2)
}

pub(super) fn quality_label(scale: f32) -> &'static str {
    match scale_index(scale) {
        0 => "Standard",
        1 => "High",
        _ => "Max",
    }
}

/// Compact decimal that round-trips through `f32` parse for the scene keys.
pub fn format_compact(value: f32) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    let mut text = format!("{value:.3}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" {
        "0".into()
    } else {
        text
    }
}

pub(super) fn track_t(x_px: f32) -> f32 {
    crate::scene_widgets::sheet_ui::track_position_clamped(x_px / MENU_TEX_W as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_yaw_and_format_compact_handle_edges_and_non_finite() {
        assert_eq!(wrap_yaw(f32::NAN), 0.0);
        assert_eq!(wrap_yaw(270.0), -90.0);
        assert_eq!(wrap_yaw(-270.0), 90.0);
        assert_eq!(format_compact(-0.0001), "0");
        assert_eq!(format_compact(2.0), "2");
        assert_eq!(format_compact(0.450), "0.45");
        assert_eq!(format_compact(f32::INFINITY), "0");
    }

    #[test]
    fn snap_scale_and_nudge_range_choose_nearest_steps() {
        assert_eq!(snap_scale(f32::NAN), DEFAULT_SCALE);
        assert_eq!(snap_scale(1.2), 1.0);
        assert_eq!(snap_scale(1.4), 1.5);
        assert_eq!(snap_scale(1.9), 2.0);
        assert_eq!(quality_label(1.0), "Standard");
        assert_eq!(quality_label(1.5), "High");
        assert_eq!(quality_label(2.0), "Max");
        assert_eq!(nudge_range(0.0, 0.0, 1.0, 0.25, -1.0), 0.0);
        assert_eq!(nudge_range(0.25, 0.0, 1.0, 0.25, 1.0), 0.5);
        assert_eq!(nudge_range(1.0, 0.0, 1.0, 0.25, 1.0), 1.0);
    }
}
