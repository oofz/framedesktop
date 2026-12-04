//! Settings controls on the host window: layout, command ids, dark frame,
//! and the one app icon resource (window, taskbar, and tray all load it).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateFontW, CreatePen, CreateSolidBrush, DrawTextW, GetStockObject, HOLLOW_BRUSH,
    PS_SOLID, SelectObject, SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_GUI_FONT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH,
    HDC, HFONT, HGDIOBJ, OPAQUE, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use crate::control::ControlHub;
use crate::net::DEFAULT_BIND;

mod clipboard;
mod installoverlay;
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

pub use paint::repaint;
use menu::*;
use paint::*;
use widgets::*;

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

pub(crate) const ROUTES: [&str; 3] = ["headset", "both", "pc"];
pub(crate) const QUALITY_NAMES: [&str; 4] = ["Sharp", "Balanced", "Smooth", "Battery"];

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

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn DwmSetWindowAttribute(hwnd: *mut core::ffi::c_void, attribute: u32, value: *const core::ffi::c_void, size: u32) -> i32;
}

#[link(name = "uxtheme", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn SetWindowTheme(hwnd: *mut core::ffi::c_void, sub_app: *const u16, sub_id: *const u16) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct DrawItem {
    pub(crate) ctl_type: u32,
    pub(crate) ctl_id: u32,
    pub(crate) item_id: u32,
    pub(crate) item_action: u32,
    pub(crate) item_state: u32,
    pub(crate) hwnd_item: HWND,
    pub(crate) hdc: HDC,
    pub(crate) rc_item: RECT,
    pub(crate) item_data: usize,
}

#[repr(C)]
pub(crate) struct MeasureItem {
    pub(crate) ctl_type: u32,
    pub(crate) ctl_id: u32,
    pub(crate) item_id: u32,
    pub(crate) item_width: u32,
    pub(crate) item_height: u32,
    pub(crate) item_data: usize,
}

const _: () = {
    let ptr = std::mem::size_of::<usize>();
    let hwnd_off = if ptr == 8 { 24 } else { 20 };
    assert!(std::mem::offset_of!(DrawItem, item_state) == 16);
    assert!(std::mem::offset_of!(DrawItem, hwnd_item) == hwnd_off);
    assert!(std::mem::offset_of!(MeasureItem, item_height) == 16);
};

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

#[derive(Clone)]
struct SheetGeom {
    dpi: u32,
    width: i32,
    closed_h: i32,
    open_h: i32,
    btn_x: i32,
    closed_btn_y: i32,
    open_btn_y: i32,
    main_layout: Layout,
    sheet_layout: Layout,
}

static SHEET_GEOM: Mutex<Option<SheetGeom>> = Mutex::new(None);

pub(crate) const ROUTE_LABELS: [&str; 3] = ["Headset", "Headset and PC", "This PC"];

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
    )
}

pub fn load_icon(instance: windows::Win32::Foundation::HINSTANCE, size: i32) -> HICON {
    let flags = if size == 0 { LR_DEFAULTSIZE } else { IMAGE_FLAGS(0) };
    unsafe {
        LoadImageW(Some(instance), PCWSTR(ICON_ID as usize as *const u16), IMAGE_ICON, size, size, flags)
            .map(|handle| HICON(handle.0))
            .unwrap_or_default()
    }
}

pub(crate) struct UiBrushes {
    pub(crate) page: usize,
    pub(crate) card: usize,
    pub(crate) field: usize,
    pub(crate) muted_pen: usize,
    pub(crate) outline_pen: usize,
}

fn make_brushes(pal: m3::Palette) -> UiBrushes {
    unsafe {
        UiBrushes {
            page: CreateSolidBrush(COLORREF(pal.surface)).0 as usize,
            card: CreateSolidBrush(COLORREF(pal.surface_container)).0 as usize,
            field: CreateSolidBrush(COLORREF(pal.surface_container_high)).0 as usize,
            muted_pen: CreatePen(PS_SOLID, 1, COLORREF(pal.on_surface_variant)).0 as usize,
            outline_pen: CreatePen(PS_SOLID, 1, COLORREF(pal.outline)).0 as usize,
        }
    }
}

pub(crate) fn colors() -> &'static UiBrushes {
    static BRUSHES: OnceLock<(UiBrushes, UiBrushes)> = OnceLock::new();
    let pair = BRUSHES.get_or_init(|| (make_brushes(m3::DARK), make_brushes(m3::LIGHT)));
    if crate::state::LIGHT_MODE.load(Ordering::Relaxed) { &pair.1 } else { &pair.0 }
}

pub(crate) fn brush(bits: usize) -> HBRUSH {
    HBRUSH(bits as *mut core::ffi::c_void)
}

pub fn background_brush() -> HBRUSH {
    brush(colors().page)
}

