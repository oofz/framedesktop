//! Settings controls on the host window: layout, command ids, dark frame,
//! and the one app icon resource (window, taskbar, and tray all load it).

use std::sync::atomic::{AtomicBool, AtomicIsize};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::Win32::Foundation::RECT;

mod actions;
mod clipboard;
mod installoverlay;
mod layout;
mod linktext;
mod linkview;
pub(crate) mod m3;
mod menu;
mod paint;
mod paircode;
mod redraw;
#[cfg(test)]
mod redraw_tests;
#[cfg(test)]
pub(crate) mod snapshot;
mod sparkline;
pub(crate) mod startup;
mod widgets;
mod win32;

pub use actions::{on_command, refresh};
pub(crate) use actions::{codec_label, fill_choices};
pub use layout::{install, on_update_click, open_headset_app};
pub(crate) use layout::{apply_sheet_visibility, sync_update_footer, toggle_settings_sheet};
pub use paint::repaint;
pub(crate) use paint::{choice_blocked, choice_text, combo_item_text};
pub use win32::{background_brush, control_color, fail_box, load_icon};
pub(crate) use win32::{
    add_string, bits, brush, child, colors, combo, draw_lines, flat_theme, font_handle,
    install_material_font, px, rect, redraw_control, remember_fonts, resize_to_client,
    select_value, selection, set_text, type_font, ui_font, widget, DrawItem, DwmSetWindowAttribute,
    GetCapture, GetKeyState, InvalidateRect, MeasureItem, ReleaseCapture, SetCapture,
    SetWindowTheme,
};

/// Resource id of `assets/icon.ico` in host.rc. One icon for every surface.
pub const ICON_ID: u16 = 1;

pub const ID_STATUS: i32 = 201;
pub const ID_ENCODER: i32 = 202;
pub const ID_MONITOR: i32 = 203;
pub const ID_QUALITY: i32 = 204;
pub const ID_AUDIO: i32 = 205;
pub const ID_STARTUP: i32 = 206;
pub const ID_FPS: i32 = 207;
pub const ID_ADD_SCREEN: i32 = 208;
pub const ID_REMOVE_SCREEN: i32 = 209;
pub const ID_MODE_SCENE: i32 = 210;
pub const ID_MODE_STREAM: i32 = 211;
pub const ID_LINK_DEBUG: i32 = 212;
pub const ID_SETTINGS: i32 = 213;
pub const ID_LIGHT_MODE: i32 = 215;
pub const ID_HEADSET_APP: i32 = 217;
pub const ID_UPDATE: i32 = 218;
pub const ID_CHECK_UPDATE: i32 = 219;

pub(crate) const ROUTES: [&str; 3] = ["headset", "both", "pc"];
pub(crate) const QUALITY_NAMES: [&str; 4] = ["Sharp", "Balanced", "Smooth", "Battery"];
pub(crate) const ROUTE_LABELS: [&str; 3] = ["Headset", "Headset and PC", "This PC"];

/// COLORREF is 0x00BBGGRR.
pub(crate) const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    (r & 0xff) | ((g & 0xff) << 8) | ((b & 0xff) << 16)
}

/// Layout metrics from `m3`. Roboto is loaded from fonts/ (OFL, see OFL.txt).
pub(crate) const MARGIN: i32 = m3::SPACE_4;
pub(crate) const PAD: i32 = m3::SPACE_4;
pub(crate) const LABEL_H: i32 = m3::LABEL_MEDIUM.line;
pub(crate) const GAP: i32 = m3::SPACE_2;
pub(crate) const FIELD_H: i32 = m3::TARGET;
/// Space between 48 dp targets. Buttons draw 40 dp inside theirs.
pub(crate) const ROW: i32 = m3::SPACE_2;
pub(crate) const SECTION: i32 = m3::SPACE_3;
pub(crate) const FIELD_W: i32 = 320;
pub(crate) const TRACK_W: i32 = m3::SWITCH_W;
pub(crate) const TRACK_H: i32 = m3::SWITCH_H;
pub(crate) const RADIUS: i32 = m3::SHAPE_M;

pub(crate) const ROBOTO_REGULAR: &[u8] = include_bytes!("../fonts/Roboto-Regular.ttf");
pub(crate) const ROBOTO_MEDIUM: &[u8] = include_bytes!("../fonts/Roboto-Medium.ttf");

pub(crate) const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub(crate) const DWMWA_BORDER_COLOR: u32 = 34;
pub(crate) const DWMWA_CAPTION_COLOR: u32 = 35;
pub(crate) const DWMWA_TEXT_COLOR: u32 = 36;

pub(crate) const ODT_COMBOBOX: u32 = 3;
pub(crate) const ODT_BUTTON: u32 = 4;
pub(crate) const ODS_SELECTED: u32 = 0x0001;
pub(crate) const ODS_FOCUS: u32 = 0x0010;
pub(crate) const ODS_NOFOCUSRECT: u32 = 0x0200;
pub(crate) const SS_CENTERIMAGE: u32 = 0x0200;

