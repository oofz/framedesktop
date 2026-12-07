use std::sync::atomic::Ordering;
use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DrawTextW, EndPaint, FillRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::Graphics::GdiPlus::{
    FillModeAlternate, GdipAddPathArcI, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath,
    GdipDeletePen, GdipDrawPath, GdipFillEllipseI, GdipFillPath, GdipSetPixelOffsetMode,
    GdipSetSmoothingMode, GdiplusStartup, GdiplusStartupInput, GpBrush, GpGraphics, GpPath,
    PixelOffsetModeHalf, SmoothingModeAntiAlias8x8, UnitPixel,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCSTR, PCWSTR};

use super::menu::*;
use super::widgets::*;
use super::*;

/// Keyboard focus only. Windows sets `ODS_NOFOCUSRECT` while focus came from the mouse.
fn keyboard_focus(draw: &DrawItem) -> bool {
    draw.item_state & ODS_FOCUS != 0 && draw.item_state & ODS_NOFOCUSRECT == 0
}

fn control_state(draw: &DrawItem, pressed: bool) -> m3::State {
    m3::State::of(hovered(draw.hwnd_item), keyboard_focus(draw), pressed)
}

/// The 40 dp button drawn centered in its 48 dp target.
pub(crate) fn button_shape(rc: RECT, dpi: u32) -> RECT {
    let h = px(dpi, m3::BUTTON_H).min(rc.bottom - rc.top);
    let top = rc.top + (rc.bottom - rc.top - h) / 2;
    RECT { left: rc.left + 1, top, right: rc.right - 1, bottom: top + h }
}

fn focus_ring(gfx: *mut GpGraphics, shape: RECT, radius: i32, dpi: u32) {
    let pal = m3::current();
    let width = (dpi as f32 / 96.0) * m3::FOCUS_RING as f32;
    let pad = px(dpi, framedesktop_protocol::screen::SELECTION_PAD as i32);
    let inset = (width / 2.0).ceil() as i32 + pad;
    stroke_round(gfx, shape.left + inset, shape.top + inset, shape.right - inset, shape.bottom - inset, radius, width, pal.secondary);
}

fn centered_label(draw: &DrawItem, label: &str, color: u32) {
    unsafe {
        let _ = SetBkMode(draw.hdc, TRANSPARENT);
        let _ = SetTextColor(draw.hdc, COLORREF(color));
        let font = font_handle(|fonts| fonts.body);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(draw.hdc, HGDIOBJ(font.0)) };
        let mut text: Vec<u16> = label.encode_utf16().collect();
        let mut item = draw.rc_item;
        let _ = DrawTextW(draw.hdc, &mut text, &mut item, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        if !old.0.is_null() {
            let _ = SelectObject(draw.hdc, old);
        }
    }
}

/// Full-radius 40 dp button with its state layer and keyboard focus ring.
fn paint_button(draw: &DrawItem, label: &str, container: u32, content: u32) {
    paint_button_on(draw, label, colors().card, container, content);
}

fn paint_button_on(draw: &DrawItem, label: &str, bg: usize, container: u32, content: u32) {
    let state = control_state(draw, draw.item_state & ODS_SELECTED != 0);
    unsafe {
        let dpi = GetDpiForWindow(draw.hwnd_item).max(96);
        let _ = FillRect(draw.hdc, &draw.rc_item, brush(bg));
        let shape = button_shape(draw.rc_item, dpi);
        let radius = (shape.bottom - shape.top) / 2;
        if let Some(gfx) = aa_gfx(draw.hdc) {
            fill_round(gfx, shape.left, shape.top, shape.right, shape.bottom, radius, m3::state_layer(container, content, state));
            if state == m3::State::Focus {
                focus_ring(gfx, shape, radius, dpi);
            }
            drop_gfx(gfx);
        }
    }
    centered_label(draw, label, content);
}