/// Themed client and text colors. A group box gets a hollow brush so its frame
/// does not paint over the labels and dropdowns inside it.
pub fn control_color(dc: WPARAM, child: LPARAM) -> LRESULT {
    let pal = m3::current();
    unsafe {
        let hdc = HDC(dc.0 as *mut core::ffi::c_void);
        let hwnd = HWND(child.0 as *mut core::ffi::c_void);
        let _ = SetTextColor(hdc, COLORREF(pal.on_surface));
        if is_list_box(hwnd) {
            let _ = SetBkColor(hdc, COLORREF(pal.surface_container_high));
            let _ = SetBkMode(hdc, OPAQUE);
            return LRESULT(brush(colors().field).0 as isize);
        }
        if is_group_box(hwnd) {
            let _ = SetBkMode(hdc, TRANSPARENT);
            return LRESULT(GetStockObject(HOLLOW_BRUSH).0 as isize);
        }
        let _ = SetBkColor(hdc, COLORREF(pal.surface_container));
        let _ = SetBkMode(hdc, OPAQUE);
        LRESULT(brush(colors().card).0 as isize)
    }
}

pub fn fail_box(text: &str) {
    let body = crate::hostsys::wide(text);
    let title = crate::hostsys::wide("Frame Desktop");
    unsafe {
        let _ = MessageBoxW(None, PCWSTR(body.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONERROR);
    }
}

pub fn install(hwnd: HWND, scene: bool, hub: &std::sync::Arc<ControlHub>) {
    if let Ok(mut model) = MODEL.lock() {
        model.scene = scene;
        model.overlay = crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
    }
    if let Ok(settings) = hub.settings.lock() {
        STARTUP_ON.store(settings.get("start_with_windows") == Some("1"), Ordering::Relaxed);
    }
    install_material_font();
    apply_window_frame(hwnd);
    subclass_settings(hwnd);
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let title_font = type_font(dpi, m3::TITLE_SMALL);
    let label_font = type_font(dpi, m3::LABEL_MEDIUM);
    let body_font = type_font(dpi, m3::BODY_MEDIUM);
    remember_fonts(&title_font, &label_font, &body_font);
    let margin = px(dpi, MARGIN);
    let pad = px(dpi, PAD);
    let field_w = px(dpi, FIELD_W);
    let card_w = pad + field_w + pad;
    let x = margin + pad;
    let label_h = px(dpi, LABEL_H);
    let gap = px(dpi, GAP);
    let field_h = px(dpi, FIELD_H);
    let row = px(dpi, ROW);
    let section = px(dpi, SECTION);
    let mut y = margin;
    let mut cards = Vec::new();
    let mut titles = Vec::new();
    let mut labels = Vec::new();

    let mode_h = pad + label_h + gap + field_h + pad;
    cards.push(rect(margin, y, card_w, mode_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Mode".to_string()));
    let mode_y = y + pad + label_h + gap;
    let half = (field_w - gap) / 2;
    tonal_button(hwnd, x, mode_y, half, field_h, ID_MODE_SCENE, "SteamVR", &body_font);
    tonal_button(hwnd, x + half + gap, mode_y, half, field_h, ID_MODE_STREAM, "Standalone", &body_font);
    y += mode_h + section;
    let sheet_y = y;

    let status_h = px(dpi, LABEL_H);
    // Scene and dashboard mode have no stream counters, so the details
    // switch and the side panel are left out instead of opening empty.
    let show_details = linktext::show_connection_details(scene || crate::state::OVERLAY_MODE.load(Ordering::Relaxed), false);
    let connection_body = if show_details { status_h + row + field_h } else { status_h };
    let connection_h = pad + label_h + gap + connection_body + pad;
    cards.push(rect(margin, y, card_w, connection_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Connection".to_string()));
    widget(
        hwnd,
        "STATIC",
        "",
        bits(SS_CENTERIMAGE as u32),
        x,
        y + pad + label_h + gap,
        field_w,
        status_h,
        ID_STATUS,
        &body_font,
    );
    if show_details {
        let details_y = y + pad + label_h + gap + status_h + row;
        let details = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), x, details_y, field_w, field_h, ID_LINK_DEBUG, &body_font);
        if let Some(details) = details {
            owner_button(details);
        }
        paircode::install(hwnd, rect(x, y + pad + label_h + gap, field_w, status_h + row + field_h));
    }
    y += connection_h + section;

    // SteamVR carries its own picture. The encoder choice is the standalone stream.
    let show_encoder = !scene;
    let mut picture_h = pad + label_h + gap + label_h + gap + field_h + pad;
    if show_encoder {
        picture_h += row + label_h + gap + field_h;
    }
    cards.push(rect(margin, y, card_w, picture_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Picture".to_string()));
    let mut inner = y + pad + label_h + gap;
    labels.push((rect(x, inner, field_w, label_h), "Quality".to_string()));
    inner += label_h + gap;
    slider(hwnd, x, inner, field_w, field_h, ID_QUALITY, QUALITY_NAMES.len(), &body_font);
    if show_encoder {
        inner += field_h + row;
        labels.push((rect(x, inner, field_w, label_h), "Encoder".to_string()));
        inner += label_h + gap;
        combo(hwnd, x, inner, field_w, field_h, ID_ENCODER, &body_font);
    }
    y += picture_h + section;

    let display_h = pad
        + label_h
        + gap
        + label_h
        + gap
        + field_h
        + row
        + field_h
        + row
        + label_h
        + gap
        + field_h
        + pad;
    cards.push(rect(margin, y, card_w, display_h));
    titles.push((rect(x, y + pad, field_w, label_h), "Display".to_string()));
    inner = y + pad + label_h + gap;
    labels.push((rect(x, inner, field_w, label_h), "Monitor".to_string()));
    inner += label_h + gap;
    combo(hwnd, x, inner, field_w, field_h, ID_MONITOR, &body_font);
    inner += field_h + row;
    tonal_button(hwnd, x, inner, half, field_h, ID_ADD_SCREEN, "Add screen", &body_font);
    tonal_button(hwnd, x + half + gap, inner, half, field_h, ID_REMOVE_SCREEN, "Remove screen", &body_font);
    inner += field_h + row;
    labels.push((rect(x, inner, field_w, label_h), "Audio route".to_string()));
    inner += label_h + gap;
    combo(hwnd, x, inner, field_w, field_h, ID_AUDIO, &body_font);
    y += display_h + section;

    let settings_h = pad + field_h + pad;
    let closed_btn_y = y + pad;
    cards.push(rect(margin, y, card_w, settings_h));
    tonal_button(hwnd, x, closed_btn_y, field_w, field_h, ID_SETTINGS, "Settings", &body_font);
    y += settings_h + section;
    let closed_h = y - section + margin;

    let show_headset_btn = !scene && !crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
    let general_h = pad
        + label_h
        + gap
        + field_h
        + row
        + field_h
        + row
        + field_h
        + if show_headset_btn { row + field_h } else { 0 }
        + pad;
    let general_card = rect(margin, sheet_y, card_w, general_h);
    let general_title = (rect(x, sheet_y + pad, field_w, label_h), "General".to_string());
    let switch_y = sheet_y + pad + label_h + gap;
    let light = widget(
        hwnd,
        "BUTTON",
        "",
        bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
        x,
        switch_y,
        field_w,
        field_h,
        ID_LIGHT_MODE,
        &body_font,
    );
    if let Some(light) = light {
        owner_button(light);
        let _ = unsafe { ShowWindow(light, SW_HIDE) };
    }
    let switch = widget(
        hwnd,
        "BUTTON",
        "",
        bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
        x,
        switch_y + field_h + row,
        field_w,
        field_h,
        ID_STARTUP,
        &body_font,
    );
    if let Some(switch) = switch {
        owner_button(switch);
        let _ = unsafe { ShowWindow(switch, SW_HIDE) };
    }
    let fps = widget(
        hwnd,
        "BUTTON",
        "",
        bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32),
        x,
        switch_y + 2 * (field_h + row),
        field_w,
        field_h,
        ID_FPS,
        &body_font,
    );
    if let Some(fps) = fps {
        owner_button(fps);
        let _ = unsafe { ShowWindow(fps, SW_HIDE) };
    }
    if show_headset_btn {
        tonal_button(hwnd, x, switch_y + 3 * (field_h + row), field_w, field_h, ID_HEADSET_APP, "Headset app", &body_font);
        if let Some(btn) = child(hwnd, ID_HEADSET_APP) {
            let _ = unsafe { ShowWindow(btn, SW_HIDE) };
        }
    }
    let open_card_y = sheet_y + general_h + section;
    let open_btn_y = open_card_y + pad;
    let open_h = open_card_y + settings_h + margin;
    let main_layout = Layout { cards: cards.clone(), titles: titles.clone(), labels: labels.clone() };
    let sheet_layout = Layout {
        cards: vec![cards[0], general_card, rect(margin, open_card_y, card_w, settings_h)],
        titles: vec![titles[0].clone(), general_title],
        labels: Vec::new(),
    };
    SETTINGS_SHEET_OPEN.store(false, Ordering::Relaxed);
    if let Ok(mut geom) = SHEET_GEOM.lock() {
        *geom = Some(SheetGeom {
            dpi,
            width: margin + card_w + margin,
            closed_h,
            open_h,
            btn_x: x,
            closed_btn_y,
            open_btn_y,
            main_layout: main_layout.clone(),
            sheet_layout,
        });
    }
    y = closed_h - margin;

    if let Ok(mut layout) = LAYOUT.lock() {
        *layout = main_layout;
    }
    fill_choices(hwnd);
    if let Ok(mut model) = MODEL.lock() {
        model.scene = scene;
        model.overlay = crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
        model.shown_light_mode = Some(crate::state::LIGHT_MODE.load(Ordering::Relaxed));
        model.ready = true;
    }
    if show_details {
        linkview::install(hwnd, dpi, margin + card_w + margin, y + margin);
    }
    refresh(hwnd, hub);
    resize_to_client(hwnd, dpi, margin + card_w + margin, y + margin);
    redraw::invalidate_all(hwnd);
    installoverlay::open_if_needed(hwnd, scene, hub);
}

pub(crate) fn apply_sheet_visibility(hwnd: HWND) {
    let open = SETTINGS_SHEET_OPEN.load(Ordering::Relaxed);
    let pairing = paircode::active();
    let set = |id: i32, visible: bool| {
        if let Some(ctrl) = child(hwnd, id) {
            unsafe {
                let _ = ShowWindow(ctrl, if visible { SW_SHOW } else { SW_HIDE });
            }
        }
    };
    for id in [ID_MODE_SCENE, ID_MODE_STREAM, ID_SETTINGS] {
        set(id, true);
    }
    for id in [ID_ENCODER, ID_MONITOR, ID_QUALITY, ID_AUDIO, ID_ADD_SCREEN, ID_REMOVE_SCREEN] {
        set(id, !open);
    }
    for id in [ID_STATUS, ID_LINK_DEBUG] {
        set(id, !open && !pairing);
    }
    set(paircode::ID_PAIR_CODE, !open && pairing);
    for id in [ID_LIGHT_MODE, ID_STARTUP, ID_FPS, ID_HEADSET_APP] {
        set(id, open);
    }
}

pub fn open_headset_app(hwnd: HWND, hub: &std::sync::Arc<ControlHub>) {
    if SETTINGS_SHEET_OPEN.load(Ordering::Relaxed) {
        toggle_settings_sheet(hwnd);
    }
    installoverlay::open_manual(hwnd, hub);
}

pub(crate) fn toggle_settings_sheet(hwnd: HWND) {
    let open = !SETTINGS_SHEET_OPEN.load(Ordering::Relaxed);
    SETTINGS_SHEET_OPEN.store(open, Ordering::Relaxed);
    if open && linkview::enabled() {
        linkview::toggle(hwnd);
    }
    let geom = SHEET_GEOM.lock().ok().and_then(|guard| guard.clone());
    let Some(geom) = geom else {
        return;
    };
    if let Ok(mut layout) = LAYOUT.lock() {
        *layout = if open { geom.sheet_layout } else { geom.main_layout };
    }
    if let Some(btn) = child(hwnd, ID_SETTINGS) {
        unsafe {
            let _ = SetWindowPos(
                btn,
                None,
                geom.btn_x,
                if open { geom.open_btn_y } else { geom.closed_btn_y },
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    apply_sheet_visibility(hwnd);
    resize_to_client(hwnd, geom.dpi, geom.width, if open { geom.open_h } else { geom.closed_h });
    redraw::invalidate_all(hwnd);
}

pub fn refresh(hwnd: HWND, hub: &ControlHub) {
    let Some(model) = model_snapshot() else {
        return;
    };
    let connected = crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed);
    let client = crate::state::client_addr();
    let code = pairing_code(hub, model.scene, model.overlay, connected);
    set_text(
        child(hwnd, ID_STATUS),
        &connection_line(model.scene, model.overlay, connected, &client, DEFAULT_BIND, &code),
    );
    paircode::update(hwnd, &code);
    linkview::tick(hwnd, !model.scene && !model.overlay, &code);

    let encoder_id = crate::state::CODEC.load(Ordering::Relaxed);
    let encoder_index = model.codecs.iter().position(|id| *id == encoder_id);
    let mut shown_encoder = model.shown_encoder;
    if select_value(child(hwnd, ID_ENCODER), encoder_index, shown_encoder != Some(encoder_id)) {
        shown_encoder = Some(encoder_id);
    }

    let monitor_id = crate::state::MONITOR_INDEX.load(Ordering::Relaxed);
    let monitor_index = model.monitors.iter().position(|index| *index == monitor_id);
    let mut shown_monitor = model.shown_monitor;
    if select_value(child(hwnd, ID_MONITOR), monitor_index, shown_monitor != Some(monitor_id)) {
        shown_monitor = Some(monitor_id);
    }

    // Copy settings out before touching a combo. CB_SETCURSEL reenters WM_COMMAND.
    let preset_i = hub
        .settings
        .lock()
        .ok()
        .map(|settings| preset_index(settings.get("quality_preset").unwrap_or("0")));
    let mut shown_quality = model.shown_quality;
    if let Some(preset_i) = preset_i {
        if shown_quality != Some(preset_i) {
            write_slider(hwnd, ID_QUALITY, preset_i);
            shown_quality = Some(preset_i);
        }
    }
    let quality_index = shown_quality.unwrap_or(0);
    let fps = quality_picture(quality_index).1;
    let mut shown_fps = model.shown_fps;
    if shown_fps != fps {
        redraw_control(hwnd, ID_QUALITY);
        shown_fps = fps;
    }
    let light_mode = crate::state::LIGHT_MODE.load(Ordering::Relaxed);
    let theme_changed = model.shown_light_mode != Some(light_mode);

    let switches = (STARTUP_ON.load(Ordering::Relaxed), crate::state::SHOW_FPS.load(Ordering::Relaxed));
    let shown_switches = model.shown_switches;
    if !theme_changed {
        if shown_switches.map(|shown| shown.0) != Some(switches.0) {
            redraw_control(hwnd, ID_STARTUP);
        }
        if shown_switches.map(|shown| shown.1) != Some(switches.1) {
            redraw_control(hwnd, ID_FPS);
        }
    }

    let route = crate::state::AUDIO_ROUTE.lock().ok().map(|guard| guard.clone());
    let mut shown_audio = model.shown_audio;
    if let Some(route) = route {
        let audio_index = ROUTES.iter().position(|item| *item == route);
        if select_value(child(hwnd, ID_AUDIO), audio_index, shown_audio != audio_index) {
            shown_audio = audio_index;
        }
    }

    if let Ok(mut model) = MODEL.lock() {
        model.shown_encoder = shown_encoder;
        model.shown_monitor = shown_monitor;
        model.shown_quality = shown_quality;
        model.shown_audio = shown_audio;
        model.shown_fps = shown_fps;
        model.shown_switches = Some(switches);
        model.shown_light_mode = Some(light_mode);
    }
    if theme_changed {
        apply_theme(hwnd);
    }
    installoverlay::sync_live_state(hwnd, &code, connected);
}

pub(crate) fn apply_theme(hwnd: HWND) {
    apply_window_frame(hwnd);
    redraw::invalidate_all(hwnd);
}

pub fn on_command(hwnd: HWND, id: usize, notify: usize, hub: &ControlHub) {
    let id = id as i32;
    if id == ID_QUALITY && notify == 0 {
        apply_slider(id, hub);
        return;
    }
    if matches!(id, ID_ENCODER | ID_MONITOR | ID_QUALITY | ID_AUDIO) {
        if notify == CBN_DROPDOWN as usize || notify == CBN_CLOSEUP as usize {
            return;
        }
        if notify == CBN_SELCHANGE as usize {
            apply_combo(hwnd, id, hub);
        }
    } else if matches!(id, ID_ADD_SCREEN | ID_REMOVE_SCREEN) && notify == BN_CLICKED as usize {
        if id == ID_ADD_SCREEN {
            add_screen(hub);
        } else {
            remove_screen(hub);
        }
    } else if id == ID_LINK_DEBUG && notify == BN_CLICKED as usize && details_allowed() {
        linkview::toggle(hwnd);
        redraw_control(hwnd, id);
    } else if id == ID_LIGHT_MODE && notify == BN_CLICKED as usize {
        let on = !crate::state::LIGHT_MODE.load(Ordering::Relaxed);
        crate::state::LIGHT_MODE.store(on, Ordering::Relaxed);
        note_shown(|model| model.shown_light_mode = Some(on));
        if let Ok(mut settings) = hub.settings.lock() {
            settings.set("light_mode", if on { "1" } else { "0" });
        }
        apply_theme(hwnd);
    } else if id == ID_STARTUP && notify == BN_CLICKED as usize {
        startup::toggle(hwnd, hub);
    } else if id == ID_SETTINGS && notify == BN_CLICKED as usize {
        toggle_settings_sheet(hwnd);
    } else if id == ID_FPS && notify == BN_CLICKED as usize {
        let on = !crate::state::SHOW_FPS.load(Ordering::Relaxed);
        crate::state::SHOW_FPS.store(on, Ordering::Relaxed);
        redraw_control(hwnd, id);
        if let Ok(mut settings) = hub.settings.lock() {
            settings.set("show_fps", if on { "1" } else { "0" });
        }
    }
}

pub(crate) fn apply_combo(hwnd: HWND, id: i32, hub: &ControlHub) {
    let sel = selection(child(hwnd, id));
    let Some(sel) = sel else {
        return;
    };
    match id {
        ID_ENCODER => {
            let codec = {
                let model = lock_model();
                model.codecs.get(sel).copied()
            };
            let Some(codec) = codec else {
                return;
            };
            let client = crate::state::client_codecs();
            if !client.is_empty() && !client.contains(&codec) {
                crate::devlog::action(format!(
                    "encoder {} refused, headset decoder does not list it",
                    crate::control::codec_key(codec)
                ));
                note_shown(|model| model.shown_encoder = None);
                return;
            }
            crate::state::CODEC.store(codec, Ordering::Relaxed);
            hub.want_key.store(true, Ordering::Relaxed);
            if let Ok(mut settings) = hub.settings.lock() {
                settings.set("encoder", crate::control::codec_key(codec));
            }
            note_shown(|model| model.shown_encoder = Some(codec));
            crate::devlog::action(format!("encoder select {}", crate::control::codec_key(codec)));
        }
        ID_MONITOR => {
            let index = {
                let model = lock_model();
                model.monitors.get(sel).copied()
            };
            let Some(index) = index else {
                return;
            };
            crate::state::MONITOR_INDEX.store(index, Ordering::Relaxed);
            hub.want_key.store(true, Ordering::Relaxed);
            if let Ok(mut settings) = hub.settings.lock() {
                settings.set("monitor", &index.to_string());
            }
            note_shown(|model| model.shown_monitor = Some(index));
            crate::devlog::action(format!("monitor select {index}"));
        }
        ID_QUALITY => apply_quality(sel, hub),
        ID_AUDIO => apply_audio(sel, hub),
        _ => {}
    }
}

pub(crate) fn apply_slider(id: i32, hub: &ControlHub) {
    let Some(sel) = slider_value(id) else {
        return;
    };
    if id == ID_QUALITY {
        apply_quality(sel, hub);
    }
}

pub(crate) fn apply_quality(sel: usize, hub: &ControlHub) {
    if sel > 3 {
        return;
    }
    let preset = sel.to_string();
    crate::apply_preset_caps(&preset);
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("quality_preset", &preset);
        note_shown(|model| model.shown_quality = Some(sel));
    }
    crate::devlog::action(format!("quality preset {preset}"));
}

pub(crate) fn apply_audio(sel: usize, hub: &ControlHub) {
    let Some(route) = ROUTES.get(sel) else {
        return;
    };
    if let Ok(mut guard) = crate::state::AUDIO_ROUTE.lock() {
        *guard = (*route).to_string();
    }
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("audio_route", route);
    }
    note_shown(|model| model.shown_audio = Some(sel));
    crate::devlog::action(format!("audio route {route}"));
}

pub(crate) fn screen_text(hub: &ControlHub) -> String {
    if let Ok(guard) = crate::state::SCENE_SCREENS.lock() {
        if !guard.is_empty() {
            return guard.clone();
        }
    }
    hub.settings
        .lock()
        .ok()
        .and_then(|settings| settings.get("scene_screens").map(str::to_string))
        .unwrap_or_default()
}

pub(crate) fn publish_screens(hub: &ControlHub, text: String) {
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("scene_screens", &text);
    }
    if let Ok(mut guard) = crate::state::SCENE_SCREENS.lock() {
        *guard = text;
    }
    crate::state::SCENE_SCREENS_GEN.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn add_screen(hub: &ControlHub) {
    let monitors = crate::capture::enumerate_monitors();
    let primary = crate::state::MONITOR_INDEX.load(Ordering::Relaxed);
    let mut list = crate::scene_screens::parse(&screen_text(hub));
    list.retain(|screen| screen.monitor != primary);
    let used: Vec<usize> = list.iter().map(|screen| screen.monitor).chain(std::iter::once(primary)).collect();
    let Some(next) = monitors.into_iter().find(|monitor| !used.contains(&monitor.index)) else {
        crate::devlog::action("add screen: every monitor is already in the room");
        return;
    };
    list.push(crate::scene_screens::ScreenPose::unset(next.index));
    let text = crate::scene_screens::format_screens(&list);
    publish_screens(hub, text);
    crate::devlog::action(format!("add screen {}", next.name));
}

pub(crate) fn remove_screen(hub: &ControlHub) {
    let mut list = crate::scene_screens::parse(&screen_text(hub));
    let Some(removed) = list.pop() else {
        return;
    };
    publish_screens(hub, crate::scene_screens::format_screens(&list));
    crate::devlog::action(format!("remove screen {}", removed.monitor));
}

pub(crate) fn redraw_control(parent: HWND, id: i32) {
    if let Some(hwnd) = child(parent, id) {
        redraw::invalidate(hwnd);
    }
}

pub(crate) fn fill_choices(hwnd: HWND) {
    let codecs = crate::encode::available_hardware_codecs();
    let encoder_labels: Vec<String> = codecs.iter().map(|id| codec_label(*id).to_string()).collect();
    let monitors = crate::capture::enumerate_monitors();
    let monitor_ids: Vec<usize> = monitors.iter().map(|info| info.index).collect();
    let monitor_labels: Vec<String> = monitors
        .iter()
        .map(|info| format!("{} ({}x{})", info.name, info.width, info.height))
        .collect();
    let quality_labels: Vec<String> = QUALITY_NAMES.iter().map(|name| (*name).to_string()).collect();
    let audio_labels: Vec<String> = ROUTE_LABELS.iter().map(|route| (*route).to_string()).collect();
    // Store before CB_ADDSTRING. Adding a string can paint, and the draw path reads these.
    if let Ok(mut choices) = CHOICES.lock() {
        choices.encoder = encoder_labels.clone();
        choices.monitor = monitor_labels.clone();
        choices.quality = quality_labels.clone();
        choices.audio = audio_labels.clone();
    }
    if let Some(combo) = child(hwnd, ID_ENCODER) {
        for label in &encoder_labels {
            add_string(combo, label);
        }
    }
    if let Some(combo) = child(hwnd, ID_MONITOR) {
        for label in &monitor_labels {
            add_string(combo, label);
        }
    }
    if let Some(combo) = child(hwnd, ID_QUALITY) {
        for label in &quality_labels {
            add_string(combo, label);
        }
    }
    if let Some(combo) = child(hwnd, ID_AUDIO) {
        for label in &audio_labels {
            add_string(combo, label);
        }
    }
    if let Ok(mut model) = MODEL.lock() {
        model.codecs = codecs;
        model.monitors = monitor_ids;
    }
}

/// SteamVR scene mode with no stream snapshot cannot fill Connection details.
fn details_allowed() -> bool {
    let steamvr = model_snapshot().is_some_and(|model| model.scene || model.overlay);
    let has_stats = linktext::current(&crate::linkstats::snapshot()).is_some();
    linktext::show_connection_details(steamvr, has_stats)
}

fn pairing_code(hub: &ControlHub, scene: bool, overlay: bool, connected: bool) -> String {
    if scene || overlay || connected || !crate::state::PAIRING_REQUIRED.load(Ordering::Relaxed) {
        return String::new();
    }
    if let Some(code) = hub.pairing_code() {
        return code;
    }
    hub.open_pairing().unwrap_or_default()
}

pub(crate) fn connection_line(
    scene: bool,
    overlay: bool,
    connected: bool,
    client: &str,
    bind: &str,
    pair_code: &str,
) -> String {
    if scene {
        let fps = crate::state::SCENE_FPS.load(Ordering::Relaxed);
        if crate::state::SHOW_FPS.load(Ordering::Relaxed) {
            if let Some(text) = linktext::fps_label((fps > 0).then_some(fps)) {
                return text;
            }
        }
        return "SteamVR".to_string();
    }
    if overlay {
        return "SteamVR dashboard".to_string();
    }
    if connected && !client.is_empty() {
        let mbps = crate::state::BITRATE_BPS.load(Ordering::Relaxed) / 1_000_000;
        format!("Connected {client}, {mbps} Mbit/s")
    } else if !pair_code.is_empty() {
        format!("Pairing code {pair_code}")
    } else {
        format!("Waiting, bind {bind}")
    }
}

pub(crate) fn codec_label(id: u8) -> &'static str {
    framedesktop_protocol::codec_name(id)
}

pub(crate) fn preset_index(preset: &str) -> usize {
    match preset {
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => 0,
    }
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
    })
}

pub(crate) fn lock_model() -> MutexGuard<'static, Model> {
    MODEL.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn note_shown(update: impl FnOnce(&mut Model)) {
    update(&mut lock_model());
}

pub(crate) fn resize_to_client(hwnd: HWND, dpi: u32, width: i32, height: i32) {
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
        let mut rect = windows::Win32::Foundation::RECT { left: 0, top: 0, right: width, bottom: height };
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE::default(), dpi);
        let _ = SetWindowPos(hwnd, None, 0, 0, rect.right - rect.left, rect.bottom - rect.top, SWP_NOMOVE | SWP_NOZORDER);
    }
}