/// Settings wndproc lives in main. This replaces it after the window exists.
pub(crate) static PREV_PROC: AtomicIsize = AtomicIsize::new(0);

pub(crate) struct Model {
    pub(crate) ready: bool,
    pub(crate) scene: bool,
    pub(crate) overlay: bool,
    pub(crate) codecs: Vec<u8>,
    pub(crate) monitors: Vec<usize>,
    /// Last stored values actually written into the combos. A timer tick
    /// must not call CB_SETCURSEL unless one of these differs.
    pub(crate) shown_encoder: Option<u8>,
    pub(crate) shown_monitor: Option<usize>,
    pub(crate) shown_quality: Option<usize>,
    pub(crate) shown_audio: Option<usize>,
    /// Last frame rate painted on the quality slider, or 0 when that caption
    /// has no rate. SteamVR stores a counted submit rate here, not the
    /// Smooth reference of 120.
    pub(crate) shown_fps: u32,
    /// Start with Windows and Show frame rate as last painted. The timer
    /// repaints a switch only when its value differs.
    pub(crate) shown_switches: Option<(bool, bool)>,
    /// Light mode as last applied to the window frame and client area.
    pub(crate) shown_light_mode: Option<bool>,
    /// Update banner state as last applied to the footer button.
    pub(crate) shown_update: Option<crate::updater::UpdateState>,
    /// Manual check-for-updates button state inside the settings sheet.
    pub(crate) shown_check: Option<crate::updater::CheckStatus>,
    /// Whether the connected headset client is behind the host version.
    pub(crate) shown_headset_update: Option<bool>,
}

pub(crate) static MODEL: Mutex<Model> = Mutex::new(Model {
    ready: false,
    scene: false,
    overlay: false,
    codecs: Vec::new(),
    monitors: Vec::new(),
    shown_encoder: None,
    shown_monitor: None,
    shown_quality: None,
    shown_audio: None,
    shown_fps: 0,
    shown_switches: None,
    shown_light_mode: None,
    shown_update: None,
    shown_check: None,
    shown_headset_update: None,
});

pub(crate) struct ChoiceText {
    pub(crate) encoder: Vec<String>,
    pub(crate) monitor: Vec<String>,
    pub(crate) quality: Vec<String>,
    pub(crate) audio: Vec<String>,
}

pub(crate) static CHOICES: Mutex<ChoiceText> = Mutex::new(ChoiceText {
    encoder: Vec::new(),
    monitor: Vec::new(),
    quality: Vec::new(),
    audio: Vec::new(),
});

#[derive(Clone)]
pub(crate) struct Layout {
    pub(crate) cards: Vec<RECT>,
    pub(crate) titles: Vec<(RECT, String)>,
    pub(crate) labels: Vec<(RECT, String)>,
}

pub(crate) static LAYOUT: Mutex<Layout> = Mutex::new(Layout {
    cards: Vec::new(),
    titles: Vec::new(),
    labels: Vec::new(),
});

pub(crate) struct Fonts {
    pub(crate) title: usize,
    pub(crate) label: usize,
    pub(crate) body: usize,
}

pub(crate) static FONTS: OnceLock<Fonts> = OnceLock::new();
/// Owner-drawn buttons ignore BM_SETCHECK, so the startup switch keeps its own state.
pub(crate) static STARTUP_ON: AtomicBool = AtomicBool::new(false);
/// Light mode, Start with Windows, and Show frame rate live on the settings sheet, closed at launch.
pub(crate) static SETTINGS_SHEET_OPEN: AtomicBool = AtomicBool::new(false);

pub fn handles(id: usize) -> bool {
    matches!(
        id as i32,
        ID_ENCODER
            | ID_MONITOR
            | ID_QUALITY
            | ID_AUDIO
            | ID_LIGHT_MODE
            | ID_STARTUP
            | ID_FPS
            | ID_SETTINGS
            | ID_ADD_SCREEN
            | ID_REMOVE_SCREEN
            | ID_LINK_DEBUG
            | ID_CHECK_UPDATE
    )
}

pub(crate) fn model_snapshot() -> Option<Model> {
    let model = MODEL.lock().ok()?;
    if !model.ready {
        return None;
    }
    Some(Model {
        ready: true,
        scene: model.scene,
        overlay: model.overlay,
        codecs: model.codecs.clone(),
        monitors: model.monitors.clone(),
        shown_encoder: model.shown_encoder,
        shown_monitor: model.shown_monitor,
        shown_quality: model.shown_quality,
        shown_audio: model.shown_audio,
        shown_fps: model.shown_fps,
        shown_switches: model.shown_switches,
        shown_light_mode: model.shown_light_mode,
        shown_update: model.shown_update.clone(),
        shown_check: model.shown_check,
        shown_headset_update: model.shown_headset_update,
    })
}

pub(crate) fn lock_model() -> MutexGuard<'static, Model> {
    MODEL.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn note_shown(update: impl FnOnce(&mut Model)) {
    update(&mut lock_model());
}