pub(crate) fn paint_slider(draw: &DrawItem) {
    let pal = m3::current();
    let id = draw.ctl_id as i32;
    let (stops, value) = SLIDERS
        .lock()
        .ok()
        .and_then(|sliders| sliders.iter().find(|slider| slider.id == id).map(|slider| (slider.stops.max(1), slider.value)))
        .unwrap_or((1, 0));
    let dragging = unsafe { GetCapture() } == draw.hwnd_item;
    let state = control_state(draw, dragging);
    unsafe {
        let dpi = GetDpiForWindow(draw.hwnd_item).max(96);
        let _ = FillRect(draw.hdc, &draw.rc_item, brush(colors().card));
        let _ = SetBkMode(draw.hdc, TRANSPARENT);
        let _ = SetTextColor(draw.hdc, COLORREF(pal.on_surface));
        let font = font_handle(|fonts| fonts.body);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(draw.hdc, HGDIOBJ(font.0)) };
        let caption = slider_caption(id, value);
        let mut text: Vec<u16> = caption.encode_utf16().collect();
        let name_h = px(dpi, m3::BODY_MEDIUM.line);
        let mut name = draw.rc_item;
        name.bottom = name.top + name_h;
        let _ = DrawTextW(draw.hdc, &mut text, &mut name, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        let track_h = px(dpi, m3::SLIDER_TRACK).max(4);
        let thumb = px(dpi, m3::SLIDER_HANDLE);
        let halo = px(dpi, m3::BUTTON_H) / 2;
        let left = draw.rc_item.left + thumb / 2;
        let right = draw.rc_item.right - thumb / 2;
        let span = (right - left).max(1);
        let along = if stops <= 1 { 0 } else { (value.min(stops - 1) as i32 * span) / (stops as i32 - 1) };
        let center = left + along;
        let top = name.bottom + ((draw.rc_item.bottom - name.bottom) - track_h) / 2;
        if let Some(gfx) = aa_gfx(draw.hdc) {
            let y = top + track_h / 2;
            if state != m3::State::Rest {
                let ring = m3::state_layer(pal.surface_container, pal.primary, state);
                let reach = halo.min(draw.rc_item.bottom - y).max(thumb / 2);
                fill_ellipse(gfx, center - reach, y - reach, center + reach, y + reach, ring);
            }
            fill_round(gfx, left, top, right, top + track_h, track_h / 2, pal.outline_variant);
            if center > left {
                fill_round(gfx, left, top, center.max(left + track_h), top + track_h, track_h / 2, pal.primary);
            }
            let tick = px(dpi, m3::SPACE_1).max(2);
            for index in 0..stops {
                let x = if stops <= 1 { left } else { left + (index as i32 * span) / (stops as i32 - 1) };
                fill_ellipse(gfx, x - tick / 2, y - tick / 2, x + tick / 2, y + tick / 2, pal.on_surface_variant);
            }
            fill_ellipse(gfx, center - thumb / 2, y - thumb / 2, center + thumb / 2, y + thumb / 2, pal.primary);
            if state == m3::State::Focus {
                focus_ring(gfx, draw.rc_item, px(dpi, m3::SHAPE_S), dpi);
            }
            drop_gfx(gfx);
        }
        if !old.0.is_null() {
            let _ = SelectObject(draw.hdc, old);
        }
    }
}

pub(crate) fn paint_tonal(draw: &DrawItem) {
    let pal = m3::current();
    let label = match draw.ctl_id as i32 {
        ID_ADD_SCREEN => "Add screen",
        _ => "Remove screen",
    };
    paint_button(draw, label, pal.secondary_container, pal.on_secondary_container);
}

pub(crate) fn paint_settings_tab(draw: &DrawItem) {
    let pal = m3::current();
    if super::SETTINGS_SHEET_OPEN.load(Ordering::Relaxed) {
        paint_button(draw, "Settings", pal.primary_container, pal.on_primary_container);
    } else {
        paint_button(draw, "Settings", pal.surface_container_high, pal.on_surface);
    }
}

pub(crate) fn paint_headset_app(draw: &DrawItem) {
    let pal = m3::current();
    if crate::state::headset_update_available() {
        paint_button(draw, "Update headset app", pal.primary, pal.on_primary);
    } else {
        paint_button(draw, "Headset app", pal.secondary_container, pal.on_secondary_container);
    }
}

pub(crate) fn paint_check_update(draw: &DrawItem) {
    let pal = m3::current();
    let label = crate::updater::check_status().button_label();
    paint_button(draw, label, pal.secondary_container, pal.on_secondary_container);
}

pub(crate) fn paint_update(draw: &DrawItem) {
    let pal = m3::current();
    let state = crate::updater::snapshot();
    if let Some(label) = state.button_label() {
        let (container, content) = if state.is_prominent() {
            (pal.primary, pal.on_primary)
        } else {
            (pal.secondary_container, pal.on_secondary_container)
        };
        paint_button_on(draw, &label, colors().page, container, content);
        return;
    }
    let standalone = model_snapshot().is_some_and(|m| !m.scene && !m.overlay);
    if standalone && crate::state::headset_update_available() {
        paint_button_on(draw, "Update headset app", colors().page, pal.primary, pal.on_primary);
        return;
    }
    unsafe {
        let _ = FillRect(draw.hdc, &draw.rc_item, brush(colors().page));
    }
}

