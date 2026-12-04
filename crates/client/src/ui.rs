//! Menu-bar / settings-panel model for the virtual screen.
//!
//! Pure logic only (std, no GPU / XR dependencies). The renderer owns the
//! pixels; this module owns *what* is shown, *where* it is hit-tested, and
//! *what action* an activation produces.
//!
//! Geometry is in panel-local metres: origin at the panel centre, `x` to
//! the right, `y` up. The menu bar and the settings sheet hang below the
//! panel. Movement icons sit above it (see [`bar_rect`], [`settings_rect`],
//! and [`icon_strip_rect`]).
//!
//! Typical frame flow for the coordinator:
//!
//! 1. Convert the aim ray to panel-local coordinates.
//! 2. [`hit_test`] -> [`Hit`] (or `None`).
//! 3. `model.hover_hit(hit)` to update the highlight, `model.activate()`
//!    on a click, `model.adjust(delta)` from stick / trigger deflection
//!    while a slider row is selected.
//! 4. Apply the returned [`UiAction`] to the real client (recenter, launch,
//!    toggle overlays, write slider values back into persistent settings).

// ---------------------------------------------------------------------------
// Menu bar items
// ---------------------------------------------------------------------------

/// Items on the menu bar below the screen, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuItem {
    /// Recenter the screen in front of the viewer.
    Recenter,
    /// Open / close the settings panel.
    Settings,
    /// Toggle the on-screen keyboard.
    Keyboard,
    /// Launch the PC VR runtime ("Launch SteamVR").
    LaunchSteamVr,
    /// Cycle the quality preset.
    Quality,
    /// Toggle the statistics overlay.
    Stats,
}

impl MenuItem {
    /// All menu items in display order.
    pub const ALL: [MenuItem; 6] = [
        MenuItem::Recenter,
        MenuItem::Settings,
        MenuItem::Keyboard,
        MenuItem::LaunchSteamVr,
        MenuItem::Quality,
        MenuItem::Stats,
    ];

    /// Returns the item at `index`, wrapping out-of-range indices.
    pub fn from_index(index: usize) -> MenuItem {
        Self::ALL[index % Self::ALL.len()]
    }

    /// Position of this item in the bar (`0..6`).
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&item| item == self).unwrap_or(0)
    }

    /// Text drawn on the bar button.
    pub fn label(self) -> &'static str {
        match self {
            MenuItem::Recenter => "Recenter",
            MenuItem::Settings => "Settings",
            MenuItem::Keyboard => "Keyboard",
            MenuItem::LaunchSteamVr => "Launch SteamVR",
            MenuItem::Quality => "Quality",
            MenuItem::Stats => "Stats",
        }
    }
}

// ---------------------------------------------------------------------------
// Settings panel rows
// ---------------------------------------------------------------------------

/// Rows the settings model can edit. The picture sheet draws [`SettingsRow::SHEET`].
/// Screen movement is the icon row: Distance, Move, Height, Pan, and Reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsRow {
    /// Screen angular width slider.
    Size,
    /// Screen curvature slider.
    Curve,
    /// Screen distance slider.
    Distance,
    /// Screen height-offset slider.
    Height,
    /// Screen tilt slider.
    Tilt,
    /// Encode preset. `0` Sharp, `1` Balanced, `2` Smooth, `3` Battery.
    Quality,
    /// Stream codec. The slider steps through the decoder's list.
    Codec,
    /// Show the stream strip under the screen. Same value as the menu Stats item.
    StreamStats,
    /// Material 3 light color theme. Synced with host `light_mode`.
    LightMode,
    /// Host setting: start this app when Windows signs in.
    StartWithWindows,
    /// Host setting: draw the frame-rate badge.
    ShowFrameRate,
    /// Sharpen amount, `0.0`..=`1.0`.
    Sharpen,
    /// Display gamma. `1` leaves the desktop unchanged.
    Gamma,
    /// Game look segments: `0` Auto, `1` On, `2` Off.
    GameLook,
    /// Button: restore the default screen layout.
    ResetLayout,
    /// Button: close the settings panel.
    Back,
}

impl SettingsRow {
    /// Every row the model can store. Layout rows stay here so saved
    /// values and `set_value` keep working; the sheet does not draw them.
    pub const ALL: [SettingsRow; 16] = [
        SettingsRow::Size,
        SettingsRow::Curve,
        SettingsRow::Distance,
        SettingsRow::Height,
        SettingsRow::Tilt,
        SettingsRow::Quality,
        SettingsRow::Codec,
        SettingsRow::StreamStats,
        SettingsRow::Sharpen,
        SettingsRow::Gamma,
        SettingsRow::GameLook,
        SettingsRow::LightMode,
        SettingsRow::StartWithWindows,
        SettingsRow::ShowFrameRate,
        SettingsRow::ResetLayout,
        SettingsRow::Back,
    ];

    /// Scene layout rows, plus the standalone codec and game look. SteamVR
    /// does not encode this stream, so the scene menu has neither.
    pub const SHEET: [SettingsRow; 16] = [
        SettingsRow::Size,
        SettingsRow::Curve,
        SettingsRow::Distance,
        SettingsRow::Height,
        SettingsRow::Tilt,
        SettingsRow::Quality,
        SettingsRow::Codec,
        SettingsRow::StreamStats,
        SettingsRow::Sharpen,
        SettingsRow::Gamma,
        SettingsRow::GameLook,
        SettingsRow::LightMode,
        SettingsRow::StartWithWindows,
        SettingsRow::ShowFrameRate,
        SettingsRow::ResetLayout,
        SettingsRow::Back,
    ];

    /// Returns the row at `index`, wrapping out-of-range indices.
    pub fn from_index(index: usize) -> SettingsRow {
        Self::ALL[index % Self::ALL.len()]
    }

    /// Sheet row at `index`, wrapping.
    pub fn from_sheet(index: usize) -> SettingsRow {
        Self::SHEET[index % Self::SHEET.len()]
    }

    /// Index of this row on the sheet, when it is drawn there.
    pub fn sheet_index(self) -> Option<usize> {
        Self::SHEET.iter().position(|&row| row == self)
    }

    /// Position of this row in the panel (`0..7`).
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&row| row == self).unwrap_or(0)
    }

    /// Text drawn at the left of the row.
    pub fn label(self) -> &'static str {
        match self {
            SettingsRow::Size => "Size",
            SettingsRow::Curve => "Curve",
            SettingsRow::Distance => "Distance",
            SettingsRow::Height => "Height",
            SettingsRow::Tilt => "Tilt",
            SettingsRow::Quality => "Quality",
            SettingsRow::Codec => "Codec",
            SettingsRow::StreamStats => "Stream stats",
            SettingsRow::LightMode => "Light mode",
            SettingsRow::StartWithWindows => "Start with Windows",
            SettingsRow::ShowFrameRate => "Show frame rate",
            SettingsRow::Sharpen => "Sharpen",
            SettingsRow::Gamma => "Gamma",
            SettingsRow::GameLook => "Game look",
            SettingsRow::ResetLayout => "Reset layout",
            SettingsRow::Back => "Back",
        }
    }

    /// Whether this row is adjusted with [`UiModel::adjust`] / a slider
    /// position rather than a plain click.
    pub fn is_slider(self) -> bool {
        matches!(
            self,
            SettingsRow::Size
                | SettingsRow::Curve
                | SettingsRow::Distance
                | SettingsRow::Height
                | SettingsRow::Tilt
                | SettingsRow::Quality
                | SettingsRow::Codec
                | SettingsRow::Sharpen
                | SettingsRow::Gamma
                | SettingsRow::GameLook
        )
    }
}