pub(crate) fn install_material_font() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        for bytes in [ROBOTO_REGULAR, ROBOTO_MEDIUM] {
            let count = 0u32;
            let _ = AddFontMemResourceEx(bytes.as_ptr() as *const _, bytes.len() as u32, None, &count);
        }
    });
}

pub(crate) fn type_font(dpi: u32, style: m3::TypeStyle) -> HFONT {
    ui_font(dpi, style.size, style.weight)
}

pub(crate) fn ui_font(dpi: u32, size: i32, weight: i32) -> HFONT {
    let face = crate::hostsys::wide("Roboto");
    let font = unsafe {
        CreateFontW(
            -px(dpi, size),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        )
    };
    if font.0.is_null() {
        HFONT(unsafe { GetStockObject(DEFAULT_GUI_FONT) }.0)
    } else {
        font
    }
}


pub(crate) fn combo(parent: HWND, x: i32, y: i32, w: i32, field_h: i32, id: i32, font: &HFONT) {
    let Some(hwnd) = widget(parent, "COMBOBOX", "", combo_bits(), x, y, w, field_h, id, font) else {
        return;
    };
    flat_theme(hwnd);
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let _ = SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_BORDER.0) as i32);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !(WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0)) as i32);
    }
    fit_field_height(hwnd, field_h);
    install_field(hwnd);
}