pub(crate) fn paint_mode(draw: &DrawItem) {
    let pal = m3::current();
    let label = if draw.ctl_id == ID_MODE_SCENE as u32 { "SteamVR" } else { "Standalone" };
    if mode_selected(draw.ctl_id as i32) {
        paint_button(draw, label, pal.primary_container, pal.on_primary_container);
    } else {
        paint_button(draw, label, pal.surface_container_high, pal.on_surface);
    }
}

fn mode_selected(id: i32) -> bool {
    let Some(model) = model_snapshot() else {
        return false;
    };
    if model.overlay {
        return false;
    }
    if id == ID_MODE_SCENE {
        model.scene
    } else {
        !model.scene
    }
}

pub(crate) fn paint_switch(draw: &DrawItem) {
    let pal = m3::current();
    let (label, on) = match draw.ctl_id as i32 {
        ID_LIGHT_MODE => ("Light mode", crate::state::LIGHT_MODE.load(Ordering::Relaxed)),
        ID_FPS => ("Show frame rate", crate::state::SHOW_FPS.load(Ordering::Relaxed)),
        ID_LINK_DEBUG => ("Connection details", super::linkview::enabled()),
        _ => ("Start with Windows", super::STARTUP_ON.load(Ordering::Relaxed)),
    };
    let state = control_state(draw, draw.item_state & ODS_SELECTED != 0);
    unsafe {
        let dpi = GetDpiForWindow(draw.hwnd_item).max(96);
        let _ = FillRect(draw.hdc, &draw.rc_item, brush(colors().card));
        let _ = SetTextColor(draw.hdc, COLORREF(pal.on_surface));
        let _ = SetBkMode(draw.hdc, TRANSPARENT);
        let font = font_handle(|fonts| fonts.body);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(draw.hdc, HGDIOBJ(font.0)) };
        let mut text: Vec<u16> = label.encode_utf16().collect();
        let track_w = px(dpi, TRACK_W);
        let track_h = px(dpi, TRACK_H);
        let mut label = draw.rc_item;
        label.right -= track_w + px(dpi, GAP);
        let (left, top, right, bottom) = framedesktop_protocol::screen::label_in_selection(
            label.left as f32,
            label.top as f32,
            label.right as f32,
            label.bottom as f32,
        );
        label.left = left.round() as i32;
        label.top = top.round() as i32;
        label.right = right.round() as i32;
        label.bottom = bottom.round() as i32;
        let _ = DrawTextW(draw.hdc, &mut text, &mut label, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        let halo = (px(dpi, m3::BUTTON_H) - track_h) / 2;
        let edge = px(dpi, 2).max(halo);
        let track = RECT {
            left: draw.rc_item.right - track_w - edge,
            top: (draw.rc_item.top + draw.rc_item.bottom - track_h) / 2,
            right: draw.rc_item.right - edge,
            bottom: 0,
        };
        let track = RECT { bottom: track.top + track_h, ..track };
        let pressed_thumb = state == m3::State::Pressed;
        let thumb = px(dpi, if pressed_thumb { 28 } else if on { 24 } else { 16 });
        let inset = (track_h - thumb) / 2;
        let thumb_x = if on { track.right - inset - thumb } else { track.left + inset };
        let thumb_y = track.top + inset;
        if let Some(gfx) = aa_gfx(draw.hdc) {
            let radius = track_h / 2;
            let cx = thumb_x + thumb / 2;
            let cy = thumb_y + thumb / 2;
            if state != m3::State::Rest {
                let reach = px(dpi, m3::BUTTON_H) / 2;
                let ring = m3::state_layer(pal.surface_container, if on { pal.primary } else { pal.on_surface }, state);
                fill_ellipse(gfx, cx - reach, cy - reach, cx + reach, cy + reach, ring);
            }
            if on {
                fill_round(gfx, track.left, track.top, track.right, track.bottom, radius, pal.primary);
            } else {
                let stroke = (dpi as f32 / 96.0) * 2.0;
                fill_round(gfx, track.left, track.top, track.right, track.bottom, radius, pal.surface_container_highest);
                stroke_round(gfx, track.left, track.top, track.right, track.bottom, radius, stroke, pal.outline);
            }
            let thumb_fill = if on { pal.on_primary } else { pal.outline };
            fill_ellipse(gfx, thumb_x, thumb_y, thumb_x + thumb, thumb_y + thumb, thumb_fill);
            if on {
                let s = dpi as f32 / 96.0;
                let pts = [
                    (cx - (4.5 * s).round() as i32, cy + (0.2 * s).round() as i32),
                    (cx - (1.2 * s).round() as i32, cy + (3.5 * s).round() as i32),
                    (cx + (4.8 * s).round() as i32, cy - (3.2 * s).round() as i32),
                ];
                super::sparkline::draw(gfx, &pts, (2.0 * s).max(1.5), pal.primary);
            }
            if state == m3::State::Focus {
                focus_ring(gfx, draw.rc_item, px(dpi, m3::SHAPE_S), dpi);
            }
            drop_gfx(gfx);
        }
        if !old.0.is_null() {
            let _ = SelectObject(draw.hdc, old);
        }
    }
}