/// Screen-movement tools drawn as icons above the panel, in the same order
/// as the SteamVR scene. A trigger press captures Distance, Move, Height,
/// or Pan until release. Reset runs once on the press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutTool {
    /// Hand motion along the panel normal writes distance.
    Distance,
    /// Grip-style push, pull, slide, and yaw. The scene calls this Move.
    Move,
    /// Hand motion along the panel up writes height.
    Height,
    /// Hand motion along the panel right writes the lateral offset.
    Pan,
    /// Put the screen back in front. Size and curve stay.
    Reset,
}

impl LayoutTool {
    pub const ALL: [LayoutTool; 5] = [
        LayoutTool::Distance,
        LayoutTool::Move,
        LayoutTool::Height,
        LayoutTool::Pan,
        LayoutTool::Reset,
    ];

    pub fn from_index(index: usize) -> LayoutTool {
        Self::ALL[index % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            LayoutTool::Distance => "Distance",
            LayoutTool::Move => "Move",
            LayoutTool::Height => "Height",
            LayoutTool::Pan => "Pan",
            LayoutTool::Reset => "Reset",
        }
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

/// What the client should do after a UI interaction. Returned by
/// [`UiModel::activate`] and [`UiModel::adjust`]; the model has already
/// applied its own internal state changes (opening/closing the panel,
/// updating [`UiModel::screen`]) before the action is returned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UiAction {
    /// Recenter the screen in front of the current view direction.
    Recenter,
    /// Settings button or Back row: open/close the settings panel.
    /// `UiModel::settings_open` already reflects the new state.
    ToggleSettings,
    /// Toggle the on-screen keyboard.
    ToggleKeyboard,
    /// Launch the PC VR runtime ("Launch SteamVR").
    LaunchSteamVr,
    /// Cycle to the next quality preset.
    CyclePreset,
    /// Toggle the statistics overlay.
    ToggleStats,
    /// Material 3 light color theme switch. `on` is the value to store.
    SetLightMode(bool),
    /// Host "Start with Windows" switch. `on` is the value to store.
    SetStartWithWindows(bool),
    /// Host "Show frame rate" switch. `on` is the value to store.
    SetShowFrameRate(bool),
    /// A slider row changed. `value` is the new absolute value (in the
    /// row's units: degrees / metres, curve is `0.0..=1.0`); `delta` is
    /// the actual change that was applied after clamping.
    AdjustSetting {
        /// Which slider row changed.
        row: SettingsRow,
        /// Actual change applied (new value minus old value).
        delta: f32,
        /// New absolute value of the row.
        value: f32,
    },
    /// Reset-layout button: [`UiModel::screen`] has been restored to
    /// defaults; the client should re-apply the placement.
    ResetLayout,
    /// Nothing to do (e.g. activating a slider row without a delta).
    None,
}

// ---------------------------------------------------------------------------
// Screen adjustment values (slider state)
// ---------------------------------------------------------------------------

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
/// Valid range of the Height slider, metres.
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
    /// Creates the default screen layout.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamps every field into its slider range in place.
    pub fn clamp_in_place(&mut self) {
        self.width_deg = clamp(self.width_deg, WIDTH_DEG_MIN, WIDTH_DEG_MAX, 80.0);
        self.distance = clamp(self.distance, DISTANCE_MIN, DISTANCE_MAX, 2.1);
        self.height = clamp(self.height, HEIGHT_MIN, HEIGHT_MAX, 0.0);
        self.tilt = clamp(self.tilt, TILT_MIN, TILT_MAX, 0.0);
        self.curve = clamp(self.curve, CURVE_MIN, CURVE_MAX, 0.0);
        self.quality = clamp(self.quality, QUALITY_MIN, QUALITY_MAX, 1.0).round();
        self.codec_index = clamp(self.codec_index, 0.0, codec_last(), 0.0).round();
        self.sharpen = clamp(self.sharpen, SHARPEN_MIN, SHARPEN_MAX, 0.45);
        self.gamma = clamp(self.gamma, GAMMA_MIN, GAMMA_MAX, 1.0);
        self.game_look = clamp(self.game_look, 0.0, 2.0, 0.0).round();
    }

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

// ---------------------------------------------------------------------------
// Geometry & hit-testing
// ---------------------------------------------------------------------------

/// Gap between the bottom of the panel and the top of the menu bar, metres.
pub const BAR_GAP: f32 = 0.02;
/// Gap between the top of the panel and the layout-icon row, metres.
pub const ICON_GAP: f32 = 0.05;
/// Extra hit-test margin around the menu/settings regions, metres. The
/// nearest item inside the margin wins, so aiming between two items (or
/// just outside the drawn region) still selects one.
pub const HIT_MARGIN: f32 = 0.035;
/// How far past the drawn chrome a laser still counts as "in the area",
/// metres. The bar and the icons fade in across this margin.
pub const CHROME_REVEAL_M: f32 = 0.12;
/// How far the reveal zone reaches back onto the desktop, metres.
const CHROME_ONTO_PANEL_M: f32 = 0.10;

/// Settings panel slide-in duration, milliseconds (A4).
pub const SETTINGS_SLIDE_MS: f32 = 200.0;

/// Slide-in progress `0..=1` for an elapsed time in milliseconds:
/// ease-out cubic over [`SETTINGS_SLIDE_MS`], clamped at both ends.
pub fn slide_progress(elapsed_ms: f32) -> f32 {
    if !elapsed_ms.is_finite() || elapsed_ms <= 0.0 {
        return 0.0;
    }
    let t = (elapsed_ms / SETTINGS_SLIDE_MS).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Offset (metres) of the settings sheet along panel up at this slide
/// progress. It starts one sheet-height above the panel's top edge and
/// slides down to rest at zero, anchored to the top of the quad.
pub fn slide_offset_m(progress: f32, panel_h: f32) -> f32 {
    (1.0 - progress.clamp(0.0, 1.0)) * panel_h.abs()
}

/// Move a 0..=1 fade toward `target`. A step of 0.18 seconds completes it.
pub fn fade_step(current: f32, target: f32, dt: f32) -> f32 {
    let current = if current.is_finite() { current.clamp(0.0, 1.0) } else { 0.0 };
    let target = if target.is_finite() { target.clamp(0.0, 1.0) } else { 0.0 };
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let t = (dt / 0.18).clamp(0.0, 1.0);
    current + (target - current) * t
}

/// Physical menu/settings sizes for the current viewing distance, in
/// metres. These come from fixed *angular* sizes (see `ux`), so the menu
/// stays a compact toolbar however large or far the desktop panel is —
/// it no longer inherits the desktop panel's width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiSizes {
    /// Menu bar width.
    pub bar_w: f32,
    /// Menu bar height.
    pub bar_h: f32,
    /// Settings/keyboard panel width.
    pub settings_w: f32,
    /// Settings/keyboard panel height.
    pub settings_h: f32,
    /// Layout-icon row width.
    pub icon_w: f32,
    /// Layout-icon row height.
    pub icon_h: f32,
}

impl Default for UiSizes {
    /// Sizes at the default 2.1 m viewing distance.
    fn default() -> Self {
        Self { bar_w: 0.89, bar_h: 0.11, settings_w: 1.13, settings_h: 0.55, icon_w: 1.61, icon_h: 0.22 }
    }
}

/// An axis-aligned rectangle in panel-local metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub min_x: f32,
    /// Bottom edge.
    pub min_y: f32,
    /// Right edge.
    pub max_x: f32,
    /// Top edge.
    pub max_y: f32,
}