/// A drop-down list sizes its closed field from the font, not from the
/// create height, so the selection item is grown until the field fills
/// the target.
fn fit_field_height(hwnd: HWND, field_h: i32) {
    let set = |item: i32| unsafe {
        let _ = SendMessageW(hwnd, CB_SETITEMHEIGHT, Some(WPARAM(usize::MAX)), Some(LPARAM(item.max(1) as isize)));
    };
    let closed = || {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        rect.bottom - rect.top
    };
    let item = field_h - 6;
    set(item);
    let off = field_h - closed();
    if off != 0 {
        set(item + off);
    }
}

pub(crate) fn widget(parent: HWND, class: &str, text: &str, style: WINDOW_STYLE, x: i32, y: i32, w: i32, h: i32, id: i32, font: &HFONT) -> Option<HWND> {
    let class = crate::hostsys::wide(class);
    let text = crate::hostsys::wide(text);
    let menu = if id == 0 { None } else { Some(HMENU(id as isize as *mut std::ffi::c_void)) };
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class.as_ptr()),
            PCWSTR(text.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            Some(parent),
            menu,
            None,
            None,
        )
        .ok()?
    };
    unsafe {
        let _ = SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    }
    allow_window_theme(hwnd);
    Some(hwnd)
}

pub(crate) fn bits(extra: u32) -> WINDOW_STYLE {
    WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0 | extra)
}