/// Attribute 20 is applied first. Border, caption, and caption text are
/// best-effort; a failure there must not clear the dark/light frame state.
pub(crate) fn apply_window_frame(hwnd: HWND) {
    let light = crate::state::LIGHT_MODE.load(Ordering::Relaxed);
    let pal = m3::palette(light);
    unsafe {
        let dark_flag: i32 = if light { 0 } else { 1 };
        let _ = DwmSetWindowAttribute(
            hwnd.0,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_flag as *const i32 as *const core::ffi::c_void,
            std::mem::size_of_val(&dark_flag) as u32,
        );
        let caption = pal.surface;
        let text = pal.on_surface;
        let _ = DwmSetWindowAttribute(hwnd.0, DWMWA_BORDER_COLOR, &caption as *const u32 as *const core::ffi::c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd.0, DWMWA_CAPTION_COLOR, &caption as *const u32 as *const core::ffi::c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd.0, DWMWA_TEXT_COLOR, &text as *const u32 as *const core::ffi::c_void, 4);
    }
}

pub(crate) fn is_group_box(hwnd: HWND) -> bool {
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, &mut name) };
    if n <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&name[..n as usize]);
    if !class.eq_ignore_ascii_case("Button") {
        return false;
    }
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    style & 0xF == BS_GROUPBOX as u32
}

pub(crate) fn allow_window_theme(hwnd: HWND) {
    let light = crate::state::LIGHT_MODE.load(Ordering::Relaxed);
    unsafe {
        if let Ok(lib) = LoadLibraryW(PCWSTR(crate::hostsys::wide("uxtheme.dll").as_ptr())) {
            if let Some(allow) = GetProcAddress(lib, PCSTR(133usize as *const u8)) {
                let allow: unsafe extern "system" fn(*mut core::ffi::c_void, i32) -> i32 = std::mem::transmute(allow);
                let _ = allow(hwnd.0, if light { 0 } else { 1 });
            }
        }
        let theme = crate::hostsys::wide(if light { "Explorer" } else { "DarkMode_Explorer" });
        let _ = SetWindowTheme(hwnd.0, theme.as_ptr(), std::ptr::null());
    }
}

/// Draw and client fill stay here so main does not grow a WM_DRAWITEM arm.
pub(crate) fn subclass_settings(hwnd: HWND) {
    if PREV_PROC.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, settings_proc as *const () as usize as isize);
        if prev != 0 {
            PREV_PROC.store(prev, Ordering::SeqCst);
        }
    }
}

pub fn repaint(hwnd: HWND) {
    super::redraw::invalidate_all(hwnd);
}

