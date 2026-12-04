//! In-headset layout menu for the SteamVR scene.
//!
//! Pure model plus a CPU bitmap. No GPU and no OpenVR. The scene polls the
//! right controller and feeds a [`Sample`] in each frame.

mod raster;
pub use raster::{bar as bar_bitmap, bar_hint as bar_hint_bitmap, raster};
use raster::card_at;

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
pub const THEME_COUNT: u8 = 5;

const WIDTH_STEP: f32 = 5.0;
const CURVE_STEP: f32 = 0.05;
const DISTANCE_STEP: f32 = 0.1;
const HEIGHT_STEP: f32 = 0.05;
const TILT_STEP: f32 = 5.0;
const SHARPEN_STEP: f32 = 0.05;
const GAMMA_STEP: f32 = 0.05;

/// Stick deflection inside this radius is ignored.
pub const DEADZONE: f32 = 0.5;
/// Minimum gap between repeated stick steps while the stick is held.
pub const REPEAT_MS: u64 = 150;
/// Full travel of the slide-down sheet.
const SLIDE_S: f32 = 0.22;

/// Quality steps: Standard, High, Max.
pub const SCALES: [f32; 3] = [1.0, 1.5, 2.0];

pub(crate) struct Section {
    pub title: &'static str,
    pub rows: &'static [Row],
}

