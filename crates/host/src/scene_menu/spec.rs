//! Constants, layout metrics, bar items, sheet rows, and tool motion definitions
//! for the SteamVR in-headset scene menu.

/// Angular width when no scene keys are saved. Also the prime pose.
pub const DEFAULT_WIDTH_DEG: f32 = 90.0;
/// Panel distance when no scene keys are saved. Also the prime pose.
pub const DEFAULT_DISTANCE_M: f32 = 4.0;
/// Lateral offset when no scene keys are saved. Reset Layout restores this.
pub const DEFAULT_X_M: f32 = 0.0;
/// Saved layout generation. Values below this still have the old width and distance.
pub const SCENE_LAYOUT: i32 = 2;
/// Height offset when no scene keys are saved.
pub const DEFAULT_HEIGHT_M: f32 = 0.0;
/// Tilt when no scene keys are saved.
pub const DEFAULT_TILT_DEG: f32 = 0.0;
/// Curve when no scene keys are saved. `0` is flat, `1` is the tightest cylinder.
pub const DEFAULT_CURVE: f32 = 0.45;
/// Render scale when no scene keys are saved. Quality Max.
pub const DEFAULT_SCALE: f32 = 2.0;
/// Sharpen when no scene keys are saved.
pub const DEFAULT_SHARPEN: f32 = 0.45;

pub const WIDTH_MIN: f32 = 30.0;
pub const WIDTH_MAX: f32 = 150.0;
pub const CURVE_MIN: f32 = 0.0;
pub const CURVE_MAX: f32 = 1.0;
pub const DISTANCE_MIN: f32 = 0.5;
pub const DISTANCE_MAX: f32 = 10.0;
/// Lateral offset of the panel centre. Wide enough for a room, not a menu row.
pub const X_MIN: f32 = -8.0;
pub const X_MAX: f32 = 8.0;
/// Centre height relative to a standing eye. Reaches the floor and overhead.
pub const HEIGHT_MIN: f32 = -3.0;
pub const HEIGHT_MAX: f32 = 3.0;
pub use framedesktop_protocol::screen::{TILT_MAX, TILT_MIN};
/// Yaw around world up. The panel stays upright.
pub const YAW_MIN: f32 = -180.0;
pub const YAW_MAX: f32 = 180.0;
pub const SHARPEN_MIN: f32 = 0.0;
pub const SHARPEN_MAX: f32 = 1.0;
/// Display gamma. `1` leaves the desktop unchanged. Higher brightens it.
pub const DEFAULT_GAMMA: f32 = 1.0;
pub const GAMMA_MIN: f32 = 0.6;
pub const GAMMA_MAX: f32 = 1.8;
/// Room behind the screens. `0` is the black room.
pub const THEME_COUNT: u8 = crate::scene_widgets::sheet_ui::THEME_COUNT;

pub(super) const WIDTH_STEP: f32 = 5.0;
pub(super) const CURVE_STEP: f32 = 0.05;
pub(super) const DISTANCE_STEP: f32 = 0.1;
pub(super) const HEIGHT_STEP: f32 = 0.05;
pub(super) const TILT_STEP: f32 = 5.0;
pub(super) const SHARPEN_STEP: f32 = 0.05;
pub(super) const GAMMA_STEP: f32 = 0.05;

/// Stick deflection inside this radius is ignored.
pub const DEADZONE: f32 = 0.5;
/// Minimum gap between repeated stick steps while the stick is held.
pub const REPEAT_MS: u64 = 150;
/// Full travel of the slide-down sheet.
pub(super) const SLIDE_S: f32 = 0.22;

/// Quality steps: Standard, High, Max.
pub const SCALES: [f32; 3] = [1.0, 1.5, 2.0];

pub(crate) struct Section {
    pub title: &'static str,
    pub rows: &'static [Row],
}

pub(crate) const SECTIONS: [Section; 3] = [
    Section { title: "Screen", rows: &[Row::Size, Row::Curve, Row::Distance, Row::Height, Row::Tilt] },
    Section { title: "Picture", rows: &[Row::Quality, Row::Sharpen, Row::Gamma, Row::GameLook] },
    Section { title: "General", rows: &[Row::LightMode, Row::StartWithWindows, Row::ShowFrameRate] },
];

pub(crate) const SECTION_COUNTS: [usize; 3] = [
    SECTIONS[0].rows.len(),
    SECTIONS[1].rows.len(),
    SECTIONS[2].rows.len(),
];

pub const MENU_DP_W: f32 = crate::scene_widgets::sheet_ui::SHEET_DP_W;
pub const MENU_DP_H: f32 = crate::scene_widgets::sheet_ui::sheet_height_dp(&SECTION_COUNTS);
pub const MENU_TEX_W: u32 = (MENU_DP_W * crate::scene_widgets::m3::PX_PER_DP) as u32;
pub const MENU_TEX_H: u32 = (MENU_DP_H * crate::scene_widgets::m3::PX_PER_DP) as u32;

/// Slider track pixel endpoints matching the shared `sheet_ui::TRACK_SPAN`.
#[cfg(test)]
pub const SLIDER_TRACK_L: f32 = crate::scene_widgets::sheet_ui::TRACK_SPAN.0 * MENU_TEX_W as f32;
#[cfg(test)]
pub const SLIDER_TRACK_R: f32 = crate::scene_widgets::sheet_ui::TRACK_SPAN.1 * MENU_TEX_W as f32;