/// Activation (the tray menu's SetForegroundWindow, a click from another
/// app) changes nothing drawn in the client area, so it must not repaint it.
pub(crate) unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_SHOWWINDOW {
        let result = call_prev(hwnd, msg, wparam, lparam);
        if wparam.0 != 0 {
            repaint(hwnd);
        }
        return result;
    }
    if msg == WM_KEYDOWN && wparam.0 == VK_ESCAPE_KEY as usize && open_field().is_some() {
        hide_menu();
        return LRESULT(0);
    }
    match msg {
        WM_DRAWITEM => {
            if paint_combo_item(lparam) {
                return LRESULT(1);
            }
        }
        WM_MEASUREITEM => {
            if measure_combo_item(hwnd, lparam) {
                return LRESULT(1);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            paint_settings(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    call_prev(hwnd, msg, wparam, lparam)
}

pub(crate) fn call_prev(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let prev = PREV_PROC.load(Ordering::SeqCst);
    unsafe {
        if prev == 0 {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let prev: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = std::mem::transmute(prev);
        CallWindowProcW(Some(prev), hwnd, msg, wparam, lparam)
    }
}

pub(crate) fn paint_settings(hwnd: HWND) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut paint);
        super::redraw::note(super::redraw::Event::Window);
        super::redraw::buffered(target, paint.rcPaint, |dc| draw_settings(hwnd, dc, &paint.rcPaint));
        let _ = EndPaint(hwnd, &paint);
    }
}

fn draw_settings(hwnd: HWND, dc: HDC, area: &RECT) {
    let pal = m3::current();
    unsafe {
        let _ = FillRect(dc, area, background_brush());
        let dpi = GetDpiForWindow(hwnd).max(96);
        let radius = px(dpi, RADIUS);
        if let Some(gfx) = aa_gfx(dc) {
            if let Ok(layout) = LAYOUT.lock() {
                for card in &layout.cards {
                    fill_round(gfx, card.left, card.top, card.right, card.bottom, radius, pal.surface_container);
                }
            }
            drop_gfx(gfx);
        }
        let _ = SetBkMode(dc, TRANSPARENT);
        if let Ok(layout) = LAYOUT.lock() {
            draw_lines(dc, &layout.titles, font_handle(|fonts| fonts.title), pal.on_surface);
            draw_lines(dc, &layout.labels, font_handle(|fonts| fonts.label), pal.on_surface_variant);
        }
    }
}

pub(crate) fn measure_combo_item(hwnd: HWND, lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    unsafe {
        let item = &mut *(lparam.0 as *mut MeasureItem);
        if item.ctl_type != ODT_COMBOBOX {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        item.item_height = px(dpi, FIELD_H).max(1) as u32;
        true
    }
}

pub(crate) fn paint_combo_item(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    let draw = unsafe { *(lparam.0 as *const DrawItem) };
    if draw.hdc.0.is_null() || draw.ctl_type != ODT_BUTTON {
        return false;
    }
    super::redraw::note(super::redraw::Event::Control(draw.ctl_id as i32));
    super::redraw::buffered(draw.hdc, draw.rc_item, |hdc| {
        let draw = DrawItem { hdc, ..draw };
        match draw.ctl_id as i32 {
            ID_QUALITY => paint_slider(&draw),
            ID_ADD_SCREEN | ID_REMOVE_SCREEN => paint_tonal(&draw),
            ID_HEADSET_APP => paint_headset_app(&draw),
            ID_CHECK_UPDATE => paint_check_update(&draw),
            ID_MODE_SCENE | ID_MODE_STREAM => paint_mode(&draw),
            ID_SETTINGS => paint_settings_tab(&draw),
            ID_UPDATE => paint_update(&draw),
            _ => paint_switch(&draw),
        }
    });
    true
}

pub(crate) fn choice_text(id: u32, index: u32) -> Option<String> {
    if index == u32::MAX {
        return None;
    }
    let encoder_codec = (id as i32 == ID_ENCODER).then(|| lock_model().codecs.get(index as usize).copied()).flatten();
    if encoder_codec == Some(framedesktop_protocol::CODEC_AV1) {
        if let Some(text) = crate::codeclabel::av1(crate::state::soft_av1_measured_fps(), crate::state::stream_fps()) {
            return Some(text);
        }
    }
    if encoder_codec == Some(framedesktop_protocol::CODEC_HEVC) {
        if let Some(text) = crate::codeclabel::hevc(crate::state::hevc_fps()) {
            return Some(text);
        }
    }
    let choices = CHOICES.lock().ok()?;
    let list = match id as i32 {
        ID_ENCODER => &choices.encoder,
        ID_MONITOR => &choices.monitor,
        ID_QUALITY => &choices.quality,
        ID_AUDIO => &choices.audio,
        _ => return None,
    };
    list.get(index as usize).cloned()
}

/// Why a choice cannot be picked right now, or `None` when it can.
/// An encoder the connected headset did not list is shown but cannot be picked.
pub(crate) fn choice_blocked(id: u32, index: u32) -> Option<&'static str> {
    if id as i32 != ID_ENCODER {
        return None;
    }
    let codec = lock_model().codecs.get(index as usize).copied()?;
    let client = crate::state::client_codecs();
    if !client.is_empty() && !client.contains(&codec) {
        Some("headset cannot decode")
    } else if crate::state::codec_too_slow(codec) && !crate::devlog::requested() {
        Some("too slow at this size")
    } else {
        None
    }
}

pub(crate) fn combo_item_text(hwnd: HWND, index: u32) -> Option<String> {
    if index == u32::MAX {
        return None;
    }
    unsafe {
        let len = SendMessageW(hwnd, CB_GETLBTEXTLEN, Some(WPARAM(index as usize)), None).0;
        if len <= 0 || len > 1024 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let wrote = SendMessageW(hwnd, CB_GETLBTEXT, Some(WPARAM(index as usize)), Some(LPARAM(buf.as_mut_ptr() as isize))).0;
        if wrote < 0 {
            return None;
        }
        buf.truncate(wrote as usize);
        Some(String::from_utf16_lossy(&buf))
    }
}

fn ensure_gdiplus() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..GdiplusStartupInput::default()
        };
        let mut token = 0usize;
        let _ = GdiplusStartup(&mut token, &input, std::ptr::null_mut());
    });
}

