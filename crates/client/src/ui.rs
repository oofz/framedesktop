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

mod adjust;
mod items;
mod layout;
#[cfg(test)]
mod tests;

pub use adjust::*;
pub use items::*;
pub use layout::*;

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
    /// Sky-dome environment theme (`0` = Default dark, `1..THEME_COUNT` = shader themes).
    pub theme: u8,
    /// Whether the Themes sub-page is showing in place of Settings rows.
    pub themes_open: bool,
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
            theme: 0,
            themes_open: false,
            start_with_windows: false,
            show_frame_rate: false,
        }
    }
}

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
    #[cfg(test)]
    pub fn toggle_menu(&mut self) -> bool {
        self.menu_visible = !self.menu_visible;
        if !self.menu_visible {
            self.settings_open = false;
            self.themes_open = false;
        }
        self.menu_visible
    }

    /// Show the menu bar without toggling (internal transitions).
    #[cfg(test)]
    pub fn show_menu(&mut self) {
        self.menu_visible = true;
    }

    /// Number of selectable entries in the active list.
    #[cfg(test)]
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
    #[cfg(test)]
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
    #[cfg(test)]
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
            self.themes_open = false;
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
            self.themes_open = false;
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
