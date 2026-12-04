//! Slider ranges, segment mapping, and `ScreenAdjust` value state.

use super::items::SettingsRow;

/// Valid range of the Size slider, degrees.
pub const WIDTH_DEG_MIN: f32 = 30.0;
/// Valid range of the Size slider, degrees.
pub const WIDTH_DEG_MAX: f32 = 150.0;
/// Valid range of the Distance slider, metres.
pub const DISTANCE_MIN: f32 = crate::screen::MIN_DISTANCE;
/// Valid range of the Distance slider, metres.
pub const DISTANCE_MAX: f32 = crate::screen::MAX_DISTANCE;
/// Valid range of the Height slider, metres. Matches the scene sheet.
pub const HEIGHT_MIN: f32 = crate::screen::MIN_HEIGHT_OFFSET;
/// Valid range of the Height slider, metres. Matches the scene sheet.
pub const HEIGHT_MAX: f32 = crate::screen::MAX_HEIGHT_OFFSET;
/// Valid range of the Tilt slider, degrees.
pub use framedesktop_protocol::screen::TILT_MIN;
/// Valid range of the Tilt slider, degrees.
pub use framedesktop_protocol::screen::TILT_MAX;
/// Valid range of the Curve slider.
pub const CURVE_MIN: f32 = 0.0;
/// Valid range of the Curve slider.
pub const CURVE_MAX: f32 = 1.0;
/// Encode preset index.
pub const QUALITY_MIN: f32 = 0.0;
/// Encode preset index. `3` is Battery.
pub const QUALITY_MAX: f32 = 3.0;
/// Sharpen amount.
pub const SHARPEN_MIN: f32 = 0.0;
/// Sharpen amount.
pub const SHARPEN_MAX: f32 = 1.0;
/// Display gamma. `1` leaves the picture unchanged.
pub const GAMMA_MIN: f32 = 0.6;
/// Display gamma.
pub const GAMMA_MAX: f32 = 1.8;
/// Game look segment control, as fractions of the sheet width. The hit
/// test and the panel raster both use this span.
pub const SEGMENT_SPAN: (f32, f32) = crate::ux::sheet_layout::SEGMENT_SPAN;

/// How far one unit of `adjust(delta)` moves each slider. Stick / trigger
/// callers typically pass small deltas (e.g. `-1.0..=1.0` per step, or a
/// per-second rate multiplied by frame time).
fn slider_scale(row: SettingsRow) -> f32 {
    match row {
        SettingsRow::Size => 30.0,
        SettingsRow::Curve => 1.0,
        SettingsRow::Distance => 1.0,
        SettingsRow::Height => 0.5,
        SettingsRow::Tilt => 20.0,
        SettingsRow::Quality => 1.0,
        SettingsRow::Codec => 1.0,
        SettingsRow::Sharpen => 1.0,
        SettingsRow::Gamma => 0.4,
        SettingsRow::GameLook => 1.0,
        SettingsRow::StreamStats
        | SettingsRow::LightMode
        | SettingsRow::StartWithWindows
        | SettingsRow::ShowFrameRate
        | SettingsRow::ResetLayout
        | SettingsRow::Back => 0.0,
    }
}

fn codec_last() -> f32 {
    #[cfg(target_os = "linux")]
    {
        crate::decode::capability_codecs().len().saturating_sub(1) as f32
    }
    #[cfg(not(target_os = "linux"))]
    {
        1.0
    }
}

/// Codecs the Codec slider steps through.
pub fn codec_count() -> usize {
    codec_last() as usize + 1
}

fn slider_range(row: SettingsRow) -> Option<(f32, f32)> {
    match row {
        SettingsRow::Size => Some((WIDTH_DEG_MIN, WIDTH_DEG_MAX)),
        SettingsRow::Curve => Some((CURVE_MIN, CURVE_MAX)),
        SettingsRow::Distance => Some((DISTANCE_MIN, DISTANCE_MAX)),
        SettingsRow::Height => Some((HEIGHT_MIN, HEIGHT_MAX)),
        SettingsRow::Tilt => Some((TILT_MIN, TILT_MAX)),
        SettingsRow::Quality => Some((QUALITY_MIN, QUALITY_MAX)),
        SettingsRow::Codec => Some((0.0, codec_last())),
        SettingsRow::Sharpen => Some((SHARPEN_MIN, SHARPEN_MAX)),
        SettingsRow::Gamma => Some((GAMMA_MIN, GAMMA_MAX)),
        SettingsRow::GameLook => Some((0.0, (crate::gamelook::GameLookMode::ALL.len() - 1) as f32)),
        SettingsRow::StreamStats
        | SettingsRow::LightMode
        | SettingsRow::StartWithWindows
        | SettingsRow::ShowFrameRate
        | SettingsRow::ResetLayout
        | SettingsRow::Back => None,
    }
}

/// Live screen-layout values edited by the settings sliders.
///
/// Field names here are the short UI names; the persistent-settings
/// equivalents are width -> `screen_width_deg`, distance -> `distance_m`,
/// height -> `height_offset_m`, tilt -> `tilt_deg`, curve -> `curve`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenAdjust {
    /// Angular screen width, degrees.
    pub width_deg: f32,
    /// Screen distance, metres.
    pub distance: f32,
    /// Vertical offset of the screen centre, metres.
    pub height: f32,
    /// Screen tilt, degrees.
    pub tilt: f32,
    /// Screen curvature, `0.0`..=`1.0`.
    pub curve: f32,
    /// Encode preset index, `0`..=`3`.
    pub quality: f32,
    /// Index into the decoder codec list.
    pub codec_index: f32,
    /// Sharpen amount, `0.0`..=`1.0`.
    pub sharpen: f32,
    /// Display gamma.
    pub gamma: f32,
    /// Game look segment, [`crate::gamelook::GameLookMode::index`].
    pub game_look: f32,
}