/// COLORREF is 0x00BBGGRR. GDI+ wants opaque 0xAARRGGBB.
pub(crate) fn argb(color: u32) -> u32 {
    let r = color & 0xFF;
    let g = (color >> 8) & 0xFF;
    let b = (color >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

pub(crate) fn aa_gfx(hdc: HDC) -> Option<*mut GpGraphics> {
    ensure_gdiplus();
    unsafe {
        let mut gfx = std::ptr::null_mut();
        if GdipCreateFromHDC(hdc, &mut gfx).0 != 0 || gfx.is_null() {
            return None;
        }
        let _ = GdipSetSmoothingMode(gfx, SmoothingModeAntiAlias8x8);
        let _ = GdipSetPixelOffsetMode(gfx, PixelOffsetModeHalf);
        Some(gfx)
    }
}

pub(crate) fn drop_gfx(gfx: *mut GpGraphics) {
    unsafe {
        let _ = GdipDeleteGraphics(gfx);
    }
}

fn round_path(left: i32, top: i32, right: i32, bottom: i32, radius: i32) -> Option<*mut GpPath> {
    let width = right - left;
    let height = bottom - top;
    if width < 2 || height < 2 {
        return None;
    }
    let diameter = radius.saturating_mul(2).clamp(1, width.min(height));
    unsafe {
        let mut path = std::ptr::null_mut();
        if GdipCreatePath(FillModeAlternate, &mut path).0 != 0 || path.is_null() {
            return None;
        }
        let _ = GdipAddPathArcI(path, left, top, diameter, diameter, 180.0, 90.0);
        let _ = GdipAddPathArcI(path, right - diameter, top, diameter, diameter, 270.0, 90.0);
        let _ = GdipAddPathArcI(path, right - diameter, bottom - diameter, diameter, diameter, 0.0, 90.0);
        let _ = GdipAddPathArcI(path, left, bottom - diameter, diameter, diameter, 90.0, 90.0);
        let _ = GdipClosePathFigure(path);
        Some(path)
    }
}

fn with_fill(color: u32, draw: impl FnOnce(*mut GpBrush)) {
    unsafe {
        let mut fill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb(color), &mut fill).0 != 0 || fill.is_null() {
            return;
        }
        draw(fill.cast());
        let _ = GdipDeleteBrush(fill.cast());
    }
}

pub(crate) fn fill_round(gfx: *mut GpGraphics, left: i32, top: i32, right: i32, bottom: i32, radius: i32, color: u32) {
    let Some(path) = round_path(left, top, right, bottom, radius) else {
        return;
    };
    with_fill(color, |brush| unsafe {
        let _ = GdipFillPath(gfx, brush, path);
    });
    unsafe {
        let _ = GdipDeletePath(path);
    }
}

fn stroke_round(gfx: *mut GpGraphics, left: i32, top: i32, right: i32, bottom: i32, radius: i32, width: f32, color: u32) {
    let Some(path) = round_path(left, top, right, bottom, radius) else {
        return;
    };
    unsafe {
        let mut pen = std::ptr::null_mut();
        if GdipCreatePen1(argb(color), width, UnitPixel, &mut pen).0 == 0 && !pen.is_null() {
            let _ = GdipDrawPath(gfx, pen, path);
            let _ = GdipDeletePen(pen);
        }
        let _ = GdipDeletePath(path);
    }
}

fn fill_ellipse(gfx: *mut GpGraphics, left: i32, top: i32, right: i32, bottom: i32, color: u32) {
    let width = (right - left).max(1);
    let height = (bottom - top).max(1);
    with_fill(color, |brush| unsafe {
        let _ = GdipFillEllipseI(gfx, brush, left, top, width, height);
    });
}