pub(crate) fn combo_bits() -> WINDOW_STYLE {
    bits(WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32 | CBS_HASSTRINGS as u32)
}

pub(crate) fn child(parent: HWND, id: i32) -> Option<HWND> {
    unsafe { GetDlgItem(Some(parent), id).ok() }
}

pub(crate) fn add_string(hwnd: HWND, text: &str) {
    let wide = crate::hostsys::wide(text);
    unsafe {
        let _ = SendMessageW(hwnd, CB_ADDSTRING, None, Some(LPARAM(wide.as_ptr() as isize)));
    }
}

pub(crate) fn selection(hwnd: Option<HWND>) -> Option<usize> {
    let hwnd = hwnd?;
    let index = unsafe { SendMessageW(hwnd, CB_GETCURSEL, None, None).0 };
    if index < 0 {
        None
    } else {
        Some(index as usize)
    }
}

/// Apply `index` only when the stored value changed and the list is closed.
/// Returns false when the combo was left untouched because it is open, so the
/// caller keeps the previous shown value and retries after the list closes.
pub(crate) fn select_value(hwnd: Option<HWND>, index: Option<usize>, stored_changed: bool) -> bool {
    if !stored_changed {
        return true;
    }
    let Some(hwnd) = hwnd else {
        return true;
    };
    if combo_dropped(hwnd) {
        return false;
    }
    let wanted = index.map(|value| value as isize).unwrap_or(-1);
    let current = unsafe { SendMessageW(hwnd, CB_GETCURSEL, None, None).0 };
    if current != wanted {
        unsafe {
            let _ = SendMessageW(hwnd, CB_SETCURSEL, Some(WPARAM(wanted as usize)), None);
        }
    }
    true
}

