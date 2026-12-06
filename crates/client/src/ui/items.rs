//! Menu bar items, settings rows, layout tool icons, and UI actions.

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
    #[cfg(test)]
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
    #[cfg(test)]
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

    /// Position of this row in the panel.
    #[cfg(test)]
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

    /// Whether this row is adjusted with [`super::UiModel::adjust`] / a slider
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

/// What the client should do after a UI interaction. Returned by
/// [`super::UiModel::activate`] and [`super::UiModel::adjust`]; the model has
/// already applied its own internal state changes (opening/closing the panel,
/// updating [`super::UiModel::screen`]) before the action is returned.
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
    /// Sky-dome environment theme selection (`0..THEME_COUNT`).
    SetTheme(u8),
    /// Open or close the Themes sub-page inside the settings sheet.
    ToggleThemes(bool),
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
    /// Reset-layout button: [`super::UiModel::screen`] has been restored to
    /// defaults; the client should re-apply the placement.
    ResetLayout,
    /// Nothing to do (e.g. activating a slider row without a delta).
    None,
}