impl Rect {
    /// Creates a rect from edges (edges are ordered automatically).
    pub fn new(min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Self {
        Self {
            min_x: min_x.min(max_x),
            min_y: min_y.min(max_y),
            max_x: min_x.max(max_x),
            max_y: min_y.max(max_y),
        }
    }

    /// Width in metres.
    pub fn width(&self) -> f32 {
        self.max_x - self.min_x
    }

    /// Height in metres.
    pub fn height(&self) -> f32 {
        self.max_y - self.min_y
    }

    /// Centre of the rect.
    pub fn center(&self) -> (f32, f32) {
        (
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }

    /// Whether the panel-local point is inside (edges inclusive).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    /// This rectangle grown by `margin` on every side (hit-test generosity).
    pub fn expanded(&self, margin: f32) -> Rect {
        Rect::new(self.min_x - margin, self.min_y - margin, self.max_x + margin, self.max_y + margin)
    }
}

/// Rectangle of the menu bar below the panel, in panel-local coordinates.
///
/// The bar is centred under the panel, [`BAR_GAP`] below its bottom edge,
/// with the fixed toolbar size from [`UiSizes`] — not the panel's width.
/// Items are evenly spaced across the bar.
pub fn bar_rect(panel_width: f32, panel_height: f32, sizes: UiSizes) -> Rect {
    let _ = panel_width;
    let half_w = sizes.bar_w.abs() * 0.5;
    let bottom = -panel_height.abs() * 0.5;
    Rect::new(
        -half_w,
        bottom - BAR_GAP - sizes.bar_h.abs(),
        half_w,
        bottom - BAR_GAP,
    )
}

/// Zone that reveals the menu bar. It includes the bar, a margin around
/// it, and a strip of the desktop just above the bar.
pub fn bar_reveal_rect(panel_width: f32, panel_height: f32, sizes: UiSizes) -> Rect {
    let bar = bar_rect(panel_width, panel_height, sizes);
    Rect::new(
        bar.min_x - CHROME_REVEAL_M,
        bar.min_y - CHROME_REVEAL_M,
        bar.max_x + CHROME_REVEAL_M,
        bar.max_y + CHROME_ONTO_PANEL_M,
    )
}

/// Rectangle of a single menu-bar item (`index` in `0..6` wraps).
pub fn bar_item_rect(panel_width: f32, panel_height: f32, sizes: UiSizes, index: usize) -> Rect {
    let bar = bar_rect(panel_width, panel_height, sizes);
    let count = MenuItem::ALL.len() as f32;
    let item_w = bar.width() / count;
    let i = (index % MenuItem::ALL.len()) as f32;
    Rect::new(
        bar.min_x + i * item_w,
        bar.min_y,
        bar.min_x + (i + 1.0) * item_w,
        bar.max_y,
    )
}

/// Rectangle of the settings sheet, in panel-local coordinates.
///
/// The sheet anchors its top edge to the top edge of the desktop quad
/// (`+panel_height * 0.5`) and slides down over the quad, matching the
/// SteamVR scene. Its dimensions stay proportional to `sizes` while never
/// spilling past the bottom of the quad into the menu bar below.
pub fn settings_rect(panel_width: f32, panel_height: f32, sizes: UiSizes) -> Rect {
    let pw = panel_width.abs();
    let ph = panel_height.abs();
    let mut w = sizes.settings_w.abs();
    let mut h = sizes.settings_h.abs();
    let max_h = (ph * 0.94).max(0.05);
    if h > max_h && h > 1e-6 {
        let scale = max_h / h;
        h *= scale;
        w *= scale;
    }
    let max_w = (pw * 0.94).max(0.05);
    if pw > 1e-6 && w > max_w && w > 1e-6 {
        let scale = max_w / w;
        w *= scale;
        h *= scale;
    }
    let half_w = w * 0.5;
    let top = ph * 0.5;
    Rect::new(-half_w, top - h, half_w, top)
}

/// Rectangle of the layout-icon row, centred just above the panel.
pub fn icon_strip_rect(panel_height: f32, sizes: UiSizes) -> Rect {
    let half_w = sizes.icon_w.abs() * 0.5;
    let top = panel_height.abs() * 0.5;
    Rect::new(-half_w, top + ICON_GAP, half_w, top + ICON_GAP + sizes.icon_h.abs())
}

/// Zone that reveals the layout icons. It includes the icon row, a margin
/// around it, and a strip of the desktop just under the icons.
pub fn icon_reveal_rect(panel_height: f32, sizes: UiSizes) -> Rect {
    let strip = icon_strip_rect(panel_height, sizes);
    Rect::new(
        strip.min_x - CHROME_REVEAL_M,
        strip.min_y - CHROME_ONTO_PANEL_M,
        strip.max_x + CHROME_REVEAL_M,
        strip.max_y + CHROME_REVEAL_M,
    )
}

/// One icon cell in [`icon_strip_rect`].
pub fn icon_cell_rect(panel_height: f32, sizes: UiSizes, index: usize) -> Rect {
    let strip = icon_strip_rect(panel_height, sizes);
    let count = LayoutTool::ALL.len() as f32;
    let cell_w = strip.width() / count;
    let i = (index % LayoutTool::ALL.len()) as f32;
    Rect::new(strip.min_x + i * cell_w, strip.min_y, strip.min_x + (i + 1.0) * cell_w, strip.max_y)
}

/// Layout tool under a panel-local point, if the point is on the icon row.
///
/// The strip does not grow downward onto the panel, so the settings sheet
/// keeps its own top row.
pub fn icon_hit(local_x: f32, local_y: f32, panel_height: f32, sizes: UiSizes) -> Option<LayoutTool> {
    if !local_x.is_finite() || !local_y.is_finite() || panel_height <= 0.0 {
        return None;
    }
    let strip = icon_strip_rect(panel_height, sizes);
    let accept = Rect::new(
        strip.min_x - HIT_MARGIN,
        strip.min_y,
        strip.max_x + HIT_MARGIN,
        strip.max_y + HIT_MARGIN,
    );
    if !accept.contains(local_x, local_y) {
        return None;
    }
    let count = LayoutTool::ALL.len();
    let cell_w = strip.width() / count as f32;
    let x = local_x.clamp(strip.min_x, strip.max_x - cell_w * 0.001);
    let index = (((x - strip.min_x).max(0.0)) / cell_w) as usize;
    Some(LayoutTool::from_index(index.min(count - 1)))
}

/// Rectangle of a single settings row (`index` into [`SettingsRow::SHEET`] wraps).
pub fn settings_row_rect(panel_width: f32, panel_height: f32, sizes: UiSizes, index: usize) -> Rect {
    let panel = settings_rect(panel_width, panel_height, sizes);
    let band = crate::ux::sheet_layout::row_band(SettingsRow::from_sheet(index));
    let per_dp = panel.height() / crate::ux::sheet_layout::SHEET_DP_H;
    // Bands are measured down from the top edge.
    Rect::new(panel.min_x, panel.max_y - band.bottom() * per_dp, panel.max_x, panel.max_y - band.top * per_dp)
}

/// Slider value position for a point `frac` across the sheet while a drag
/// owns `row`: along the track for sliders, the raw fraction for the
/// segmented Game look control.
pub fn drag_position(row: SettingsRow, frac: f32) -> f32 {
    if row == SettingsRow::GameLook {
        frac.clamp(0.0, 1.0)
    } else {
        crate::ux::sheet_layout::track_position_clamped(frac)
    }
}

/// Position a press at `frac` reports for `row`, or `None` when the press
/// is beside the control and only selects the row.
fn press_position(row: SettingsRow, frac: f32) -> Option<f32> {
    match row {
        SettingsRow::GameLook => segment_at(frac).map(|_| frac),
        row if row.is_slider() => crate::ux::sheet_layout::track_position(frac, 0.03),
        _ => None,
    }
}

/// Result of hit-testing a panel-local point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    /// A menu-bar item.
    Bar {
        /// Index into [`MenuItem::ALL`].
        index: usize,
        /// The item hit.
        item: MenuItem,
    },
    /// A settings-panel row.
    Settings {
        /// Index into [`SettingsRow::ALL`].
        index: usize,
        /// The row hit.
        row: SettingsRow,
        /// For slider rows: position along the drawn track, `0.0` at its
        /// left end ..= `1.0` at its right end. Game look reports the
        /// fraction across the sheet for [`segment_at`]. `None` for button
        /// rows and for presses beside the control.
        slider_pos: Option<f32>,
    },
}

impl Hit {
    /// Index of the hit item/row within its list.
    pub fn index(&self) -> usize {
        match *self {
            Hit::Bar { index, .. } => index,
            Hit::Settings { index, .. } => index,
        }
    }