impl Default for ScreenAdjust {
    fn default() -> Self {
        Self {
            width_deg: 80.0,
            distance: 2.1,
            height: 0.0,
            tilt: 0.0,
            curve: 0.0,
            quality: 1.0,
            codec_index: 0.0,
            sharpen: 0.45,
            gamma: 1.0,
            game_look: 0.0,
        }
    }
}

impl ScreenAdjust {
    /// Current value of a slider row, or `None` for button rows.
    pub fn value_for(&self, row: SettingsRow) -> Option<f32> {
        match row {
            SettingsRow::Size => Some(self.width_deg),
            SettingsRow::Curve => Some(self.curve),
            SettingsRow::Distance => Some(self.distance),
            SettingsRow::Height => Some(self.height),
            SettingsRow::Tilt => Some(self.tilt),
            SettingsRow::Quality => Some(self.quality),
            SettingsRow::Codec => Some(self.codec_index),
            SettingsRow::Sharpen => Some(self.sharpen),
            SettingsRow::Gamma => Some(self.gamma),
            SettingsRow::GameLook => Some(self.game_look),
            SettingsRow::StreamStats
            | SettingsRow::LightMode
            | SettingsRow::StartWithWindows
            | SettingsRow::ShowFrameRate
            | SettingsRow::ResetLayout
            | SettingsRow::Back => None,
        }
    }

    /// Sets a slider row to an absolute value (clamped). Returns the
    /// clamped value actually stored, or `None` for button rows.
    pub fn set_value(&mut self, row: SettingsRow, value: f32) -> Option<f32> {
        let (min, max) = slider_range(row)?;
        let mut clamped = clamp(value, min, max, self.value_for(row).unwrap_or(min));
        if matches!(row, SettingsRow::Quality | SettingsRow::Codec | SettingsRow::GameLook) {
            clamped = clamped.round();
        }
        match row {
            SettingsRow::Size => self.width_deg = clamped,
            SettingsRow::Curve => self.curve = clamped,
            SettingsRow::Distance => self.distance = clamped,
            SettingsRow::Height => self.height = clamped,
            SettingsRow::Tilt => self.tilt = clamped,
            SettingsRow::Quality => self.quality = clamped,
            SettingsRow::Codec => self.codec_index = clamped,
            SettingsRow::Sharpen => self.sharpen = clamped,
            SettingsRow::Gamma => self.gamma = clamped,
            SettingsRow::GameLook => self.game_look = clamped,
            SettingsRow::StreamStats
            | SettingsRow::LightMode
            | SettingsRow::StartWithWindows
            | SettingsRow::ShowFrameRate
            | SettingsRow::ResetLayout
            | SettingsRow::Back => return None,
        }
        Some(clamped)
    }

    /// Current value of a slider row normalized to `0.0..=1.0` across its
    /// range (for drawing the slider fill), or `None` for button rows.
    pub fn normalized_for(&self, row: SettingsRow) -> Option<f32> {
        let (min, max) = slider_range(row)?;
        let value = self.value_for(row)?;
        Some(((value - min) / (max - min)).clamp(0.0, 1.0))
    }

    /// Sets a slider row from a normalized `0.0..=1.0` position (clamped),
    /// e.g. from a ray hit on the slider track. Returns the new absolute
    /// value, or `None` for button rows.
    pub fn set_normalized(&mut self, row: SettingsRow, t: f32) -> Option<f32> {
        let (min, max) = slider_range(row)?;
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        if row == SettingsRow::GameLook {
            return self.set_value(row, segment_at(t)?);
        }
        self.set_value(row, min + t * (max - min))
    }

    /// Applies a relative `delta` (scaled per-row, see module docs) to a
    /// slider row. Returns `(actual_change, new_value)`, or `None` for
    /// button rows / non-finite deltas.
    pub fn apply(&mut self, row: SettingsRow, delta: f32) -> Option<(f32, f32)> {
        let old = self.value_for(row)?;
        if !delta.is_finite() {
            return Some((0.0, old));
        }
        let new = self.set_value(row, old + delta * slider_scale(row))?;
        Some((new - old, new))
    }
}

/// Game look segment under a sheet-width fraction. The label side picks
/// nothing; the right margin picks the last segment.
pub fn segment_at(t: f32) -> Option<f32> {
    let count = crate::gamelook::GameLookMode::ALL.len() as f32;
    let (left, right) = SEGMENT_SPAN;
    if !(t >= left) {
        return None;
    }
    Some(((t - left) / (right - left) * count).floor().min(count - 1.0))
}

fn clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_values_and_deltas_preserve_existing_slider_state() {
        let mut s = ScreenAdjust::default();
        assert_eq!(s.set_value(SettingsRow::Gamma, f32::NAN), Some(1.0));
        assert_eq!(s.apply(SettingsRow::Gamma, f32::INFINITY), Some((0.0, 1.0)));
        assert_eq!(s.value_for(SettingsRow::Back), None);
        assert!(codec_count() >= 2);
    }
}