/// Sheet width when the panel width or height is not a positive finite size.
pub const MENU_WIDTH_M: f32 = 2.2;

pub(super) const ROW_COUNT: usize = 14;

/// Menu bar under the quad. Standalone's SteamVR item reads Exit SteamVR here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarItem {
    Recenter,
    Settings,
    Keyboard,
    Standalone,
    Quality,
    Stats,
}

impl BarItem {
    pub const ALL: [BarItem; 6] = [
        BarItem::Recenter,
        BarItem::Settings,
        BarItem::Keyboard,
        BarItem::Standalone,
        BarItem::Quality,
        BarItem::Stats,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|item| *item == self).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            BarItem::Recenter => "Recenter",
            BarItem::Settings => "Settings",
            BarItem::Keyboard => "Keyboard",
            BarItem::Standalone => "Exit SteamVR",
            BarItem::Quality => "Quality",
            BarItem::Stats => "Stats",
        }
    }

    /// `frac` is 0 at the left edge and just under 1 at the right edge.
    pub fn from_frac(frac: f32) -> Option<Self> {
        if !frac.is_finite() || !(0.0..1.0).contains(&frac) {
            return None;
        }
        let index = (frac * Self::ALL.len() as f32) as usize;
        Self::ALL.get(index).copied()
    }
}

/// Bar labels in display order.
pub fn bar_label_list() -> [&'static str; 6] {
    BarItem::ALL.map(|item| item.label())
}

/// Bar texture size in pixels. Wide enough for [`BarItem::Standalone`]'s label.
pub fn bar_tex_size() -> (u32, u32) {
    crate::scene_widgets::bar_px(&bar_label_list())
}

/// Bar size in dp, matching [`bar_tex_size`] so the quad keeps the texture aspect.
pub fn bar_dp_size() -> (f32, f32) {
    crate::scene_widgets::bar_dp_for(&bar_label_list())
}

/// Fallback sheet height in metres. Bitmap aspect is height / width.
pub fn menu_height_m() -> f32 {
    MENU_WIDTH_M * (MENU_TEX_H as f32 / MENU_TEX_W as f32)
}

/// Rows on the SteamVR settings sheet (same order as Standalone's shared sheet).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Size,
    Curve,
    Distance,
    Height,
    Tilt,
    Quality,
    Sharpen,
    Gamma,
    GameLook,
    LightMode,
    StartWithWindows,
    ShowFrameRate,
    ResetLayout,
    Back,
}

impl Row {
    pub const ALL: [Row; ROW_COUNT] = [
        Row::Size,
        Row::Curve,
        Row::Distance,
        Row::Height,
        Row::Tilt,
        Row::Quality,
        Row::Sharpen,
        Row::Gamma,
        Row::GameLook,
        Row::LightMode,
        Row::StartWithWindows,
        Row::ShowFrameRate,
        Row::ResetLayout,
        Row::Back,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|row| *row == self).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            Row::Size => "Size",
            Row::Curve => "Curve",
            Row::Distance => "Distance",
            Row::Height => "Height",
            Row::Tilt => "Tilt",
            Row::Quality => "Quality",
            Row::Sharpen => "Sharpen",
            Row::Gamma => "Gamma",
            Row::GameLook => "Game look",
            Row::LightMode => "Light mode",
            Row::StartWithWindows => "Start with Windows",
            Row::ShowFrameRate => "Show frame rate",
            Row::ResetLayout => "Reset layout",
            Row::Back => "Back",
        }
    }
}

/// Band of `row` in dp from the top of the settings sheet.
pub fn row_band(row: Row) -> crate::scene_widgets::sheet_ui::Band {
    use crate::scene_widgets::sheet_ui;
    match row {
        Row::Back => sheet_ui::back_band(),
        Row::ResetLayout => sheet_ui::reset_band(MENU_DP_H),
        _ => {
            for (sec_i, section) in SECTIONS.iter().enumerate() {
                if let Some(row_i) = section.rows.iter().position(|r| *r == row) {
                    return sheet_ui::section_row_band(&SECTION_COUNTS, sec_i, row_i);
                }
            }
            sheet_ui::Band { top: 0.0, height: 0.0 }
        }
    }
}

/// SteamVR laser Y pixel (0 at bottom, `MENU_TEX_H` at top) for the centre of `row`.
#[cfg(test)]
pub fn row_center_laser_y(row: Row) -> f32 {
    MENU_TEX_H as f32 - row_band(row).center() * crate::scene_widgets::m3::PX_PER_DP
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolMotion {
    /// Metres along the view.
    Distance,
    /// Metres up.
    Height,
    /// Degrees of orbit around the standing position, positive to the right.
    Pan,
}

/// Tool travel for `travel_m` of hand travel: `base` per metre for small
/// motions, rising by `boost` per metre moved. Same curve as the headset.
pub fn tool_gain(travel_m: f32, (base, boost): (f32, f32)) -> f32 {
    if travel_m.is_finite() { travel_m * (base + boost * travel_m.abs()) } else { 0.0 }
}

pub const DISTANCE_TOOL_GAIN: (f32, f32) = (2.0, 20.0);
pub const HEIGHT_TOOL_GAIN: (f32, f32) = (1.5, 12.0);
pub const PAN_TOOL_GAIN_DEG: (f32, f32) = (60.0, 600.0);