    /// Normalized slider position for slider-row hits, else `None`.
    pub fn slider_pos(&self) -> Option<f32> {
        match *self {
            Hit::Settings { slider_pos, .. } => slider_pos,
            Hit::Bar { .. } => None,
        }
    }
}

/// Hit-tests a panel-local point (`x` right, `y` up, origin at panel
/// centre; sizes in metres).
///
/// The settings panel (when `settings_open`) is tested first and wins over
/// the bar; the menu bar is always present below the panel. Returns `None`
/// for points outside both regions (including non-finite coordinates).
pub fn hit_test(
    local_x: f32,
    local_y: f32,
    panel_w: f32,
    panel_h: f32,
    settings_open: bool,
    sizes: UiSizes,
) -> Option<Hit> {
    if !local_x.is_finite() || !local_y.is_finite() || panel_w <= 0.0 || panel_h <= 0.0 {
        return None;
    }

    if settings_open {
        let panel = settings_rect(panel_w, panel_h, sizes);
        if panel.expanded(HIT_MARGIN).contains(local_x, local_y) {
            // Clamp into the drawn region: the nearest row/item wins when
            // the ray lands in the margin or between two rows.
            let x = local_x.clamp(panel.min_x, panel.max_x);
            let y = local_y.clamp(panel.min_y, panel.max_y);
            let layout = crate::ux::sheet_layout::SHEET_DP_H;
            let from_top = (panel.max_y - y).max(0.0) / panel.height() * layout;
            let row = crate::ux::sheet_layout::nearest_row(from_top);
            let index = row.sheet_index().unwrap_or(0);
            let slider_pos = press_position(row, ((x - panel.min_x) / panel.width()).clamp(0.0, 1.0));
            return Some(Hit::Settings {
                index,
                row,
                slider_pos,
            });
        }
    }

    let bar = bar_rect(panel_w, panel_h, sizes);
    if bar.expanded(HIT_MARGIN).contains(local_x, local_y) {
        let count = MenuItem::ALL.len();
        let item_w = bar.width() / count as f32;
        let x = local_x.clamp(bar.min_x, bar.max_x);
        let index = (((x - bar.min_x).max(0.0)) / item_w) as usize;
        let index = index.min(count - 1);
        return Some(Hit::Bar {
            index,
            item: MenuItem::from_index(index),
        });
    }

    None
}

// ---------------------------------------------------------------------------
// Interactive model
// ---------------------------------------------------------------------------

/// State of the menu bar + settings panel.
///
/// The bar is conceptually always visible ([`UiModel::bar_visible`] always
/// returns `true`); the settings panel is toggled with
/// [`UiModel::settings_open`]. Selection is tracked per-list: `selected`
/// is the bar index when the panel is closed and the row index when open
/// (see [`UiModel::selected_item`] / [`UiModel::selected_row`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiModel {
    /// Whether the settings panel is open.
    pub settings_open: bool,
    /// Whether the menu bar is shown. Hidden at launch (A3): a single
    /// press of the right Menu button toggles it. Ruling on the old
    /// double-tap ambiguity: the Menu button does ONLY this toggle;
    /// Launch/Return VR lives solely on the menu bar's Launch item, so
    /// no tap-timing window can ever fire the wrong action.
    pub menu_visible: bool,
    /// Selected index in the active list (bar when closed, rows when open).
    pub selected: usize,
    /// Last hovered hit, if any (drives highlight + hover haptics).
    pub hovered: Option<Hit>,
    /// Trigger held while `hovered` is set; draws the pressed layer on it.
    pub pressed: bool,
    /// Live screen-layout values edited by the sliders.
    pub screen: ScreenAdjust,
    /// The host reports a fullscreen game in front; marks the Auto segment.
    pub game_detected: bool,
    /// Material 3 light color theme (`false` = dark default, `true` = light).
    pub light_mode: bool,
    /// Host "Start with Windows", once a stats reply has named it.
    pub start_with_windows: bool,
    /// Host "Show frame rate", once a stats reply has named it.
    pub show_frame_rate: bool,
}

impl Default for UiModel {
    fn default() -> Self {
        Self {
            settings_open: false,
            menu_visible: false,
            selected: 0,
            hovered: None,
            pressed: false,
            screen: ScreenAdjust::default(),
            game_detected: false,
            light_mode: false,
            start_with_windows: false,
            show_frame_rate: false,
        }
    }
}

/// Backwards-friendly alias: the menu model *is* the UI model.
pub type MenuModel = UiModel;

impl UiModel {
    /// Creates a model with the bar visible, settings closed, first item
    /// selected and the default screen layout.
    pub fn new() -> Self {
        Self::default()
    }

    /// The menu bar is shown only after the Menu button toggles it on;
    /// while hidden, nothing of it is submitted (A3).
    pub fn bar_visible(&self) -> bool {
        self.menu_visible
    }

    /// Toggle the menu bar (single Menu press). Hiding the bar also
    /// closes the settings panel, which is reached through the bar.
    pub fn toggle_menu(&mut self) -> bool {
        self.menu_visible = !self.menu_visible;
        if !self.menu_visible {
            self.settings_open = false;
        }
        self.menu_visible
    }

