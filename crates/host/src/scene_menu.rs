//! In-headset layout menu for the SteamVR scene.
//!
//! Pure model plus a CPU bitmap. No GPU and no OpenVR. The scene polls the
//! right controller and feeds a [`Sample`] in each frame.

mod math;
mod raster;
mod spec;
#[cfg(test)]
mod tests;

pub use math::{format_compact, slide_open};
pub use raster::{bar as bar_bitmap, bar_hint as bar_hint_bitmap, raster};
pub use spec::*;

use math::{
    finite_clamp, nudge_range, parse_f32, quality_label, scale_index, snap_scale, track_t,
    wrap_yaw, write_moved,
};
use raster::card_at;
use spec::{
    CURVE_STEP, DISTANCE_STEP, GAMMA_STEP, HEIGHT_STEP, ROW_COUNT, SHARPEN_STEP, TILT_STEP,
    WIDTH_STEP,
};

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
    pub game_look: crate::gamelook::GameLookMode,
    /// Fullscreen game detected on the streamed monitor; marks the Auto segment.
    pub game_detected: bool,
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
    /// Segment under the laser when hovering the Game look row.
    hovered_segment: Option<usize>,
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
            game_look: crate::gamelook::GameLookMode::Auto,
            game_detected: false,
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
            hovered_segment: None,
            themes_hovered: false,
            back_hovered: false,
        }
    }
}

impl SceneMenu {
    pub fn row(&self) -> Row {
        Row::ALL[self.selected.min(ROW_COUNT - 1)]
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
        if let Some(mode) = get("scene_game_look").and_then(crate::gamelook::GameLookMode::from_key) {
            self.game_look = mode;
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

    pub fn saved_pairs(&self) -> [(&'static str, String); 13] {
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
            ("scene_game_look", self.game_look.key().to_string()),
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

    pub fn sync_game_detected(&mut self, detected: bool) {
        if self.game_detected != detected {
            self.game_detected = detected;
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

    /// Game look segment index under SteamVR laser X pixel, or `None` on the label side.
    pub fn segment_at(x_px: f32) -> Option<usize> {
        if !x_px.is_finite() || x_px < 0.0 || x_px >= MENU_TEX_W as f32 {
            return None;
        }
        let frac = x_px / MENU_TEX_W as f32;
        let (left, right) = crate::scene_widgets::sheet_ui::SEGMENT_SPAN;
        if !(frac >= left) {
            return None;
        }
        let count = crate::gamelook::GameLookMode::ALL.len();
        let idx = ((frac - left) / (right - left) * count as f32).floor().max(0.0) as usize;
        Some(idx.min(count - 1))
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
            self.set_hover_state(under, None, false, back);
        } else {
            let themes = Self::themes_button_at(x_px, y_px);
            let under = if themes { None } else { Self::row_at(x_px, y_px) };
            let seg = match under.and_then(|idx| Row::ALL.get(idx).copied()) {
                Some(Row::GameLook) => Self::segment_at(x_px),
                _ => None,
            };
            self.set_hover_state(under, seg, themes, false);
        }
    }

    /// No laser is on the sheet.
    pub fn laser_away(&mut self) {
        self.set_hover_state(None, None, false, false);
    }

    fn set_hover_state(
        &mut self,
        hovered: Option<usize>,
        hovered_segment: Option<usize>,
        themes_hovered: bool,
        back_hovered: bool,
    ) {
        if self.hovered != hovered
            || self.hovered_segment != hovered_segment
            || self.themes_hovered != themes_hovered
            || self.back_hovered != back_hovered
        {
            self.hovered = hovered;
            self.hovered_segment = hovered_segment;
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
            Row::GameLook => {
                if let Some(seg) = Self::segment_at(x_px) {
                    let mode = crate::gamelook::GameLookMode::ALL[seg];
                    if self.game_look != mode {
                        self.game_look = mode;
                        update.values_changed = true;
                        self.touch();
                    }
                }
            }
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
            Row::GameLook | Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => {}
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
            Row::GameLook => {
                let modes = crate::gamelook::GameLookMode::ALL;
                let index = self.game_look.index();
                let next = if positive { (index + 1).min(modes.len() - 1) } else { index.saturating_sub(1) };
                let mode = modes[next];
                if self.game_look != mode {
                    self.game_look = mode;
                    update.values_changed = true;
                    self.touch();
                }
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
        Row::GameLook | Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => return None,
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
        Row::GameLook | Row::LightMode | Row::StartWithWindows | Row::ShowFrameRate | Row::ResetLayout | Row::Back => String::new(),
    }
}