pub(crate) const SECTIONS: [Section; 3] = [
    Section { title: "Screen", rows: &[Row::Size, Row::Curve, Row::Distance, Row::Height, Row::Tilt] },
    Section { title: "Picture", rows: &[Row::Quality, Row::Sharpen, Row::Gamma] },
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
pub const SLIDER_TRACK_L: f32 = crate::scene_widgets::sheet_ui::TRACK_SPAN.0 * MENU_TEX_W as f32;
pub const SLIDER_TRACK_R: f32 = crate::scene_widgets::sheet_ui::TRACK_SPAN.1 * MENU_TEX_W as f32;

/// Sheet width when the panel width or height is not a positive finite size.
pub const MENU_WIDTH_M: f32 = 2.2;

const ROW_COUNT: usize = 13;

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

/// The Exit SteamVR item leaves the scene. It does not start SteamVR.
pub fn bar_requests_stream(item: BarItem) -> bool {
    matches!(item, BarItem::Standalone)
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
pub fn row_center_laser_y(row: Row) -> f32 {
    MENU_TEX_H as f32 - row_band(row).center() * crate::scene_widgets::m3::PX_PER_DP
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolMotion {
    /// Metres along the view.
    Distance,
    Move,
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

/// One sample of the right controller. `menu_down` is the Application Menu
/// button (B). `accept_down` is A. Stick Y positive moves the selection up.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub menu_down: bool,
    pub accept_down: bool,
    pub stick_x: f32,
    pub stick_y: f32,
}

/// What a sample changed, so the scene can save and rebuild GPU resources.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuUpdate {
    pub values_changed: bool,
    pub scale_changed: bool,
    pub light_mode_on: Option<bool>,
    pub startup_on: Option<bool>,
    pub show_fps_on: Option<bool>,
}

impl MenuUpdate {
    pub fn merge(&mut self, other: Self) {
        self.values_changed |= other.values_changed;
        self.scale_changed |= other.scale_changed;
        if other.light_mode_on.is_some() {
            self.light_mode_on = other.light_mode_on;
        }
        if other.startup_on.is_some() {
            self.startup_on = other.startup_on;
        }
        if other.show_fps_on.is_some() {
            self.show_fps_on = other.show_fps_on;
        }
    }
}

pub struct SceneMenu {
    pub open: bool,
    pub width_deg: f32,
    pub distance: f32,
    pub x_m: f32,
    pub height: f32,
    pub tilt_deg: f32,
    pub yaw_deg: f32,
    pub curve: f32,
    pub scale: f32,
    pub sharpen: f32,
    pub gamma: f32,
    pub light_mode: bool,
    pub start_with_windows: bool,
    pub show_fps: bool,
    pub theme: u8,
    /// Themes page is showing in place of the rows.
    pub themes: bool,
    card: u8,
    selected: usize,
    revision: u64,
    prev_menu: bool,
    prev_accept: bool,
    stick_held: bool,
    last_stick_ms: u64,
    /// Row whose track is held by the laser. `None` when the trigger is up.
    sliding: Option<usize>,
    /// Row, or theme card on the themes page, under the laser. The stick
    /// selection stays put while the laser moves.
    hovered: Option<usize>,
    /// Laser hovers the top-right Themes chip on the settings sheet.
    themes_hovered: bool,
    /// Laser hovers the top Back bar on the Themes page.
    back_hovered: bool,
}

impl Default for SceneMenu {
    fn default() -> Self {
        Self {
            open: false,
            width_deg: DEFAULT_WIDTH_DEG,
            distance: DEFAULT_DISTANCE_M,
            x_m: DEFAULT_X_M,
            height: DEFAULT_HEIGHT_M,
            tilt_deg: DEFAULT_TILT_DEG,
            yaw_deg: 0.0,
            curve: DEFAULT_CURVE,
            scale: DEFAULT_SCALE,
            sharpen: DEFAULT_SHARPEN,
            gamma: DEFAULT_GAMMA,
            light_mode: false,
            start_with_windows: false,
            show_fps: true,
            theme: 0,
            themes: false,
            card: 0,
            selected: 0,
            revision: 0,
            prev_menu: false,
            prev_accept: false,
            stick_held: false,
            last_stick_ms: 0,
            sliding: None,
            hovered: None,
            themes_hovered: false,
            back_hovered: false,
        }
    }
}

impl SceneMenu {
    pub fn row(&self) -> Row {
        Row::ALL[self.selected.min(ROW_COUNT - 1)]
    }

    pub fn hovered(&self) -> Option<usize> {
        self.hovered
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[cfg(test)]
    pub fn quality_label(&self) -> &'static str {
        quality_label(self.scale)
    }

    /// Apply saved scene keys. Missing or unreadable keys keep the defaults.
    /// `get` borrows from the caller's store.
    ///
    /// Returns true when `scene_layout` is missing or below [`SCENE_LAYOUT`].
    /// Width and distance are then the prime pose (90 degrees, 4.0 m). Curve,
    /// sharpen, scale, height, tilt, and lateral X stay as loaded. The caller
    /// writes the pairs, including `scene_layout`.
    pub fn load_pairs<'a>(&mut self, get: impl Fn(&str) -> Option<&'a str>) -> bool {
        if let Some(v) = parse_f32(get("scene_width_deg")) {
            self.width_deg = v;
        }
        if let Some(v) = parse_f32(get("scene_distance_m")) {
            self.distance = v;
        }
        if let Some(v) = parse_f32(get("scene_x_m")) {
            self.x_m = v;
        }
        if let Some(v) = parse_f32(get("scene_height_m")) {
            self.height = v;
        }
        if let Some(v) = parse_f32(get("scene_tilt_deg")) {
            self.tilt_deg = v;
        }
        if let Some(v) = parse_f32(get("scene_yaw_deg")) {
            self.yaw_deg = v;
        }
        if let Some(v) = parse_f32(get("scene_curve")) {
            self.curve = v;
        }
        if let Some(v) = parse_f32(get("scene_scale")) {
            self.scale = v;
        }
        if let Some(v) = parse_f32(get("scene_sharpen")) {
            self.sharpen = v;
        }
        if let Some(v) = parse_f32(get("scene_gamma")) {
            self.gamma = v;
        }
        if let Some(v) = parse_f32(get("scene_theme")) {
            self.theme = v.round().clamp(0.0, (THEME_COUNT - 1) as f32) as u8;
        }
        let layout = parse_f32(get("scene_layout")).unwrap_or(0.0);
        let migrate = layout < SCENE_LAYOUT as f32;
        if migrate {
            self.width_deg = DEFAULT_WIDTH_DEG;
            self.distance = DEFAULT_DISTANCE_M;
        }
        self.clamp_all();
        self.scale = snap_scale(self.scale);
        migrate
    }

    pub fn saved_pairs(&self) -> [(&'static str, String); 12] {
        [
            ("scene_width_deg", format_compact(self.width_deg)),
            ("scene_distance_m", format_compact(self.distance)),
            ("scene_x_m", format_compact(self.x_m)),
            ("scene_height_m", format_compact(self.height)),
            ("scene_tilt_deg", format_compact(self.tilt_deg)),
            ("scene_yaw_deg", format_compact(self.yaw_deg)),
            ("scene_curve", format_compact(self.curve)),
            ("scene_scale", format_compact(self.scale)),
            ("scene_sharpen", format_compact(self.sharpen)),
            ("scene_gamma", format_compact(self.gamma)),
            ("scene_theme", self.theme.to_string()),
            ("scene_layout", SCENE_LAYOUT.to_string()),
        ]
    }

    /// Put the screen back in front. Size, curve, quality, and sharpen stay.
    pub fn reset_location(&mut self) -> bool {
        let before = (
            self.x_m.to_bits(),
            self.height.to_bits(),
            self.distance.to_bits(),
            self.tilt_deg.to_bits(),
            self.yaw_deg.to_bits(),
        );
        self.x_m = DEFAULT_X_M;
        self.height = DEFAULT_HEIGHT_M;
        self.distance = DEFAULT_DISTANCE_M;
        self.tilt_deg = DEFAULT_TILT_DEG;
        self.yaw_deg = 0.0;
        self.clamp_all();
        let after = (
            self.x_m.to_bits(),
            self.height.to_bits(),
            self.distance.to_bits(),
            self.tilt_deg.to_bits(),
            self.yaw_deg.to_bits(),
        );
        if before == after {
            return false;
        }
        self.touch();
        true
    }

    /// The scene stores the centre as a forward distance and a sideways
    /// offset, so the orbit stops where the distance would drop below
    /// [`DISTANCE_MIN`]: the panel never passes beside or behind the user.
    fn orbit(&mut self, deg: f32) -> bool {
        let radius = (self.x_m * self.x_m + self.distance * self.distance).sqrt().max(DISTANCE_MIN);
        let limit = (DISTANCE_MIN / radius).clamp(-1.0, 1.0).acos().to_degrees();
        let angle = self.x_m.atan2(self.distance).to_degrees();
        let next = (angle + deg).clamp(-limit, limit);
        let turned = next - angle;
        if turned.abs() <= 1e-4 {
            return false;
        }
        let (sin, cos) = next.to_radians().sin_cos();
        let x_m = (radius * sin).clamp(X_MIN, X_MAX);
        let distance = (radius * cos).clamp(DISTANCE_MIN, DISTANCE_MAX);
        let mut changed = write_moved(&mut self.x_m, x_m);
        changed |= write_moved(&mut self.distance, distance);
        changed |= self.set_yaw(self.yaw_deg - turned);
        changed
    }

    pub fn set_yaw(&mut self, yaw_deg: f32) -> bool {
        self.assign(wrap_yaw(yaw_deg), |menu| &mut menu.yaw_deg)
    }

    /// Pose written by a grip. Curve, tilt, scale, and sharpen are not touched.
    /// Returns whether a stored field actually moved.
    pub fn apply_grip_pose(&mut self, x_m: f32, height_m: f32, distance_m: f32, width_deg: f32) -> bool {
        let x_m = finite_clamp(x_m, X_MIN, X_MAX, self.x_m);
        let height_m = finite_clamp(height_m, HEIGHT_MIN, HEIGHT_MAX, self.height);
        let distance_m = finite_clamp(distance_m, DISTANCE_MIN, DISTANCE_MAX, self.distance);
        let width_deg = finite_clamp(width_deg, WIDTH_MIN, WIDTH_MAX, self.width_deg);
        let mut changed = false;
        changed |= write_moved(&mut self.x_m, x_m);
        changed |= write_moved(&mut self.height, height_m);
        changed |= write_moved(&mut self.distance, distance_m);
        changed |= write_moved(&mut self.width_deg, width_deg);
        if changed {
            self.touch();
        }
        changed
    }

    /// Apply one grab frame. `amount` is the increment since the previous
    /// sample, not a total re-added every frame. Distance writes
    /// `scene_distance_m`. Height writes `scene_height_m`. Pan swings the
    /// panel around the standing position at the same radius and keeps it
    /// facing there, writing `scene_x_m`, `scene_distance_m`, and yaw. Move
    /// changes nothing: the caller already applied the grip drag. Returns
    /// whether a stored field moved.
    pub fn apply_tool_motion(&mut self, tool: ToolMotion, amount: f32) -> bool {
        if !amount.is_finite() {
            return false;
        }
        let changed = match tool {
            ToolMotion::Move => false,
            ToolMotion::Distance => {
                let next = (self.distance + amount).clamp(DISTANCE_MIN, DISTANCE_MAX);
                write_moved(&mut self.distance, next)
            }
            ToolMotion::Height => {
                let next = (self.height + amount).clamp(HEIGHT_MIN, HEIGHT_MAX);
                write_moved(&mut self.height, next)
            }
            ToolMotion::Pan => self.orbit(amount),
        };
        if changed {
            self.touch();
        }
        changed
    }

    pub fn cycle_scale(&mut self) -> bool {
        let index = scale_index(self.scale);
        let next = SCALES[(index + 1) % SCALES.len()];
        if self.scale.to_bits() == next.to_bits() {
            return false;
        }
        self.scale = next;
        self.touch();
        true
    }

    fn toggle_switch(&mut self, row: Row, update: &mut MenuUpdate) {
        match row {
            Row::LightMode => {
                self.light_mode = !self.light_mode;
                update.light_mode_on = Some(self.light_mode);
                self.touch();
            }
            Row::StartWithWindows => {
                self.start_with_windows = !self.start_with_windows;
                update.startup_on = Some(self.start_with_windows);
                self.touch();
            }
            Row::ShowFrameRate => {
                self.show_fps = !self.show_fps;
                update.show_fps_on = Some(self.show_fps);
                self.touch();
            }
            _ => {}
        }
    }

    pub fn sync_external_switches(&mut self, light_mode: bool, start_with_windows: bool, show_fps: bool) {
        if self.light_mode != light_mode
            || self.start_with_windows != start_with_windows
            || self.show_fps != show_fps
        {
            self.light_mode = light_mode;
            self.start_with_windows = start_with_windows;
            self.show_fps = show_fps;
            self.touch();
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        let scale = snap_scale(scale);
        if self.scale.to_bits() != scale.to_bits() {
            self.scale = scale;
            self.touch();
        }
    }

    fn px_to_dp(x_px: f32, y_px: f32) -> Option<(f32, f32)> {
        if !x_px.is_finite() || !y_px.is_finite() {
            return None;
        }
        if x_px < 0.0 || y_px < 0.0 || x_px >= MENU_TEX_W as f32 || y_px >= MENU_TEX_H as f32 {
            return None;
        }
        let scale = crate::scene_widgets::m3::PX_PER_DP;
        Some((x_px / scale, (MENU_TEX_H as f32 - y_px) / scale))
    }

    /// True when SteamVR laser pixels hit the top-right Themes chip.
    pub fn themes_button_at(x_px: f32, y_px: f32) -> bool {
        let Some((x_dp, y_dp)) = Self::px_to_dp(x_px, y_px) else {
            return false;
        };
        crate::scene_widgets::sheet_ui::point_in_top_action(x_dp, y_dp)
    }

    /// Pixel under SteamVR's laser. Overlay mouse Y grows upward; 0 is the
    /// bottom of the overlay. Maps into shared `sheet_ui` dp bands.
    pub fn row_at(x_px: f32, y_px: f32) -> Option<usize> {
        let (x_dp, y_dp) = Self::px_to_dp(x_px, y_px)?;
        if crate::scene_widgets::sheet_ui::point_in_top_action(x_dp, y_dp) {
            return None;
        }
        let best = Row::ALL
            .iter()
            .copied()
            .min_by(|a, b| row_band(*a).distance(y_dp).total_cmp(&row_band(*b).distance(y_dp)))?;
        Some(best.index())
    }

    /// Mark the row under the system laser. The runtime draws the pointer.
    pub fn laser_hover(&mut self, x_px: f32, y_px: f32) {
        if !self.open || self.sliding.is_some() {
            return;
        }
        if self.themes {
            let back = Self::px_to_dp(x_px, y_px)
                .is_some_and(|(_, y_dp)| y_dp < crate::scene_widgets::sheet_ui::TOP_BAR_DP);
            let under = if back { None } else { card_at(x_px, y_px).map(usize::from) };
            self.set_hover_state(under, false, back);
        } else {
            let themes = Self::themes_button_at(x_px, y_px);
            let under = if themes { None } else { Self::row_at(x_px, y_px) };
            self.set_hover_state(under, themes, false);
        }
    }

    /// No laser is on the sheet.
    pub fn laser_away(&mut self) {
        self.set_hover_state(None, false, false);
    }

    fn set_hover_state(&mut self, hovered: Option<usize>, themes_hovered: bool, back_hovered: bool) {
        if self.hovered != hovered || self.themes_hovered != themes_hovered || self.back_hovered != back_hovered {
            self.hovered = hovered;
            self.themes_hovered = themes_hovered;
            self.back_hovered = back_hovered;
            self.touch();
        }
    }

    /// Trigger press. The top-right Themes chip opens the Themes page;
    /// tracks jump and start a drag; switches, Reset, and Back activate.
    pub fn laser_click(&mut self, x_px: f32, y_px: f32) -> MenuUpdate {
        let mut update = MenuUpdate::default();
        if !self.open {
            return update;
        }
        if self.themes {
            if Self::px_to_dp(x_px, y_px)
                .is_some_and(|(_, y_dp)| y_dp < crate::scene_widgets::sheet_ui::TOP_BAR_DP)
            {
                self.themes = false;
                self.hovered = None;
                self.back_hovered = false;
                self.touch();
                return update;
            }
            if let Some(card) = card_at(x_px, y_px) {
                self.card = card;
                if self.theme != card {
                    self.theme = card;
                    update.values_changed = true;
                }
                self.touch();
            }
            return update;
        }
        if Self::themes_button_at(x_px, y_px) {
            self.sliding = None;
            self.hovered = None;
            self.themes_hovered = false;
            self.themes = true;
            self.card = self.theme;
            self.touch();
            return update;
        }
        let Some(row) = Self::row_at(x_px, y_px) else {
            return update;
        };
        if row != self.selected {
            self.selected = row;
            self.touch();
        }
        let kind = Row::ALL[row];
        match kind {
            Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate => self.toggle_switch(kind, &mut update),
            Row::ResetLayout => {
                let scale_before = self.scale.to_bits();
                self.restore_defaults();
                update.values_changed = true;
                update.scale_changed = self.scale.to_bits() != scale_before;
            }
            Row::Back => {
                self.open = false;
                self.touch();
            }
            kind if fraction(self, kind).is_some() => {
                let frac = x_px / MENU_TEX_W as f32;
                if let Some(t) = crate::scene_widgets::sheet_ui::track_position(frac, 0.02) {
                    self.sliding = Some(row);
                    self.touch();
                    let step = self.set_track(kind, t);
                    update.values_changed |= step.values_changed;
                    update.scale_changed |= step.scale_changed;
                }
            }
            _ => {}
        }
        update
    }

    /// Trigger still held after a press on a track. The handle follows x.
    pub fn laser_slide(&mut self, x_px: f32) -> MenuUpdate {
        let Some(index) = self.sliding else {
            return MenuUpdate::default();
        };
        if index >= ROW_COUNT {
            return MenuUpdate::default();
        }
        self.set_track(Row::ALL[index], track_t(x_px))
    }

    pub fn end_slide(&mut self) {
        if self.sliding.take().is_some() {
            self.touch();
        }
    }

    /// Rising edge of B toggles the menu. While open, the stick moves the
    /// selection and adjusts the selected row. A activates Reset and Back.
    pub fn apply(&mut self, sample: Sample, now_ms: u64) -> MenuUpdate {
        let mut update = MenuUpdate::default();
        if sample.menu_down && !self.prev_menu {
            self.open = !self.open;
            self.touch();
        }
        self.prev_menu = sample.menu_down;

        let accept_rise = sample.accept_down && !self.prev_accept;
        self.prev_accept = sample.accept_down;
        if self.open && accept_rise && self.themes {
            if self.theme != self.card {
                self.theme = self.card;
                update.values_changed = true;
            }
            self.touch();
        } else if self.open && accept_rise {
            match self.row() {
                Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate => self.toggle_switch(self.row(), &mut update),
                Row::ResetLayout => {
                    let scale_before = self.scale.to_bits();
                    self.restore_defaults();
                    update.values_changed = true;
                    update.scale_changed = self.scale.to_bits() != scale_before;
                }
                Row::Back => {
                    self.open = false;
                    self.touch();
                }
                _ => {}
            }
        }

        if self.open && self.themes {
            self.stick_card(sample, now_ms);
        } else if self.open {
            if let Some(step) = self.stick(sample, now_ms) {
                update.values_changed |= step.values_changed;
                update.scale_changed |= step.scale_changed;
            }
        } else {
            self.stick_held = false;
        }
        update
    }

    fn restore_defaults(&mut self) {
        self.width_deg = DEFAULT_WIDTH_DEG;
        self.distance = DEFAULT_DISTANCE_M;
        self.x_m = DEFAULT_X_M;
        self.height = DEFAULT_HEIGHT_M;
        self.tilt_deg = DEFAULT_TILT_DEG;
        self.yaw_deg = 0.0;
        self.curve = DEFAULT_CURVE;
        self.scale = DEFAULT_SCALE;
        self.sharpen = DEFAULT_SHARPEN;
        self.touch();
    }

    fn stick(&mut self, sample: Sample, now_ms: u64) -> Option<MenuUpdate> {
        let x = if sample.stick_x.abs() > DEADZONE { sample.stick_x } else { 0.0 };
        let y = if sample.stick_y.abs() > DEADZONE { sample.stick_y } else { 0.0 };
        if x == 0.0 && y == 0.0 {
            self.stick_held = false;
            return None;
        }
        let due = !self.stick_held || now_ms.saturating_sub(self.last_stick_ms) >= REPEAT_MS;
        if !due {
            return None;
        }
        self.stick_held = true;
        self.last_stick_ms = now_ms;
        if y.abs() >= x.abs() {
            let next = if y > 0.0 {
                self.selected.saturating_sub(1)
            } else {
                (self.selected + 1).min(ROW_COUNT - 1)
            };
            if next != self.selected {
                self.selected = next;
                self.touch();
            }
            None
        } else {
            Some(self.nudge(x > 0.0))
        }
    }

    fn set_track(&mut self, row: Row, t: f32) -> MenuUpdate {
        let t = t.clamp(0.0, 1.0);
        let mut update = MenuUpdate::default();
        let lerp = |min: f32, max: f32| min + (max - min) * t;
        match row {
            Row::Size => {
                update.values_changed = self.assign(lerp(WIDTH_MIN, WIDTH_MAX), |m| &mut m.width_deg);
            }
            Row::Curve => {
                update.values_changed = self.assign(lerp(CURVE_MIN, CURVE_MAX), |m| &mut m.curve);
            }
            Row::Distance => {
                update.values_changed = self.assign(lerp(DISTANCE_MIN, DISTANCE_MAX), |m| &mut m.distance);
            }
            Row::Height => {
                update.values_changed = self.assign(lerp(HEIGHT_MIN, HEIGHT_MAX), |m| &mut m.height);
            }
            Row::Tilt => {
                update.values_changed = self.assign(lerp(TILT_MIN, TILT_MAX), |m| &mut m.tilt_deg);
            }
            Row::Quality => {
                let index = (t * (SCALES.len() - 1) as f32).round() as usize;
                let scale = SCALES[index.min(SCALES.len() - 1)];
                if self.scale.to_bits() != scale.to_bits() {
                    self.scale = scale;
                    self.touch();
                    update.values_changed = true;
                    update.scale_changed = true;
                }
            }
            Row::Sharpen => {
                update.values_changed = self.assign(lerp(SHARPEN_MIN, SHARPEN_MAX), |m| &mut m.sharpen);
            }
            Row::Gamma => {
                update.values_changed = self.assign(lerp(GAMMA_MIN, GAMMA_MAX), |m| &mut m.gamma);
            }
            Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => {}
        }
        update
    }

    fn nudge(&mut self, positive: bool) -> MenuUpdate {
        let dir = if positive { 1.0 } else { -1.0 };
        let mut update = MenuUpdate::default();
        match self.row() {
            Row::Size => {
                let next = nudge_range(self.width_deg, WIDTH_MIN, WIDTH_MAX, WIDTH_STEP, dir);
                update.values_changed = self.assign(next, |menu| &mut menu.width_deg);
            }
            Row::Curve => {
                let next = nudge_range(self.curve, CURVE_MIN, CURVE_MAX, CURVE_STEP, dir);
                update.values_changed = self.assign(next, |m| &mut m.curve);
            }
            Row::Distance => {
                let next = nudge_range(self.distance, DISTANCE_MIN, DISTANCE_MAX, DISTANCE_STEP, dir);
                update.values_changed = self.assign(next, |m| &mut m.distance);
            }
            Row::Height => {
                let next = nudge_range(self.height, HEIGHT_MIN, HEIGHT_MAX, HEIGHT_STEP, dir);
                update.values_changed = self.assign(next, |m| &mut m.height);
            }
            Row::Tilt => {
                let next = nudge_range(self.tilt_deg, TILT_MIN, TILT_MAX, TILT_STEP, dir);
                update.values_changed = self.assign(next, |m| &mut m.tilt_deg);
            }
            Row::Quality => {
                let index = scale_index(self.scale);
                let next = if positive { (index + 1).min(SCALES.len() - 1) } else { index.saturating_sub(1) };
                let scale = SCALES[next];
                if self.scale.to_bits() != scale.to_bits() {
                    self.scale = scale;
                    self.touch();
                    update.values_changed = true;
                    update.scale_changed = true;
                }
            }
            Row::Sharpen => {
                let next = nudge_range(self.sharpen, SHARPEN_MIN, SHARPEN_MAX, SHARPEN_STEP, dir);
                update.values_changed = self.assign(next, |m| &mut m.sharpen);
            }
            Row::Gamma => {
                let next = nudge_range(self.gamma, GAMMA_MIN, GAMMA_MAX, GAMMA_STEP, dir);
                update.values_changed = self.assign(next, |m| &mut m.gamma);
            }
            Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => {}
        }
        update
    }

    fn assign(&mut self, next: f32, slot: impl FnOnce(&mut Self) -> &mut f32) -> bool {
        let changed = {
            let current = slot(self);
            if current.to_bits() == next.to_bits() {
                false
            } else {
                *current = next;
                true
            }
        };
        if changed {
            self.touch();
        }
        changed
    }

    fn clamp_all(&mut self) {
        self.width_deg = finite_clamp(self.width_deg, WIDTH_MIN, WIDTH_MAX, DEFAULT_WIDTH_DEG);
        self.distance = finite_clamp(self.distance, DISTANCE_MIN, DISTANCE_MAX, DEFAULT_DISTANCE_M);
        self.x_m = finite_clamp(self.x_m, X_MIN, X_MAX, DEFAULT_X_M);
        self.height = finite_clamp(self.height, HEIGHT_MIN, HEIGHT_MAX, DEFAULT_HEIGHT_M);
        self.tilt_deg = finite_clamp(self.tilt_deg, TILT_MIN, TILT_MAX, DEFAULT_TILT_DEG);
        self.yaw_deg = wrap_yaw(self.yaw_deg);
        self.curve = finite_clamp(self.curve, CURVE_MIN, CURVE_MAX, DEFAULT_CURVE);
        self.sharpen = finite_clamp(self.sharpen, SHARPEN_MIN, SHARPEN_MAX, DEFAULT_SHARPEN);
        self.gamma = finite_clamp(self.gamma, GAMMA_MIN, GAMMA_MAX, DEFAULT_GAMMA);
        if self.theme >= THEME_COUNT {
            self.theme = 0;
        }
    }

    fn stick_card(&mut self, sample: Sample, now_ms: u64) {
        let y = if sample.stick_y.abs() > DEADZONE { sample.stick_y } else { 0.0 };
        if y == 0.0 {
            self.stick_held = false;
            return;
        }
        let due = !self.stick_held || now_ms.saturating_sub(self.last_stick_ms) >= REPEAT_MS;
        if !due {
            return;
        }
        self.stick_held = true;
        self.last_stick_ms = now_ms;
        let next = if y > 0.0 { self.card.saturating_sub(1) } else { (self.card + 1).min(THEME_COUNT - 1) };
        if next != self.card {
            self.card = next;
            self.touch();
        }
    }

    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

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

fn nudge_range(value: f32, min: f32, max: f32, step: f32, dir: f32) -> f32 {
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

fn wrap_yaw(value: f32) -> f32 {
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

fn finite_clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

fn write_moved(slot: &mut f32, next: f32) -> bool {
    if !next.is_finite() || (*slot - next).abs() <= 1e-4 {
        return false;
    }
    *slot = next;
    true
}

fn parse_f32(text: Option<&str>) -> Option<f32> {
    let value = text?.parse::<f32>().ok()?;
    value.is_finite().then_some(value)
}

fn snap_scale(scale: f32) -> f32 {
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

fn scale_index(scale: f32) -> usize {
    let snapped = snap_scale(scale);
    SCALES.iter().position(|item| *item == snapped).unwrap_or(2)
}

fn quality_label(scale: f32) -> &'static str {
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

fn track_t(x_px: f32) -> f32 {
    crate::scene_widgets::sheet_ui::track_position_clamped(x_px / MENU_TEX_W as f32)
}

fn fraction(menu: &SceneMenu, row: Row) -> Option<f32> {
    let t = match row {
        Row::Size => (menu.width_deg - WIDTH_MIN) / (WIDTH_MAX - WIDTH_MIN),
        Row::Curve => menu.curve,
        Row::Distance => (menu.distance - DISTANCE_MIN) / (DISTANCE_MAX - DISTANCE_MIN),
        Row::Height => (menu.height - HEIGHT_MIN) / (HEIGHT_MAX - HEIGHT_MIN),
        Row::Tilt => (menu.tilt_deg - TILT_MIN) / (TILT_MAX - TILT_MIN),
        Row::Quality => scale_index(menu.scale) as f32 / (SCALES.len() - 1) as f32,
        Row::Sharpen => menu.sharpen,
        Row::Gamma => (menu.gamma - GAMMA_MIN) / (GAMMA_MAX - GAMMA_MIN),
        Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => return None,
    };
    Some(t.clamp(0.0, 1.0))
}

fn row_value(menu: &SceneMenu, row: Row) -> String {
    match row {
        Row::Size => format!("{:.0}°", menu.width_deg),
        Row::Curve => format!("{:.0}%", menu.curve * 100.0),
        Row::Distance => format!("{:.2} m", menu.distance),
        Row::Height if menu.height.abs() < 0.005 => "0.00 m".to_string(),
        Row::Height => format!("{:+.2} m", menu.height),
        Row::Tilt => format!("{:.0}°", menu.tilt_deg),
        Row::Quality => quality_label(menu.scale).to_string(),
        Row::Sharpen => format!("{:.0}%", menu.sharpen * 100.0),
        Row::Gamma => format!("{:.2}", menu.gamma),
        Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => String::new(),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_panel::{hand_delta, HandSample};

    fn pulse(menu: &mut SceneMenu, sample: Sample, t: &mut u64) {
        *t += REPEAT_MS;
        menu.apply(sample, *t);
        *t += 20;
        menu.apply(Sample::default(), *t);
    }

    fn hold_x(menu: &mut SceneMenu, x: f32, steps: u32, t: &mut u64) {
        for _ in 0..steps {
            *t += REPEAT_MS;
            menu.apply(Sample { stick_x: x, ..Sample::default() }, *t);
        }
        *t += 20;
        menu.apply(Sample::default(), *t);
    }

    fn select(menu: &mut SceneMenu, row: Row, t: &mut u64) {
        for _ in 0..ROW_COUNT + 1 {
            if menu.row() == row {
                break;
            }
            let y = if menu.row().index() > row.index() { 1.0 } else { -1.0 };
            pulse(menu, Sample { stick_y: y, ..Sample::default() }, t);
        }
        assert_eq!(menu.row(), row);
    }

    fn open(menu: &mut SceneMenu, t: &mut u64) {
        pulse(menu, Sample { menu_down: true, ..Sample::default() }, t);
        assert!(menu.open);
    }

    #[test]
    fn default_menu_curve_is_0_45_and_scale_is_2() {
        let menu = SceneMenu::default();
        assert_eq!(menu.curve, 0.45);
        assert_eq!(menu.scale, 2.0);
        assert_eq!(menu.quality_label(), "Max");
        assert_eq!(menu.width_deg, 90.0);
        assert_eq!(menu.distance, 4.0);
        assert_eq!(menu.x_m, 0.0);
        assert_eq!(menu.sharpen, 0.45);
        assert_eq!(menu.gamma, 1.0);
        assert_eq!(menu.theme, 0);
        assert!(!menu.themes);
        assert!(!menu.open);
    }

    #[test]
    fn stick_adjust_clamps_at_the_ends_of_each_range() {
        let mut menu = SceneMenu::default();
        let mut t = 0u64;
        open(&mut menu, &mut t);

        hold_x(&mut menu, 1.0, 40, &mut t);
        assert_eq!(menu.width_deg, WIDTH_MAX);
        hold_x(&mut menu, -1.0, 40, &mut t);
        assert_eq!(menu.width_deg, WIDTH_MIN);

        select(&mut menu, Row::Curve, &mut t);
        hold_x(&mut menu, 1.0, 40, &mut t);
        assert_eq!(menu.curve, CURVE_MAX);
        hold_x(&mut menu, -1.0, 40, &mut t);
        assert_eq!(menu.curve, CURVE_MIN);

        select(&mut menu, Row::Distance, &mut t);
        hold_x(&mut menu, 1.0, 150, &mut t);
        assert_eq!(menu.distance, DISTANCE_MAX);
        hold_x(&mut menu, -1.0, 200, &mut t);
        assert_eq!(menu.distance, DISTANCE_MIN);

        select(&mut menu, Row::Height, &mut t);
        hold_x(&mut menu, 1.0, 150, &mut t);
        assert_eq!(menu.height, HEIGHT_MAX);
        hold_x(&mut menu, -1.0, 300, &mut t);
        assert_eq!(menu.height, HEIGHT_MIN);

        select(&mut menu, Row::Tilt, &mut t);
        hold_x(&mut menu, 1.0, 20, &mut t);
        assert_eq!(menu.tilt_deg, TILT_MAX);
        hold_x(&mut menu, -1.0, 20, &mut t);
        assert_eq!(menu.tilt_deg, TILT_MIN);

        select(&mut menu, Row::Quality, &mut t);
        hold_x(&mut menu, 1.0, 5, &mut t);
        assert_eq!(menu.scale, 2.0);
        assert_eq!(menu.quality_label(), "Max");
        hold_x(&mut menu, -1.0, 5, &mut t);
        assert_eq!(menu.scale, 1.0);
        assert_eq!(menu.quality_label(), "Standard");
        hold_x(&mut menu, 1.0, 1, &mut t);
        assert_eq!(menu.scale, 1.5);
        assert_eq!(menu.quality_label(), "High");

        select(&mut menu, Row::Sharpen, &mut t);
        hold_x(&mut menu, 1.0, 30, &mut t);
        assert_eq!(menu.sharpen, SHARPEN_MAX);
        hold_x(&mut menu, -1.0, 30, &mut t);
        assert_eq!(menu.sharpen, SHARPEN_MIN);
    }

    #[test]
    fn laser_hits_a_row_and_the_track_drags_the_slider() {
        let mut menu = SceneMenu::default();
        menu.open = true;
        let size_y = row_center_laser_y(Row::Size);
        let label_x = 60.0;
        assert_eq!(SceneMenu::row_at(label_x, size_y), Some(Row::Size.index()));
        assert!(SceneMenu::row_at(-1.0, size_y).is_none());
        menu.laser_click(SLIDER_TRACK_L, size_y);
        assert!((menu.width_deg - WIDTH_MIN).abs() < 1e-3);
        let slid = menu.laser_slide(SLIDER_TRACK_R);
        assert!(slid.values_changed);
        assert!((menu.width_deg - WIDTH_MAX).abs() < 1e-3);
        menu.end_slide();
        // Clicking the label column selects without moving the slider value.
        menu.laser_click(label_x, size_y);
        assert!((menu.width_deg - WIDTH_MAX).abs() < 1e-3);
        let back_y = row_center_laser_y(Row::Back);
        menu.laser_hover(label_x, back_y);
        assert_eq!(menu.hovered(), Some(Row::Back.index()));
        assert_eq!(menu.row(), Row::Size, "the laser does not move the stick selection");
        menu.laser_away();
        assert_eq!(menu.hovered(), None);
        menu.laser_click(label_x, back_y);
        assert!(!menu.open);
    }

    #[test]
    fn themes_chip_opens_cards_and_a_card_sets_the_room() {
        let mut menu = SceneMenu::default();
        menu.open = true;
        let (rx, ry, rw, rh) = crate::scene_widgets::sheet_ui::top_action_rect();
        let scale = crate::scene_widgets::m3::PX_PER_DP;
        let chip_x = (rx + rw * 0.5) * scale;
        let chip_y = MENU_TEX_H as f32 - (ry + rh * 0.5) * scale;
        assert!(SceneMenu::themes_button_at(chip_x, chip_y));
        assert!(SceneMenu::row_at(chip_x, chip_y).is_none());
        menu.laser_click(chip_x, chip_y);
        assert!(menu.themes);
        let sunrise_y = MENU_TEX_H as f32 - crate::scene_widgets::sheet_ui::theme_card_band(1).center() * scale;
        menu.laser_click(MENU_TEX_W as f32 * 0.5, sunrise_y);
        assert_eq!(menu.theme, 1);
        // Clicking the top app bar on the Themes page returns to Settings.
        menu.laser_click(60.0, row_center_laser_y(Row::Back));
        assert!(!menu.themes);
    }

    #[test]
    fn light_mode_switch_toggles_and_changes_raster_palette() {
        let mut menu = SceneMenu::default();
        menu.open = true;
        let y = row_center_laser_y(Row::LightMode);
        let update = menu.laser_click(MENU_TEX_W as f32 * 0.5, y);
        assert_eq!(update.light_mode_on, Some(true));
        assert!(menu.light_mode);
        let light_px = raster(&menu);
        assert_eq!(light_px[3], 0, "rounded top-left corner stays transparent");
        let top_mid = pixel(&light_px, MENU_TEX_W as usize / 2, 16);
        assert_eq!(&top_mid[..3], &crate::scene_widgets::m3::LIGHT.surface);
        let update = menu.laser_click(MENU_TEX_W as f32 * 0.5, y);
        assert_eq!(update.light_mode_on, Some(false));
        assert!(!menu.light_mode);
        let dark_px = raster(&menu);
        let dark_mid = pixel(&dark_px, MENU_TEX_W as usize / 2, 16);
        assert_eq!(&dark_mid[..3], &crate::scene_widgets::m3::DARK.surface);
    }

    #[test]
    fn gamma_stick_moves_and_clamps() {
        let mut menu = SceneMenu::default();
        let mut t = 0u64;
        open(&mut menu, &mut t);
        select(&mut menu, Row::Gamma, &mut t);
        hold_x(&mut menu, 1.0, 40, &mut t);
        assert_eq!(menu.gamma, GAMMA_MAX);
        hold_x(&mut menu, -1.0, 40, &mut t);
        assert_eq!(menu.gamma, GAMMA_MIN);
    }

    #[test]
    fn b_toggles_back_closes_and_reset_restores_curve() {
        let mut menu = SceneMenu::default();
        let mut t = 0u64;
        open(&mut menu, &mut t);
        pulse(&mut menu, Sample { menu_down: true, ..Sample::default() }, &mut t);
        assert!(!menu.open);
        open(&mut menu, &mut t);

        select(&mut menu, Row::Curve, &mut t);
        hold_x(&mut menu, -1.0, 4, &mut t);
        assert!(menu.curve < 0.45);

        select(&mut menu, Row::Quality, &mut t);
        hold_x(&mut menu, -1.0, 2, &mut t);
        assert_eq!(menu.scale, 1.0);

        select(&mut menu, Row::ResetLayout, &mut t);
        pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
        assert!((menu.curve - 0.45).abs() < 1e-5);
        assert_eq!(menu.scale, 2.0);
        assert!(menu.open);

        // A on a slider does nothing.
        select(&mut menu, Row::Size, &mut t);
        let width = menu.width_deg;
        pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
        assert_eq!(menu.width_deg, width);
        assert!(menu.open);

        select(&mut menu, Row::Back, &mut t);
        pulse(&mut menu, Sample { accept_down: true, ..Sample::default() }, &mut t);
        assert!(!menu.open);
    }

    #[test]
    fn stick_repeats_no_faster_than_150ms() {
        let mut menu = SceneMenu::default();
        menu.apply(Sample { menu_down: true, ..Sample::default() }, 0);
        menu.apply(Sample { stick_x: 1.0, ..Sample::default() }, 0);
        assert_eq!(menu.width_deg, 95.0);
        menu.apply(Sample { stick_x: 1.0, ..Sample::default() }, 100);
        assert_eq!(menu.width_deg, 95.0);
        menu.apply(Sample { stick_x: 1.0, ..Sample::default() }, 150);
        assert_eq!(menu.width_deg, 100.0);
    }

    #[test]
    fn saved_pairs_round_trip_and_clamp() {
        let mut menu = SceneMenu::default();
        menu.curve = 0.2;
        menu.scale = 1.5;
        menu.x_m = -0.25;
        let pairs = menu.saved_pairs();
        assert!(pairs.iter().any(|(k, v)| *k == "scene_layout" && v == "2"));
        let mut loaded = SceneMenu::default();
        loaded.curve = 0.0;
        let migrated = loaded.load_pairs(|key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str()));
        assert!(!migrated);
        assert!((loaded.curve - 0.2).abs() < 1e-4);
        assert_eq!(loaded.scale, 1.5);
        assert!((loaded.x_m + 0.25).abs() < 1e-4);
        assert_eq!(loaded.width_deg, DEFAULT_WIDTH_DEG);

        let mut clamped = SceneMenu::default();
        clamped.load_pairs(|key| if key == "scene_curve" { Some("9") } else { None });
        assert_eq!(clamped.curve, 1.0);
        clamped.load_pairs(|_| None);
        assert_eq!(clamped.curve, 1.0);
    }

    #[test]
    fn selected_row_is_highlighted_and_labelled() {
        let pixels = raster(&SceneMenu::default());
        assert_eq!(pixels.len(), MENU_TEX_W as usize * MENU_TEX_H as usize * 4);
        let scale = crate::scene_widgets::m3::PX_PER_DP;
        let size_band = row_band(Row::Size);
        let curve_band = row_band(Row::Curve);
        let sample_x = (20.0 * scale) as usize;
        let hi = pixel(&pixels, sample_x, (size_band.center() * scale) as usize);
        let other = pixel(&pixels, sample_x, (curve_band.center() * scale) as usize);
        assert_eq!(&hi[..3], &crate::scene_widgets::m3::DARK.primary_container);
        assert_eq!(&other[..3], &crate::scene_widgets::m3::DARK.surface_container);
        let y0 = (size_band.top * scale) as usize;
        let y1 = (size_band.bottom() * scale) as usize;
        let x0 = (crate::scene_widgets::sheet_ui::CONTENT_X * scale) as usize;
        let x1 = (SLIDER_TRACK_L) as usize;
        let mut lit = false;
        for y in y0..y1 {
            for x in x0..x1 {
                if pixel(&pixels, x, y)[0] > 200 {
                    lit = true;
                }
            }
        }
        assert!(lit, "Size label is drawn");
    }

    #[test]
    fn laser_hover_selection_and_drag_draw_apart() {
        let scale = crate::scene_widgets::m3::PX_PER_DP;
        let sample = |pixels: &[u8], row: Row| {
            let y = (row_band(row).center() * scale) as usize;
            pixel(pixels, (20.0 * scale) as usize, y)
        };
        let mut menu = SceneMenu::default();
        menu.open = true;
        let rest = raster(&menu);
        menu.laser_hover(60.0, row_center_laser_y(Row::Distance));
        let hover = raster(&menu);
        assert_eq!(sample(&hover, Row::Size), sample(&rest, Row::Size), "selection unchanged");
        assert_ne!(sample(&hover, Row::Distance), sample(&rest, Row::Distance), "hover layer");
        assert_ne!(sample(&hover, Row::Distance), sample(&hover, Row::Size), "hover is not selection");
        menu.laser_hover(60.0, row_center_laser_y(Row::Size));
        let both = raster(&menu);
        assert_ne!(sample(&both, Row::Size), sample(&rest, Row::Size), "hover shows on the selected row");
        menu.laser_click(SLIDER_TRACK_L + 1.0, row_center_laser_y(Row::Size));
        let held = raster(&menu);
        assert_ne!(sample(&held, Row::Size), sample(&both, Row::Size), "pressed layer while dragging");
    }

    #[test]
    fn overlay_top_y_selects_back_and_bottom_y_selects_reset() {
        let x = 80.0;
        let top = MENU_TEX_H as f32 - 4.0;
        let bottom = 4.0;
        assert_eq!(SceneMenu::row_at(x, top), Some(Row::Back.index()));
        assert_eq!(SceneMenu::row_at(x, bottom), Some(Row::ResetLayout.index()));
        assert_eq!(SceneMenu::row_at(x, row_center_laser_y(Row::Size)), Some(Row::Size.index()));
    }

    #[test]
    fn layout_before_2_rewrites_width_and_distance_only() {
        let mut menu = SceneMenu::default();
        let migrated = menu.load_pairs(|key| match key {
            "scene_width_deg" => Some("120"),
            "scene_distance_m" => Some("1.8"),
            "scene_x_m" => Some("0.4"),
            "scene_height_m" => Some("0.3"),
            "scene_tilt_deg" => Some("10"),
            "scene_curve" => Some("0.2"),
            "scene_scale" => Some("1.5"),
            "scene_sharpen" => Some("0.1"),
            "scene_layout" => Some("1"),
            _ => None,
        });
        assert!(migrated);
        assert_eq!(menu.width_deg, 90.0);
        assert_eq!(menu.distance, 4.0);
        assert!((menu.x_m - 0.4).abs() < 1e-4);
        assert!((menu.height - 0.3).abs() < 1e-4);
        assert!((menu.tilt_deg - 10.0).abs() < 1e-4);
        assert!((menu.curve - 0.2).abs() < 1e-4);
        assert_eq!(menu.scale, 1.5);
        assert!((menu.sharpen - 0.1).abs() < 1e-4);

        let mut missing = SceneMenu::default();
        assert!(missing.load_pairs(|key| match key {
            "scene_width_deg" => Some("110"),
            "scene_distance_m" => Some("2.2"),
            "scene_curve" => Some("0.7"),
            _ => None,
        }));
        assert_eq!(missing.width_deg, 90.0);
        assert_eq!(missing.distance, 4.0);
        assert!((missing.curve - 0.7).abs() < 1e-4);

        let mut kept = SceneMenu::default();
        assert!(!kept.load_pairs(|key| match key {
            "scene_width_deg" => Some("100"),
            "scene_distance_m" => Some("2.5"),
            "scene_layout" => Some("2"),
            "scene_curve" => Some("0.15"),
            _ => None,
        }));
        assert_eq!(kept.width_deg, 100.0);
        assert_eq!(kept.distance, 2.5);
        assert!((kept.curve - 0.15).abs() < 1e-4);
    }

    #[test]
    fn reset_layout_restores_the_prime_pose() {
        let mut menu = SceneMenu::default();
        menu.open = true;
        menu.width_deg = 40.0;
        menu.distance = 2.0;
        menu.x_m = 1.25;
        menu.curve = 0.1;
        menu.laser_click(MENU_TEX_W as f32 * 0.5, row_center_laser_y(Row::ResetLayout));
        assert_eq!(menu.width_deg, 90.0);
        assert_eq!(menu.distance, 4.0);
        assert_eq!(menu.x_m, 0.0);
        assert_eq!(menu.curve, DEFAULT_CURVE);
        assert!(menu.open);
    }

    #[test]
    fn grip_pose_writes_placement_and_keeps_curve() {
        let mut menu = SceneMenu::default();
        menu.curve = 0.33;
        menu.tilt_deg = 12.0;
        menu.sharpen = 0.2;
        menu.scale = 1.5;
        assert!(menu.apply_grip_pose(1.0, 0.2, 3.0, 80.0));
        assert_eq!(menu.x_m, 1.0);
        assert_eq!(menu.height, 0.2);
        assert_eq!(menu.distance, 3.0);
        assert_eq!(menu.width_deg, 80.0);
        assert_eq!(menu.curve, 0.33);
        assert_eq!(menu.tilt_deg, 12.0);
        assert_eq!(menu.sharpen, 0.2);
        assert_eq!(menu.scale, 1.5);
        assert!(menu.apply_grip_pose(9.0, 4.0, 12.0, 10.0));
        assert_eq!(menu.x_m, X_MAX);
        assert_eq!(menu.height, HEIGHT_MAX);
        assert_eq!(menu.distance, DISTANCE_MAX);
        assert_eq!(menu.width_deg, WIDTH_MIN);
        assert_eq!(menu.curve, 0.33);
    }

    fn posed() -> SceneMenu {
        let mut menu = SceneMenu::default();
        menu.distance = 2.0;
        menu.height = 0.1;
        menu.x_m = -0.2;
        menu.width_deg = 100.0;
        menu.curve = 0.2;
        menu.tilt_deg = 5.0;
        menu.scale = 1.5;
        menu.sharpen = 0.1;
        menu
    }

    #[test]
    fn slide_open_eases_across_about_0_22s() {
        assert_eq!(slide_open(0.37, 0.0, true), 0.37);
        assert_eq!(slide_open(0.37, -0.1, false), 0.37);
        assert_eq!(slide_open(0.37, f32::NAN, true), 0.37);
        assert!((slide_open(0.0, 0.22, true) - 1.0).abs() < 1e-4);
        assert!(slide_open(1.0, 0.22, false).abs() < 1e-4);
        let quarter = slide_open(0.0, 0.22 * 0.25, true);
        assert!((quarter - 0.15625).abs() < 1e-4, "{quarter}");
        assert!(quarter < 0.25);
        let mid = slide_open(0.0, 0.11, true);
        assert!((mid - 0.5).abs() < 1e-4);
        assert!((slide_open(mid, 0.11, true) - 1.0).abs() < 1e-4);
        let partial = slide_open(0.0, 0.2, true);
        assert!(partial > 0.9 && partial < 1.0, "{partial}");
    }

    #[test]
    fn forward_hand_motion_on_distance_leaves_height_and_x() {
        let mut menu = posed();
        let start = HandSample { origin: [0.0, 1.0, 0.0], forward: [0.0, 0.4, -1.0] };
        let now = HandSample { origin: [0.0, 1.0, -0.25], forward: [0.0, 0.4, -1.0] };
        let delta = hand_delta(start, now);
        assert!((delta.forward_m - 0.25).abs() < 1e-5);
        assert!(delta.right_m.abs() < 1e-5 && delta.up_m.abs() < 1e-5);
        assert!(menu.apply_tool_motion(ToolMotion::Distance, delta.forward_m));
        assert!((menu.distance - 2.25).abs() < 1e-4);
        assert_eq!(menu.height, 0.1);
        assert_eq!(menu.x_m, -0.2);
        assert_eq!(menu.width_deg, 100.0);
        assert_eq!(menu.curve, 0.2);
        assert_eq!(menu.tilt_deg, 5.0);
        assert_eq!(menu.scale, 1.5);
        assert!(!menu.apply_tool_motion(ToolMotion::Move, delta.forward_m));
        assert!((menu.distance - 2.25).abs() < 1e-4);
        let pairs = menu.saved_pairs();
        assert!(pairs.iter().any(|(key, value)| *key == "scene_distance_m" && value == "2.25"));
        assert!(pairs.iter().any(|(key, value)| *key == "scene_height_m" && value == "0.1"));
        assert!(pairs.iter().any(|(key, value)| *key == "scene_x_m" && value == "-0.2"));
        assert!(pairs.iter().any(|(key, value)| *key == "scene_layout" && value == "2"));
        assert_eq!(menu.width_deg, DEFAULT_WIDTH_DEG + 10.0);
        menu.distance = DISTANCE_MAX;
        assert!(!menu.apply_tool_motion(ToolMotion::Distance, 0.5));
        assert_eq!(menu.distance, DISTANCE_MAX);
        assert_eq!(DEFAULT_DISTANCE_M, 4.0);
        assert_eq!(DEFAULT_WIDTH_DEG, 90.0);
        assert_eq!(SCENE_LAYOUT, 2);
    }

    #[test]
    fn vertical_hand_motion_on_height_leaves_distance_and_x() {
        let mut menu = posed();
        let start = HandSample { origin: [0.2, 1.0, -1.0], forward: [0.0, 0.0, -1.0] };
        let now = HandSample { origin: [0.2, 1.25, -1.0], forward: [0.0, 0.0, -1.0] };
        let delta = hand_delta(start, now);
        assert!((delta.up_m - 0.25).abs() < 1e-5);
        assert!(delta.forward_m.abs() < 1e-5 && delta.right_m.abs() < 1e-5);
        assert!(menu.apply_tool_motion(ToolMotion::Height, delta.up_m));
        assert!((menu.height - 0.35).abs() < 1e-4);
        assert_eq!(menu.distance, 2.0);
        assert_eq!(menu.x_m, -0.2);
        assert_eq!(menu.width_deg, 100.0);
        assert_eq!(menu.curve, 0.2);
        let pairs = menu.saved_pairs();
        assert!(pairs.iter().any(|(key, value)| *key == "scene_height_m" && value == "0.35"));
        assert!(pairs.iter().any(|(key, value)| *key == "scene_distance_m" && value == "2"));
        assert!(pairs.iter().any(|(key, value)| *key == "scene_layout" && value == "2"));
    }

    #[test]
    fn pan_orbits_at_the_same_radius_and_keeps_facing_the_user() {
        let mut menu = posed();
        let radius = (menu.x_m.powi(2) + menu.distance.powi(2)).sqrt();
        let yaw = menu.yaw_deg;
        assert!(menu.apply_tool_motion(ToolMotion::Pan, 30.0));
        assert!(((menu.x_m.powi(2) + menu.distance.powi(2)).sqrt() - radius).abs() < 1e-3);
        let angle = menu.x_m.atan2(menu.distance).to_degrees();
        assert!((angle - ((-0.2f32).atan2(2.0).to_degrees() + 30.0)).abs() < 1e-2, "{angle}");
        assert!((menu.yaw_deg - (yaw - 30.0)).abs() < 1e-2, "turns with the swing: yaw {}", menu.yaw_deg);
        assert_eq!(menu.height, 0.1);
        assert_eq!(menu.width_deg, 100.0);
        assert!(menu.apply_tool_motion(ToolMotion::Pan, 400.0));
        assert!((menu.distance - DISTANCE_MIN).abs() < 1e-3, "stops in front: {}", menu.distance);
        assert!(!menu.apply_tool_motion(ToolMotion::Pan, 10.0));
        assert!(menu.saved_pairs().iter().any(|(key, _)| *key == "scene_x_m"));
        assert!(tool_gain(0.5, PAN_TOOL_GAIN_DEG) >= YAW_MAX);
        assert!(tool_gain(0.5, DISTANCE_TOOL_GAIN) > 5.0 && tool_gain(0.01, DISTANCE_TOOL_GAIN) < 0.03);
    }

    #[test]
    fn standalone_bar_item_asks_for_the_stream() {
        assert_eq!(BarItem::from_frac(0.0), Some(BarItem::Recenter));
        assert_eq!(BarItem::from_frac(3.0 / 6.0 + 0.01), Some(BarItem::Standalone));
        assert_eq!(BarItem::from_frac(0.99), Some(BarItem::Stats));
        assert!(BarItem::from_frac(-0.01).is_none());
        assert!(bar_requests_stream(BarItem::Standalone));
        assert!(!bar_requests_stream(BarItem::Settings));
        assert_eq!(BarItem::Standalone.label(), "Exit SteamVR");
    }

    #[test]
    fn exit_steamvr_button_fits_its_label() {
        assert_eq!(BarItem::ALL[3].label(), "Exit SteamVR");
        assert_eq!(BarItem::Standalone.label(), "Exit SteamVR");
        let pad = crate::scene_widgets::LABEL_PAD;
        let labels = bar_label_list();
        let widths: Vec<f32> = labels.iter().copied().map(crate::scene_widgets::label_width_dp).collect();
        let cell = crate::scene_widgets::cell_width(&widths, pad, crate::scene_widgets::BAR_MIN_CELL_DP);
        let exit = crate::scene_widgets::label_width_dp("Exit SteamVR");
        let settings = crate::scene_widgets::label_width_dp("Settings");
        let same_size = crate::font::medium().width_f("Exit SteamVR", 14.0);
        let settings_same = crate::font::medium().width_f("Settings", 14.0);
        assert!((exit - same_size).abs() < 1e-3, "mode label uses the bar type size");
        assert!((settings - settings_same).abs() < 1e-3, "other labels use that same type size");
        assert!(cell + 1e-3 >= exit + pad * 2.0, "cell {cell} text {exit} pad {pad}");
        assert!(cell + 1e-3 >= settings + pad * 2.0, "settings keeps the same pad");
        assert!((cell - exit) * 0.5 + 1e-3 >= pad);
        assert!((cell - settings) * 0.5 + 1e-3 >= pad);

        let pixels = bar_bitmap(None, false);
        let (width, height) = bar_tex_size();
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        let cell_px = width as f32 / labels.len() as f32;
        let pad_px = pad * (width as f32 / crate::scene_menu::bar_dp_size().0);
        let left = 3.0 * cell_px;
        let right = 4.0 * cell_px;
        let mut ink = 0u32;
        let mut min_x = width as i32;
        let mut max_x = 0i32;
        let y0 = (height as f32 * 0.35) as i32;
        let y1 = (height as f32 * 0.65) as i32;
        for y in y0..y1 {
            for x in left as i32..right as i32 {
                let i = (y as usize * width as usize + x as usize) * 4;
                let px = [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]];
                if !bar_ink(px) {
                    continue;
                }
                ink += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
            }
        }
        assert!(ink > 20, "Exit SteamVR is drawn");
        assert!(min_x as f32 >= left + pad_px - 1.0, "text starts inside the pad, x {min_x}");
        assert!((max_x as f32) <= right - pad_px + 1.0, "text ends inside the pad, x {max_x}");
    }

    fn bar_ink(px: [u8; 4]) -> bool {
        let rest = [0x2B, 0x29, 0x30];
        px[3] > 200
            && (px[0].abs_diff(rest[0]) > 24 || px[1].abs_diff(rest[1]) > 24 || px[2].abs_diff(rest[2]) > 24)
    }

    fn pixel(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        let width = MENU_TEX_W as usize;
        let offset = (y * width + x) * 4;
        pixels[offset..offset + 4].try_into().unwrap()
    }

    #[test]
    fn laser_click_toggles_switches_and_merge_preserves_them() {
        let mut menu = SceneMenu { open: true, ..SceneMenu::default() };
        let x = MENU_TEX_W as f32 * 0.5;
        let mut merged = MenuUpdate::default();
        merged.merge(menu.laser_click(x, row_center_laser_y(Row::LightMode)));
        merged.merge(menu.laser_click(x, row_center_laser_y(Row::StartWithWindows)));
        merged.merge(menu.laser_click(x, row_center_laser_y(Row::ShowFrameRate)));
        assert_eq!(merged.light_mode_on, Some(true));
        assert_eq!(merged.startup_on, Some(true));
        assert_eq!(merged.show_fps_on, Some(false));
        assert!(menu.light_mode);
        assert!(menu.start_with_windows);
        assert!(!menu.show_fps);
        menu.sync_external_switches(
            merged.light_mode_on.unwrap(),
            merged.startup_on.unwrap(),
            merged.show_fps_on.unwrap(),
        );
        assert!(menu.light_mode);
        assert!(menu.start_with_windows);
        assert!(!menu.show_fps);
    }
}