    /// Show the menu bar without toggling (internal transitions).
    pub fn show_menu(&mut self) {
        self.menu_visible = true;
    }

    /// Number of selectable entries in the active list.
    pub fn selection_count(&self) -> usize {
        if self.settings_open {
            SettingsRow::SHEET.len()
        } else {
            MenuItem::ALL.len()
        }
    }

    /// Currently selected menu-bar item.
    pub fn selected_item(&self) -> MenuItem {
        MenuItem::from_index(self.selected)
    }

    /// Currently selected settings row.
    pub fn selected_row(&self) -> SettingsRow {
        SettingsRow::from_sheet(self.selected)
    }

    /// Hovers the entry at `index` in the active list (wraps). Equivalent
    /// to moving the selection with the aim ray.
    pub fn hover(&mut self, index: usize) {
        self.selected = index % self.selection_count().max(1);
    }

    /// Hovers an explicit hit-test result (or clears hover with `None`).
    /// Slider-row hits also move the selection but do *not* change the
    /// slider value; call [`UiModel::apply_slider_hit`] for drag-to-set.
    /// Returns `true` if the hovered target changed.
    pub fn hover_hit(&mut self, hit: Option<Hit>) -> bool {
        let changed = self.hovered != hit;
        self.hovered = hit;
        if let Some(hit) = hit {
            match hit {
                Hit::Bar { index, .. } if !self.settings_open => self.selected = index,
                Hit::Settings { index, .. } if self.settings_open => self.selected = index,
                _ => {}
            }
        }
        changed
    }

    /// Moves the selection by `delta` entries, wrapping around both ends
    /// of the active list. Returns the new selected index.
    pub fn move_selection(&mut self, delta: i32) -> usize {
        let count = self.selection_count() as i32;
        if count <= 0 {
            self.selected = 0;
            return 0;
        }
        let next = (self.selected as i32 + delta).rem_euclid(count);
        self.selected = next as usize;
        self.selected
    }

    /// Opens the settings panel (selection moves to the first row).
    pub fn open_settings(&mut self) {
        if !self.settings_open {
            self.settings_open = true;
            self.menu_visible = true;
            self.selected = 0;
        }
    }

    /// Toggle the settings panel (single B / Menu press, matching SteamVR mode).
    pub fn toggle_settings(&mut self) -> bool {
        if self.settings_open {
            self.close_settings();
            false
        } else {
            self.open_settings();
            true
        }
    }

    /// Closes the settings panel (selection moves to the first bar item).
    pub fn close_settings(&mut self) {
        if self.settings_open {
            self.settings_open = false;
            self.menu_visible = false;
            self.selected = MenuItem::Settings.index();
        }
    }

    /// Activates the current selection and returns the action to perform.
    ///
    /// Internal transitions applied immediately: Settings opens the panel,
    /// Back closes it, Reset Layout restores [`ScreenAdjust::default`].
    /// Slider rows return [`UiAction::None`] on a plain click; use
    /// [`UiModel::adjust`] / [`UiModel::apply_slider_hit`] to change them.
    pub fn activate(&mut self) -> UiAction {
        if self.settings_open {
            match self.selected_row() {
                SettingsRow::StreamStats => UiAction::ToggleStats,
                SettingsRow::LightMode => {
                    self.light_mode = !self.light_mode;
                    UiAction::SetLightMode(self.light_mode)
                }
                SettingsRow::StartWithWindows => {
                    self.start_with_windows = !self.start_with_windows;
                    UiAction::SetStartWithWindows(self.start_with_windows)
                }
                SettingsRow::ShowFrameRate => {
                    self.show_frame_rate = !self.show_frame_rate;
                    UiAction::SetShowFrameRate(self.show_frame_rate)
                }
                SettingsRow::ResetLayout => {
                    self.screen = ScreenAdjust::default();
                    UiAction::ResetLayout
                }
                SettingsRow::Back => {
                    self.close_settings();
                    UiAction::ToggleSettings
                }
                row if row.is_slider() => UiAction::None,
                _ => UiAction::None,
            }
        } else {
            self.activate_bar_item(self.selected_item().index())
        }
    }

    /// Activates a menu-bar item directly, by index — the bar stays
    /// clickable while the settings panel is open, where the shared
    /// `selected` index belongs to the settings rows. The Settings item
    /// toggles the panel from either state.
    pub fn activate_bar_item(&mut self, index: usize) -> UiAction {
        match MenuItem::from_index(index) {
            MenuItem::Recenter => UiAction::Recenter,
            MenuItem::Settings => {
                if self.settings_open {
                    self.close_settings();
                } else {
                    self.open_settings();
                }
                UiAction::ToggleSettings
            }
            MenuItem::Keyboard => UiAction::ToggleKeyboard,
            MenuItem::LaunchSteamVr => UiAction::LaunchSteamVr,
            MenuItem::Quality => UiAction::CyclePreset,
            MenuItem::Stats => UiAction::ToggleStats,
        }
    }

    /// Adjusts the selected slider row by `delta` (per-row scaling, see
    /// [`ScreenAdjust::apply`]) and returns the resulting action.
    ///
    /// Returns [`UiAction::None`] when the panel is closed, a button row
    /// is selected, or the value did not move (already clamped / zero
    /// delta) — the returned `AdjustSetting` always carries the new
    /// absolute `value` when a slider did move.
    pub fn adjust(&mut self, delta: f32) -> UiAction {
        if !self.settings_open {
            return UiAction::None;
        }
        let row = self.selected_row();
        match self.screen.apply(row, delta) {
            Some((actual, value)) if actual != 0.0 => UiAction::AdjustSetting {
                row,
                delta: actual,
                value,
            },
            _ => UiAction::None,
        }
    }