pub(crate) fn combo_dropped(hwnd: HWND) -> bool {
    open_field() == Some(hwnd)
}

/// A STATIC repaints itself on every SetWindowText, so the timer only sets
/// text that differs.
pub(crate) fn set_text(hwnd: Option<HWND>, text: &str) {
    let Some(hwnd) = hwnd else {
        return;
    };
    let wide = crate::hostsys::wide(text);
    unsafe {
        let mut current = vec![0u16; wide.len() + 1];
        let n = GetWindowTextW(hwnd, &mut current).max(0) as usize;
        if current[..n] == wide[..wide.len() - 1] {
            return;
        }
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

pub(crate) fn px(dpi: u32, value: i32) -> i32 {
    value * dpi as i32 / 96
}

pub(crate) fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

pub(crate) fn remember_fonts(title: &HFONT, label: &HFONT, body: &HFONT) {
    let _ = FONTS.set(Fonts { title: title.0 as usize, label: label.0 as usize, body: body.0 as usize });
}

pub(crate) fn font_handle(pick: impl Fn(&Fonts) -> usize) -> HFONT {
    HFONT(FONTS.get().map(pick).unwrap_or(0) as *mut core::ffi::c_void)
}

pub(crate) fn draw_lines(dc: HDC, lines: &[(RECT, String)], font: HFONT, color: u32) {
    unsafe {
        let _ = SetTextColor(dc, COLORREF(color));
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(dc, HGDIOBJ(font.0)) };
        for (rect, text) in lines {
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut rect = *rect;
            if !wide.is_empty() {
                let _ = DrawTextW(dc, &mut wide, &mut rect, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
        }
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

pub(crate) fn flat_theme(hwnd: HWND) {
    let empty = [0u16];
    unsafe {
        let _ = SetWindowTheme(hwnd.0, empty.as_ptr(), empty.as_ptr());
    }
}


#[link(name = "user32")]
extern "system" {
    pub(crate) fn GetKeyState(key: i32) -> i16;
    pub(crate) fn SetCapture(hwnd: HWND) -> HWND;
    pub(crate) fn GetCapture() -> HWND;
    pub(crate) fn ReleaseCapture() -> i32;
    pub(crate) fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: i32) -> i32;
}