    /// Applies a hit-test result as a slider drag: if `hit` is a slider
    /// row with a position, the row is set from that normalized position
    /// and the change is returned as [`UiAction::AdjustSetting`].
    /// Otherwise behaves like a hover update and returns
    /// [`UiAction::None`].
    pub fn apply_slider_hit(&mut self, hit: Hit) -> UiAction {
        self.hover_hit(Some(hit));
        if let Hit::Settings {
            row,
            slider_pos: Some(pos),
            ..
        } = hit
        {
            if self.settings_open {
                let old = self.screen.value_for(row).unwrap_or(0.0);
                if let Some(value) = self.screen.set_normalized(row, pos) {
                    return UiAction::AdjustSetting {
                        row,
                        delta: value - old,
                        value,
                    };
                }
            }
        }
        UiAction::None
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // Panel used across the geometry tests: 1.6 m wide, 0.9 m tall.
    const W: f32 = 1.6;
    const H: f32 = 0.9;
    // Toolbar/panel sizes at the default viewing distance.
    const SIZES: UiSizes = UiSizes { bar_w: 0.9, bar_h: 0.11, settings_w: 1.1, settings_h: 0.56, icon_w: 1.5, icon_h: 0.22 };

    fn bar_item_center(index: usize) -> (f32, f32) {
        bar_item_rect(W, H, SIZES, index).center()
    }

    fn row_center(index: usize) -> (f32, f32) {
        settings_row_rect(W, H, SIZES, index).center()
    }

    /// Panel-local x of the point `t` along the drawn slider track.
    fn track_x(t: f32) -> f32 {
        let (left, right) = crate::ux::sheet_layout::TRACK_SPAN;
        (left + t * (right - left) - 0.5) * SIZES.settings_w
    }

    #[test]
    fn labels_cover_every_entry() {
        assert_eq!(MenuItem::LaunchSteamVr.label(), "Launch SteamVR");
        for item in MenuItem::ALL {
            assert!(!item.label().is_empty());
            assert_eq!(MenuItem::from_index(item.index()), item);
        }
        for row in SettingsRow::ALL {
            assert!(!row.label().is_empty());
            assert_eq!(SettingsRow::from_index(row.index()), row);
        }
        for (index, tool) in LayoutTool::ALL.iter().enumerate() {
            assert!(!tool.label().is_empty());
            assert_eq!(LayoutTool::from_index(index), *tool);
        }
        assert!(SettingsRow::SHEET.iter().all(|row| row.sheet_index().is_some()));
        assert_eq!(SettingsRow::SHEET.len(), SettingsRow::ALL.len());
        assert!(SettingsRow::Size.is_slider());
        assert!(!SettingsRow::Back.is_slider());
        assert!(!SettingsRow::ResetLayout.is_slider());
    }

    #[test]
    fn bar_rect_is_below_panel() {
        let bar = bar_rect(W, H, SIZES);
        assert!(bar.max_y <= -H / 2.0, "bar must hang below the panel: {bar:?}");
        assert!((bar.height() - SIZES.bar_h).abs() < 1e-6);
        // A compact centred toolbar, never the desktop panel's width.
        assert!((bar.width() - SIZES.bar_w).abs() < 1e-6);
        assert!(bar.width() < W, "bar must not span the panel: {bar:?}");
        assert!((bar.center().0).abs() < 1e-6, "bar is centred: {bar:?}");
        assert!((bar.min_y - (-H / 2.0 - BAR_GAP - SIZES.bar_h)).abs() < 1e-6);
        assert!((bar.max_y - (-H / 2.0 - BAR_GAP)).abs() < 1e-6);
    }

    #[test]
    fn hit_each_bar_item_center() {
        for (index, item) in MenuItem::ALL.iter().enumerate() {
            let (x, y) = bar_item_center(index);
            let hit = hit_test(x, y, W, H, false, SIZES);
            assert_eq!(
                hit,
                Some(Hit::Bar {
                    index,
                    item: *item
                }),
                "item {index} at ({x}, {y})"
            );
        }
        // Bar is still hittable while settings are open (panel has priority
        // only where it overlaps, and it does not overlap the bar).
        let (x, y) = bar_item_center(0);
        assert_eq!(
            hit_test(x, y, W, H, true, SIZES),
            Some(Hit::Bar {
                index: 0,
                item: MenuItem::Recenter
            })
        );
    }

    #[test]
    fn hit_miss_outside_bar_and_panel() {
        // Panel centre is neither bar nor (closed) settings.
        assert_eq!(hit_test(0.0, 0.0, W, H, false, SIZES), None);
        // Far outside everything.
        assert_eq!(hit_test(10.0, 10.0, W, H, false, SIZES), None);
        assert_eq!(hit_test(0.0, -10.0, W, H, true, SIZES), None);
        // Just above the bar (inside the panel, settings closed).
        let bar = bar_rect(W, H, SIZES);
        assert_eq!(hit_test(0.0, bar.max_y + 0.05, W, H, false, SIZES), None);
        // Just below the bar.
        assert_eq!(hit_test(0.0, bar.min_y - 0.05, W, H, false, SIZES), None);
        // Beside the bar.
        assert_eq!(hit_test(bar.max_x + 0.05, bar.center().1, W, H, false, SIZES), None);
        // Degenerate input never hits.
        assert_eq!(hit_test(f32::NAN, 0.0, W, H, false, SIZES), None);
        assert_eq!(hit_test(0.0, 0.0, 0.0, H, false, SIZES), None);
    }

    #[test]
    fn hit_margin_snaps_to_the_nearest_item() {
        // Just outside the drawn bar, and right on an item boundary: the
        // nearest item still wins instead of a pixel-perfect miss.
        let bar = bar_rect(W, H, SIZES);
        let hit = hit_test(bar.min_x - 0.02, bar.center().1, W, H, false, SIZES);
        assert_eq!(hit, Some(Hit::Bar { index: 0, item: MenuItem::Recenter }));
        let hit = hit_test(bar.max_x + 0.02, bar.center().1, W, H, false, SIZES);
        assert_eq!(hit.map(|h| h.index()), Some(MenuItem::ALL.len() - 1));
        // Clearly outside the margin is still a miss.
        assert_eq!(hit_test(bar.max_x + 0.2, bar.center().1, W, H, false, SIZES), None);
    }

    #[test]
    fn chrome_appears_only_when_the_laser_enters_its_area() {
        let panel_h = 2.0;
        let bar = bar_rect(3.0, panel_h, SIZES);
        let reveal = bar_reveal_rect(3.0, panel_h, SIZES);
        assert!(reveal.contains(0.0, bar.center().1));
        assert!(!reveal.contains(0.0, 0.0), "the middle of the desktop is not the bar");
        let bottom = -panel_h * 0.5;
        assert!(reveal.contains(0.0, bottom + 0.04));
        let icons = icon_reveal_rect(panel_h, SIZES);
        let strip = icon_strip_rect(panel_h, SIZES);
        assert!(icons.contains(strip.center().0, strip.center().1));
        assert!(!icons.contains(0.0, 0.0));
        assert!(icons.contains(0.0, panel_h * 0.5 - 0.04));
        assert_eq!(fade_step(0.0, 1.0, 0.0), 0.0);
        assert!((fade_step(0.0, 1.0, 0.18) - 1.0).abs() < 1e-4);
        let mid = fade_step(0.0, 1.0, 0.09);
        assert!(mid > 0.4 && mid < 0.6, "half step {mid}");
        assert_eq!(fade_step(1.0, 0.0, 0.0), 1.0);
    }

    #[test]
    fn menu_is_hidden_until_toggled_and_hiding_closes_settings() {
        // A3: nothing of the bar exists at launch; one Menu press shows
        // it, the next hides it (and any settings it had opened).
        let mut model = UiModel::new();
        assert!(!model.bar_visible());
        assert!(model.toggle_menu());
        assert!(model.bar_visible());
        model.open_settings();
        assert!(model.settings_open);
        assert!(!model.toggle_menu());
        assert!(!model.bar_visible());
        assert!(!model.settings_open, "hiding the bar closes its settings");
    }

    #[test]
    fn toggle_settings_opens_and_closes_settings_and_bar() {
        let mut model = UiModel::new();
        assert!(!model.settings_open);
        assert!(model.toggle_settings());
        assert!(model.settings_open);
        assert!(model.bar_visible());
        assert!(!model.toggle_settings());
        assert!(!model.settings_open);
        assert!(!model.bar_visible());
    }

    #[test]
    fn settings_slide_is_200ms_ease_out() {
        assert_eq!(slide_progress(0.0), 0.0);
        assert_eq!(slide_progress(SETTINGS_SLIDE_MS), 1.0);
        assert_eq!(slide_progress(10_000.0), 1.0);
        let mid = slide_progress(SETTINGS_SLIDE_MS / 2.0);
        assert!(mid > 0.5 && mid < 1.0, "ease-out front-loads motion: {mid}");
        // The sheet starts a full sheet-height above its top-edge resting place.
        assert_eq!(slide_offset_m(0.0, 0.55), 0.55);
        assert_eq!(slide_offset_m(1.0, 0.55), 0.0);
        // Resting sheet anchors its top edge to the top of the quad and stays clear of bar and icons.
        let sheet = settings_rect(W, H, SIZES);
        let bar = bar_rect(W, H, SIZES);
        assert!((sheet.max_y - H * 0.5).abs() < 1e-6, "sheet top anchors to quad top: {sheet:?}");
        assert!(sheet.min_y > bar.max_y, "sheet stays clear of menu bar below: {sheet:?} vs {bar:?}");
        // Wide 21:9 panel still keeps the sheet inside the quad without stretching its aspect ratio.
        let wide_sizes = crate::ux::ui_sizes(2.1);
        let wide_sheet = settings_rect(3.52, 1.47, wide_sizes);
        let wide_bar = bar_rect(3.52, 1.47, wide_sizes);
        assert!((wide_sheet.max_y - 1.47 * 0.5).abs() < 1e-5);
        assert!(wide_sheet.min_y > wide_bar.max_y, "wide sheet clears menu bar");
        assert!(
            ((wide_sheet.width() / wide_sheet.height()) - (wide_sizes.settings_w / wide_sizes.settings_h)).abs() < 1e-4,
            "aspect ratio stays exact"
        );
    }

    #[test]
    fn light_mode_row_toggles_and_returns_action() {
        let mut model = UiModel::new();
        model.open_settings();
        model.hover(SettingsRow::LightMode.sheet_index().unwrap());
        assert!(!model.light_mode);
        assert_eq!(model.activate(), UiAction::SetLightMode(true));
        assert!(model.light_mode);
        assert_eq!(model.activate(), UiAction::SetLightMode(false));
        assert!(!model.light_mode);
    }

    #[test]
    fn bar_items_work_while_settings_are_open() {
        // Regression: the bar stays visible under the settings panel, but
        // activating it used the settings-row selection and fired the
        // wrong action (or nothing).
        let mut model = UiModel::new();
        model.open_settings();
        assert_eq!(model.activate_bar_item(MenuItem::Recenter.index()), UiAction::Recenter);
        assert!(model.settings_open, "recenter leaves the panel open");
        assert_eq!(model.activate_bar_item(MenuItem::Quality.index()), UiAction::CyclePreset);
        // The Settings bar item closes the panel it opened.
        assert_eq!(model.activate_bar_item(MenuItem::Settings.index()), UiAction::ToggleSettings);
        assert!(!model.settings_open);
        assert_eq!(model.activate_bar_item(MenuItem::Settings.index()), UiAction::ToggleSettings);
        assert!(model.settings_open);
    }

    #[test]
    fn settings_rows_hit_only_when_open() {
        for (index, row) in SettingsRow::SHEET.iter().enumerate() {
            let (x, y) = row_center(index);
            // Closed: the same point is a miss.
            assert_eq!(hit_test(x, y, W, H, false, SIZES), None, "row {index} closed");
            // Open: the row is hit, sliders report a position.
            let hit = hit_test(x, y, W, H, true, SIZES).expect("row hit");
            match hit {
                Hit::Settings {
                    index: got,
                    row: got_row,
                    slider_pos,
                } => {
                    assert_eq!(got, index);
                    assert_eq!(got_row, *row);
                    if row.is_slider() {
                        let pos = slider_pos.expect("slider pos");
                        let want = if *row == SettingsRow::GameLook { 0.5 } else { crate::ux::sheet_layout::track_position_clamped(0.5) };
                        assert!((pos - want).abs() < 0.01, "centre hit {want}, got {pos}");
                    } else {
                        assert_eq!(slider_pos, None);
                    }
                }
                other => panic!("expected settings hit, got {other:?}"),
            }
        }
        // Slider position tracks x along the drawn track; the label beside it
        // reports no position, so a press there only selects the row.
        let (_, y) = row_center(SettingsRow::Sharpen.sheet_index().unwrap());
        let left = hit_test(track_x(0.02), y, W, H, true, SIZES).unwrap();
        let right = hit_test(track_x(0.98), y, W, H, true, SIZES).unwrap();
        assert!(left.slider_pos().unwrap() < 0.1);
        assert!(right.slider_pos().unwrap() > 0.9);
        let label = hit_test(-SIZES.settings_w / 2.0 + 0.01, y, W, H, true, SIZES).unwrap();
        assert_eq!(label.slider_pos(), None);
    }

    #[test]
    fn selection_wraps() {
        let mut model = UiModel::new();
        assert_eq!(model.selected_item(), MenuItem::Recenter);
        model.move_selection(-1);
        assert_eq!(model.selected_item(), MenuItem::Stats, "wraps to last");
        model.move_selection(1);
        assert_eq!(model.selected_item(), MenuItem::Recenter, "wraps to first");
        model.move_selection(6);
        assert_eq!(model.selected_item(), MenuItem::Recenter, "full lap");
        model.hover(3);
        assert_eq!(model.selected_item(), MenuItem::LaunchSteamVr);
        model.hover(99);
        assert_eq!(model.selected, 99 % MenuItem::ALL.len());

        // In settings, selection wraps over the rows instead.
        model.open_settings();
        assert_eq!(model.selected_row(), SettingsRow::Size);
        model.move_selection(-1);
        assert_eq!(model.selected_row(), SettingsRow::Back);
        model.move_selection(1);
        assert_eq!(model.selected_row(), SettingsRow::Size);
    }

    #[test]
    fn activate_returns_right_actions() {
        let mut model = UiModel::new();
        model.show_menu();
        assert!(model.bar_visible());
        let expected = [
            (MenuItem::Recenter, UiAction::Recenter),
            (MenuItem::Keyboard, UiAction::ToggleKeyboard),
            (MenuItem::LaunchSteamVr, UiAction::LaunchSteamVr),
            (MenuItem::Quality, UiAction::CyclePreset),
            (MenuItem::Stats, UiAction::ToggleStats),
        ];
        for (item, action) in expected {
            model.hover(item.index());
            assert_eq!(model.activate(), action, "{item:?}");
            assert!(!model.settings_open);
        }

        // Settings opens the panel; Back closes it again.
        model.hover(MenuItem::Settings.index());
        assert_eq!(model.activate(), UiAction::ToggleSettings);
        assert!(model.settings_open);
        model.hover(SettingsRow::Back.sheet_index().unwrap());
        assert_eq!(model.activate(), UiAction::ToggleSettings);
        assert!(!model.settings_open);

        // Reset Layout restores defaults and reports the reset.
        model.open_settings();
        model.screen.width_deg = 120.0;
        model.screen.curve = 0.9;
        model.hover(SettingsRow::ResetLayout.sheet_index().unwrap());
        assert_eq!(model.activate(), UiAction::ResetLayout);
        assert_eq!(model.screen, ScreenAdjust::default());
        assert!(model.settings_open, "reset does not close the panel");

        // Plain click on a slider row is a no-op.
        model.hover(SettingsRow::Quality.sheet_index().unwrap());
        assert_eq!(model.activate(), UiAction::None);
    }

    #[test]
    fn slider_adjust_applies_and_clamps() {
        let mut model = UiModel::new();
        // Closed panel: adjust does nothing.
        assert_eq!(model.adjust(1.0), UiAction::None);
        assert_eq!(model.screen, ScreenAdjust::default());

        model.open_settings();

        // Sharpen is on the sheet: 0.45 + 0.5, then clamps at 1.0 and 0.0.
        model.hover(SettingsRow::Sharpen.sheet_index().unwrap());
        match model.adjust(0.5) {
            UiAction::AdjustSetting { row, delta, value } => {
                assert_eq!(row, SettingsRow::Sharpen);
                assert!((value - 0.95).abs() < 1e-6, "{value}");
                assert!((delta - 0.5).abs() < 1e-6, "{delta}");
            }
            other => panic!("expected AdjustSetting, got {other:?}"),
        }
        assert!((model.screen.sharpen - 0.95).abs() < 1e-6);
        match model.adjust(10.0) {
            UiAction::AdjustSetting { value, .. } => assert_eq!(value, SHARPEN_MAX),
            other => panic!("expected AdjustSetting, got {other:?}"),
        }
        assert_eq!(model.screen.sharpen, 1.0);
        // Already at the clamp: no movement, no action.
        assert_eq!(model.adjust(1.0), UiAction::None);
        match model.adjust(-10.0) {
            UiAction::AdjustSetting { value, .. } => assert_eq!(value, SHARPEN_MIN),
            other => panic!("expected AdjustSetting, got {other:?}"),
        }

        // Size stays on the sheet. The value scale still clamps through the model.
        match model.screen.apply(SettingsRow::Size, 1.0) {
            Some((_, value)) => assert_eq!(value, 110.0, "80 + 1.0 * 30deg scale"),
            None => panic!("size is a slider"),
        }
        model.screen.set_value(SettingsRow::Size, 10_000.0);
        assert_eq!(model.screen.width_deg, WIDTH_DEG_MAX);
        model.screen.set_value(SettingsRow::Distance, -5.0);
        assert_eq!(model.screen.distance, DISTANCE_MIN);
        model.screen.set_value(SettingsRow::Tilt, 999.0);
        assert_eq!(model.screen.tilt, TILT_MAX);
        model.screen.set_value(SettingsRow::Height, -999.0);
        assert_eq!(model.screen.height, HEIGHT_MIN);

        // Button rows never adjust.
        model.hover(SettingsRow::Back.sheet_index().unwrap());
        assert_eq!(model.adjust(1.0), UiAction::None);
    }

    #[test]
    fn slider_normalized_positions_round_trip() {
        let mut screen = ScreenAdjust::default();
        for row in SettingsRow::ALL {
            if !row.is_slider() {
                assert_eq!(screen.value_for(row), None);
                assert_eq!(screen.set_normalized(row, 0.5), None);
                continue;
            }
            if row == SettingsRow::GameLook {
                let (left, right) = SEGMENT_SPAN;
                let third = (right - left) / 3.0;
                assert_eq!(screen.set_normalized(row, left + third * 0.5), Some(0.0));
                assert_eq!(screen.set_normalized(row, left + third * 1.5), Some(1.0));
                assert_eq!(screen.set_normalized(row, left + third * 2.5), Some(2.0));
                assert_eq!(screen.set_normalized(row, 1.0), Some(2.0));
                assert_eq!(screen.set_normalized(row, 0.2), None, "the label picks nothing");
                assert_eq!(screen.game_look, 2.0);
                continue;
            } else if row == SettingsRow::Quality {
                assert_eq!(screen.set_normalized(row, 0.25), Some(1.0));
            } else if row == SettingsRow::Codec {
                assert_eq!(screen.set_normalized(row, 0.6), Some(1.0));
            } else {
                let value = screen.set_normalized(row, 0.25).unwrap();
                let back = screen.normalized_for(row).unwrap();
                assert!((back - 0.25).abs() < 1e-5, "{row:?}: {value} -> {back}");
            }
            // Extremes land exactly on the range ends.
            screen.set_normalized(row, -1.0);
            assert_eq!(screen.normalized_for(row), Some(0.0));
            screen.set_normalized(row, 2.0);
            assert_eq!(screen.normalized_for(row), Some(1.0));
        }
    }

    #[test]
    fn apply_slider_hit_sets_value_from_position() {
        let mut model = UiModel::new();
        model.open_settings();
        let (_, y) = row_center(SettingsRow::Sharpen.sheet_index().unwrap());
        // Hit near the right end of the Sharpen track.
        let hit = hit_test(track_x(0.95), y, W, H, true, SIZES).unwrap();
        let before = model.screen.sharpen;
        match model.apply_slider_hit(hit) {
            UiAction::AdjustSetting { row, delta, value } => {
                assert_eq!(row, SettingsRow::Sharpen);
                assert!(value > before, "{value} should exceed {before}");
                assert!((delta - (value - before)).abs() < 1e-6);
                assert_eq!(model.screen.sharpen, value);
            }
            other => panic!("expected AdjustSetting, got {other:?}"),
        }
        // A bar hit through the same entry point only hovers.
        let (x, y) = bar_item_center(1);
        let hit = hit_test(x, y, W, H, true, SIZES).unwrap();
        assert_eq!(model.apply_slider_hit(hit), UiAction::None);
    }

    #[test]
    fn hover_hit_tracks_changes() {
        let mut model = UiModel::new();
        let (x, y) = bar_item_center(2);
        let hit = hit_test(x, y, W, H, false, SIZES);
        assert!(model.hover_hit(hit), "first hover is a change");
        assert!(!model.hover_hit(hit), "same hover again is not");
        assert_eq!(model.selected_item(), MenuItem::Keyboard);
        assert!(model.hover_hit(None), "clearing hover is a change");
        assert!(!model.hover_hit(None));
    }

    #[test]
    fn layout_icons_sit_above_the_panel() {
        let strip = icon_strip_rect(H, SIZES);
        let sheet = settings_rect(W, H, SIZES);
        assert!(strip.min_y >= H * 0.5, "icons start at the top edge of the panel");
        assert!(strip.min_y >= sheet.max_y, "icons clear the settings sheet");
        for (index, tool) in LayoutTool::ALL.iter().enumerate() {
            let (x, y) = icon_cell_rect(H, SIZES, index).center();
            assert_eq!(icon_hit(x, y, H, SIZES), Some(*tool));
            assert!(
                !matches!(hit_test(x, y, W, H, true, SIZES), Some(Hit::Settings { .. })),
                "icon {tool:?} must not be a sheet row"
            );
        }
        // A point on the sheet is not an icon.
        let (x, y) = row_center(0);
        assert_eq!(icon_hit(x, y, H, SIZES), None);
        assert!(matches!(
            hit_test(x, y, W, H, true, SIZES),
            Some(Hit::Settings { row: SettingsRow::Size, .. })
        ));
    }
}
