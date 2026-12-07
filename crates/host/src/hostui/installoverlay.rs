//! Modal on the standalone window. One step at a time through setup, install,
//! and launch/pairing on the headset. SteamVR does not create it. Settings
//! controls stay hidden until the wizard finishes or the recorded client
//! already matches.

use std::net::ToSocketAddrs;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, FillRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HDC, HFONT, HGDIOBJ, OPAQUE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::paint::{aa_gfx, drop_gfx, fill_round};
use super::widgets::owner_button;
use super::{
    background_brush, bits, brush, child, colors, flat_theme, m3, px, type_font, ui_font, widget, ID_ADD_SCREEN,
    ID_AUDIO, ID_CHECK_UPDATE, ID_ENCODER, ID_FPS, ID_HEADSET_APP, ID_LIGHT_MODE, ID_LINK_DEBUG, ID_MONITOR,
    ID_QUALITY, ID_REMOVE_SCREEN, ID_SETTINGS, ID_STARTUP, ID_STATUS, ID_UPDATE, RADIUS,
};
use crate::control::ControlHub;
use crate::headsetinstall::{
    self, address_ok, debug_version_summary, layout_modal, log_line, merge_saved_address, metrics, mode_card_bottom,
    modal_required, packed_client, presence_of_record, run_and_wipe, this_pair, wrap_lines, ClientPresence,
    HostKeyPolicy, InstallError, InstallOutcome, LiveTransport, MemoryPassword, ModalLayout, Operation, PairCheck,
    PairInput, Session, Step, StepView, Surface, KEY_CLIENT_ADDRESS, KEY_CLIENT_BUILD, KEY_CLIENT_PROTOCOL,
    KEY_CLIENT_SETUP, NOTICE_PAIR,
};

const ID_NEXT: i32 = 230;
const ID_VERB: i32 = 231;
const ID_ADDRESS: i32 = 232;
const ID_PASSWORD: i32 = 233;
const ID_AUX: i32 = 234;
const ID_CANCEL: i32 = 235;
const ES_PASSWORD: u32 = 0x0020;
const ES_AUTOHSCROLL: u32 = 0x0080;
const WM_INSTALL_DONE: u32 = WM_APP + 41;
const CLASS_NAME: &str = "FdInstall";

#[derive(Clone, Copy)]
struct Fonts {
    title: isize,
    body: isize,
    label: isize,
    digit: isize,
}

struct Ui {
    hwnd: isize,
    next: isize,
    aux: isize,
    verb: isize,
    cancel: isize,
    address: isize,
    password: isize,
    parent: isize,
    session: Session,
    pair: PairInput,
    pair_code: String,
    hub: std::sync::Arc<ControlHub>,
    dpi: u32,
    fonts: Fonts,
    resolving: Option<std::sync::mpsc::Receiver<Option<String>>>,
    pending_result: Option<Result<InstallOutcome, InstallError>>,
}

static UI: Mutex<Option<Ui>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Ui>> {
    UI.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn hwnd_of(bits: isize) -> HWND {
    HWND(bits as *mut core::ffi::c_void)
}

fn load_record(hub: &ControlHub, pair: &PairInput) -> (ClientPresence, Option<String>) {
    let stored = hub.settings.lock().ok().map(|settings| {
        (
            settings.get(KEY_CLIENT_PROTOCOL).map(|value| value.to_string()),
            settings.get(KEY_CLIENT_BUILD).map(|value| value.to_string()),
            settings.get(KEY_CLIENT_SETUP).map(|value| value.to_string()),
            settings.get(KEY_CLIENT_ADDRESS).map(|value| value.to_string()),
        )
    });
    let (protocol, build, setup, saved_addr) = stored.unwrap_or((None, None, None, None));
    let mut presence = presence_of_record(protocol.as_deref(), build.as_deref(), setup.as_deref(), pair);
    if presence == ClientPresence::Compatible && crate::state::headset_update_available() {
        presence = ClientPresence::Mismatch;
    }
    (presence, saved_addr)
}

pub(crate) fn open_if_needed(parent: HWND, scene: bool, hub: &std::sync::Arc<ControlHub>) {
    let steamvr = scene || crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
    let surface = if steamvr { Surface::SteamVr } else { Surface::Standalone };
    let pair = this_pair();
    let (presence, saved_addr) = load_record(hub, &pair);
    if !modal_required(surface, presence) {
        return;
    }
    open_overlay(parent, hub, pair, presence, saved_addr, false);
}

/// Opens the headset app manager on demand from Settings -> Headset app,
/// allowing reinstall, update, address change, or removal at any time.
pub(crate) fn open_manual(parent: HWND, hub: &std::sync::Arc<ControlHub>) {
    if lock().is_some() {
        return;
    }
    let pair = this_pair();
    let (presence, saved_addr) = load_record(hub, &pair);
    open_overlay(parent, hub, pair, presence, saved_addr, true);
}

fn open_overlay(
    parent: HWND,
    hub: &std::sync::Arc<ControlHub>,
    pair: PairInput,
    presence: ClientPresence,
    saved_addr: Option<String>,
    manual: bool,
) {
    register_class();
    let dpi = unsafe { GetDpiForWindow(parent) }.max(96);
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(parent, &mut client);
    }
    let top = mode_card_bottom(dpi);
    let width = client.right.max(0);
    let height = (client.bottom - top).max(0);
    let class = crate::hostsys::wide(CLASS_NAME);
    let title = crate::hostsys::wide("");
    let style = WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0);
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            0,
            top,
            width,
            height,
            Some(parent),
            None,
            None,
            None,
        )
    }) else {
        return;
    };

    let body = ui_font(dpi, 14, 400);
    let title_font = ui_font(dpi, 22, 400);
    let label_font = ui_font(dpi, 12, 500);
    let digit_font = type_font(dpi, m3::HEADLINE_MEDIUM);
    let next = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, ID_NEXT, &body);
    let aux = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, ID_AUX, &body);
    let verb = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, ID_VERB, &body);
    let cancel = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, ID_CANCEL, &body);
    let address = widget(hwnd, "EDIT", "", bits(WS_TABSTOP.0 | ES_AUTOHSCROLL), 0, 0, 10, 10, ID_ADDRESS, &body);
    let password = widget(hwnd, "EDIT", "", bits(WS_TABSTOP.0 | ES_PASSWORD | ES_AUTOHSCROLL), 0, 0, 10, 10, ID_PASSWORD, &body);
    let (Some(next), Some(aux), Some(verb), Some(cancel), Some(address), Some(password)) =
        (next, aux, verb, cancel, address, password)
    else {
        unsafe { let _ = DestroyWindow(hwnd); }
        return;
    };
    owner_button(next);
    owner_button(aux);
    owner_button(verb);
    owner_button(cancel);
    flatten_edit(address);
    flatten_edit(password);

    let candidates = merge_saved_address(headsetinstall::local_candidates(), saved_addr.as_deref());
    crate::devlog::action(format!(
        "install overlay opened (manual={manual}, presence={presence:?}, {}, candidates={:?})",
        debug_version_summary(&pair),
        candidates.iter().map(|c| c.address.as_str()).collect::<Vec<_>>()
    ));
    let session = if manual {
        Session::start_manual(candidates, presence)
    } else {
        Session::start(candidates, presence)
    };
    let initial = session.typed_address.clone();
    set_window_text(address, &initial);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(resolve_frame());
    });
    {
        let mut guard = lock();
        *guard = Some(Ui {
            hwnd: hwnd.0 as isize,
            next: next.0 as isize,
            aux: aux.0 as isize,
            verb: verb.0 as isize,
            cancel: cancel.0 as isize,
            address: address.0 as isize,
            password: password.0 as isize,
            parent: parent.0 as isize,
            session,
            pair,
            pair_code: String::new(),
            hub: std::sync::Arc::clone(hub),
            dpi,
            fonts: Fonts {
                title: title_font.0 as isize,
                body: body.0 as isize,
                label: label_font.0 as isize,
                digit: digit_font.0 as isize,
            },
            resolving: Some(rx),
            pending_result: None,
        });
    }
    hide_settings(parent);
    sync_children();
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        if let Some(ui) = lock().as_ref() {
            if ui.session.step == Step::TypePassword {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd_of(ui.password)));
            } else if ui.session.step == Step::ConfirmAddress {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd_of(ui.address)));
            }
        }
    }
}

pub(crate) fn sync_live_state(parent: HWND, pair_code: &str, connected: bool) {
    let pairing_required = crate::state::PAIRING_REQUIRED.load(Ordering::Relaxed);
    let (close_target, repaint, keep_overlay) = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut().filter(|ui| !ui.session.finished && ui.parent == parent.0 as isize) else {
            return;
        };
        let mut changed = false;
        if ui.pair_code != pair_code {
            ui.pair_code = pair_code.to_string();
            if ui.session.step == Step::LaunchAndPair {
                changed = true;
            }
        }
        let was_waiting = ui.session.paired_waiting_connect;
        let auto_finished = ui.session.on_connection_update(connected, pairing_required);
        if ui.session.paired_waiting_connect != was_waiting {
            changed = true;
        }
        if auto_finished {
            (Some((hwnd_of(ui.parent), hwnd_of(ui.hwnd))), false, None)
        } else {
            (None, changed, Some(ui.hwnd))
        }
    };
    if let Some((parent_hwnd, overlay_hwnd)) = close_target {
        reveal_settings(parent_hwnd);
        unsafe { let _ = DestroyWindow(overlay_hwnd); }
        return;
    }
    if repaint {
        sync_children();
    }
    if let Some(overlay) = keep_overlay {
        hide_settings(parent);
        unsafe {
            let _ = SetWindowPos(hwnd_of(overlay), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

fn hide_settings(parent: HWND) {
    for id in covered_ids() {
        if let Some(hwnd) = child(parent, id) {
            unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
        }
    }
}

fn reveal_settings(parent: HWND) {
    super::apply_sheet_visibility(parent);
    super::redraw::invalidate_all(parent);
}

fn covered_ids() -> [i32; 16] {
    [
        ID_STATUS,
        ID_ENCODER,
        ID_MONITOR,
        ID_QUALITY,
        ID_AUDIO,
        ID_LIGHT_MODE,
        ID_STARTUP,
        ID_FPS,
        ID_CHECK_UPDATE,
        ID_HEADSET_APP,
        ID_ADD_SCREEN,
        ID_REMOVE_SCREEN,
        ID_LINK_DEBUG,
        ID_SETTINGS,
        ID_UPDATE,
        super::paircode::ID_PAIR_CODE,
    ]
}

fn register_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let class = crate::hostsys::wide(CLASS_NAME);
        let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(install_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            hbrBackground: background_brush(),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
    });
}

fn flatten_edit(hwnd: HWND) {
    flat_theme(hwnd);
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let _ = SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_BORDER.0) as i32);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !(WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0)) as i32);
    }
}

unsafe extern "system" fn install_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_DRAWITEM => {
            if paint_button(lparam) {
                LRESULT(1)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_COMMAND => {
            on_command(wparam);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let pal = m3::current();
            let dc = HDC(wparam.0 as *mut core::ffi::c_void);
            let _ = SetTextColor(dc, COLORREF(pal.on_surface));
            let _ = SetBkColor(dc, COLORREF(pal.surface_container_high));
            let _ = SetBkMode(dc, OPAQUE);
            LRESULT(brush(colors().field).0 as isize)
        }
        WM_INSTALL_DONE => {
            on_done();
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(ui) = lock().take() {
                unsafe {
                    use windows::Win32::Graphics::Gdi::DeleteObject;
                    if ui.fonts.digit != 0 {
                        let _ = DeleteObject(HGDIOBJ(ui.fonts.digit as *mut core::ffi::c_void));
                    }
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn paint(hwnd: HWND) {
    let mut paint = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
    let dc = unsafe { windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut paint) };
    let view = {
        let mut guard = lock();
        if let Some(ui) = guard.as_mut() {
            poll_resolve(ui);
            Some(paint_model(ui))
        } else {
            None
        }
    };
    if let Some((dpi, fonts, view, layout, busy)) = view {
        let pal = m3::current();
        unsafe {
            let _ = FillRect(dc, &paint.rcPaint, background_brush());
            if let Some(gfx) = aa_gfx(dc) {
                let radius = px(dpi, RADIUS);
                fill_round(gfx, layout.card.x, layout.card.y, layout.card.right(), layout.card.bottom(), radius, pal.surface_container);
                if let Some(field) = layout.field {
                    let field_radius = px(dpi, 8);
                    fill_round(gfx, field.x, field.y, field.right(), field.bottom(), field_radius, pal.surface_container_high);
                }
                if let Some(code_rect) = layout.pair_code {
                    let digits: Vec<char> = view.pair_code.chars().collect();
                    let cells = code_cell_rects(dpi, code_rect, digits.len());
                    let cell_radius = px(dpi, m3::SHAPE_M);
                    for cell in &cells {
                        fill_round(gfx, cell.left, cell.top, cell.right, cell.bottom, cell_radius, pal.primary_container);
                    }
                }
                drop_gfx(gfx);
            }
        }
        let m = metrics(dpi);
        let body_color = if view.body_is_error {
            pal.error
        } else if busy {
            pal.on_surface
        } else {
            pal.on_surface_variant
        };
        draw_block(dc, layout.step_count, &view.step_count(), m.label_size, m.label_line, m.slack, fonts.label, pal.on_surface_variant);
        draw_block(dc, layout.title, view.title, m.title_size, m.title_line, m.slack, fonts.title, pal.on_surface);
        draw_block(dc, layout.body, &view.body, m.body_size, m.body_line, m.slack, fonts.body, body_color);
        if let Some(code_rect) = layout.pair_code {
            draw_pair_code_digits(dc, dpi, code_rect, &view.pair_code, fonts.digit, pal.on_primary_container);
        }
        if let (Some(hint_rect), Some(hint)) = (layout.pair_hint, view.pair_hint) {
            draw_block(dc, hint_rect, hint, m.label_size, m.label_line, m.slack, fonts.label, pal.on_surface_variant);
        }
    }
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &paint);
    }
}

fn code_cell_rects(dpi: u32, area: headsetinstall::PxRect, digits: usize) -> Vec<RECT> {
    if digits == 0 {
        return Vec::new();
    }
    const GROUP: usize = 3;
    let groups = digits.div_ceil(GROUP).max(1);
    let gap = px(dpi, m3::SPACE_2);
    let group_gap = px(dpi, m3::SPACE_3 * 2);
    let gaps = digits.saturating_sub(groups) as i32 * gap + (groups as i32 - 1) * group_gap;
    let cell_w = ((area.w - gaps) / digits as i32).max(1);
    let used = cell_w * digits as i32 + gaps;
    let mut x = area.x + (area.w - used) / 2;
    let mut cells = Vec::with_capacity(digits);
    for index in 0..digits {
        if index > 0 {
            x += if index % GROUP == 0 { group_gap } else { gap };
        }
        cells.push(RECT { left: x, top: area.y, right: x + cell_w, bottom: area.bottom() });
        x += cell_w;
    }
    cells
}

fn draw_pair_code_digits(dc: HDC, dpi: u32, area: headsetinstall::PxRect, code: &str, font: isize, color: u32) {
    let digits: Vec<char> = code.chars().collect();
    let cells = code_cell_rects(dpi, area, digits.len());
    unsafe {
        let _ = SetBkMode(dc, windows::Win32::Graphics::Gdi::TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(color));
        let font = HFONT(font as *mut core::ffi::c_void);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(dc, HGDIOBJ(font.0)) };
        for (digit, cell) in digits.iter().zip(&cells) {
            let mut glyph: Vec<u16> = digit.to_string().encode_utf16().collect();
            let mut target = *cell;
            let _ = DrawTextW(dc, &mut glyph, &mut target, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        }
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

fn paint_model(ui: &Ui) -> (u32, Fonts, StepView, ModalLayout, bool) {
    let view = ui.session.view(&ui.pair_code);
    let m = metrics(ui.dpi);
    let (width, height) = client_size(ui.hwnd);
    let measure = |text: &str, size: i32| crate::font::regular().width(text, size as f32);
    let layout = layout_modal(width, height, &m, &view, &measure);
    (ui.dpi, ui.fonts, view, layout, ui.session.busy)
}

fn draw_block(dc: HDC, rect: headsetinstall::PxRect, text: &str, size: i32, line: i32, slack: i32, font: isize, color: u32) {
    let lines = wrap_lines(text, (rect.w - slack).max(1), |item| crate::font::regular().width(item, size as f32));
    unsafe {
        let _ = SetBkMode(dc, windows::Win32::Graphics::Gdi::TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(color));
        let font = HFONT(font as *mut core::ffi::c_void);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(dc, HGDIOBJ(font.0)) };
        for (index, line_text) in lines.iter().enumerate() {
            let mut wide: Vec<u16> = line_text.encode_utf16().collect();
            let mut area = RECT {
                left: rect.x,
                top: rect.y + index as i32 * line,
                right: rect.right(),
                bottom: rect.y + (index as i32 + 1) * line,
            };
            if !wide.is_empty() {
                let _ = DrawTextW(dc, &mut wide, &mut area, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
        }
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

fn paint_button(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    let draw = unsafe { &*(lparam.0 as *const super::DrawItem) };
    if draw.hdc.0.is_null() || draw.ctl_type != super::ODT_BUTTON {
        return false;
    }
    let id = draw.ctl_id as i32;
    if !matches!(id, ID_NEXT | ID_AUX | ID_VERB | ID_CANCEL) {
        return false;
    }
    let filled = id == ID_NEXT;
    let (label, font, dpi) = {
        let guard = lock();
        let Some(ui) = guard.as_ref() else {
            return false;
        };
        let view = ui.session.view(&ui.pair_code);
        let label = match id {
            ID_NEXT => view.button.to_string(),
            ID_AUX => view.aux.unwrap_or("").to_string(),
            ID_VERB => view.verb.unwrap_or("").to_string(),
            ID_CANCEL => view.cancel.unwrap_or("").to_string(),
            _ => String::new(),
        };
        (label, ui.fonts.body, ui.dpi)
    };
    let m = metrics(dpi);
    let pal = m3::current();
    unsafe {
        let _ = FillRect(draw.hdc, &draw.rc_item, brush(colors().card));
        let shape = draw.rc_item;
        if filled {
            if let Some(gfx) = aa_gfx(draw.hdc) {
                let radius = (shape.bottom - shape.top) / 2;
                fill_round(gfx, shape.left, shape.top, shape.right, shape.bottom, radius, pal.primary);
                drop_gfx(gfx);
            }
        }
        let _ = SetBkMode(draw.hdc, windows::Win32::Graphics::Gdi::TRANSPARENT);
        let color = if filled { pal.on_primary } else { pal.primary };
        let _ = SetTextColor(draw.hdc, COLORREF(color));
        let font = HFONT(font as *mut core::ffi::c_void);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(draw.hdc, HGDIOBJ(font.0)) };
        let mut text: Vec<u16> = label.encode_utf16().collect();
        let mut area = RECT {
            left: shape.left + m.button_pad_x,
            top: shape.top + m.button_pad_y,
            right: shape.right - m.button_pad_x,
            bottom: shape.bottom - m.button_pad_y,
        };
        if !text.is_empty() {
            let _ = DrawTextW(draw.hdc, &mut text, &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        }
        if !old.0.is_null() {
            let _ = SelectObject(draw.hdc, old);
        }
    }
    true
}

fn on_command(wparam: WPARAM) {
    let id = (wparam.0 & 0xffff) as i32;
    let notify = ((wparam.0 >> 16) & 0xffff) as u32;
    if notify != BN_CLICKED as u32 {
        return;
    }
    if id == ID_AUX {
        on_aux();
    } else if id == ID_VERB {
        on_verb();
    } else if id == ID_CANCEL {
        on_cancel();
    } else if id == ID_NEXT {
        on_primary();
    }
}

fn on_aux() {
    let address = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        if ui.session.busy {
            return;
        }
        ui.session.aux_action();
        Some((ui.address, ui.session.typed_address.clone()))
    };
    if let Some((edit, text)) = address {
        set_window_text(hwnd_of(edit), &text);
    }
    sync_children();
}

fn on_cancel() {
    let close = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        if ui.session.busy || !ui.session.dismissible {
            return;
        }
        ui.session.finished = true;
        Some((hwnd_of(ui.parent), hwnd_of(ui.hwnd)))
    };
    if let Some((parent, overlay)) = close {
        reveal_settings(parent);
        unsafe { let _ = DestroyWindow(overlay); }
    }
}

fn on_verb() {
    let address = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        if ui.session.busy {
            return;
        }
        if ui.session.step == Step::ConfirmAddress {
            ui.session.cycle_address();
            Some((ui.address, ui.session.typed_address.clone()))
        } else {
            ui.session.toggle_operation();
            None
        }
    };
    if let Some((edit, text)) = address {
        set_window_text(hwnd_of(edit), &text);
    }
    sync_children();
}

fn on_primary() {
    let (launch, close) = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        if ui.session.busy {
            return;
        }
        if ui.session.step == Step::ConfirmAddress {
            let text = window_text(ui.address);
            ui.session.set_address(&text);
        }
        if ui.session.step == Step::TypePassword {
            let mut text = take_secret(ui.password);
            ui.session.set_password(&text);
            zero_string(&mut text);
        }
        let should_run = ui.session.advance();
        if ui.session.finished {
            (None, Some((hwnd_of(ui.parent), hwnd_of(ui.hwnd))))
        } else if !should_run {
            (None, None)
        } else if matches!(ui.session.operation, Operation::Install | Operation::Update)
            && (headsetinstall::check_pair(&ui.pair) != PairCheck::Accepted || packed_client().is_empty())
        {
            ui.session.notice = NOTICE_PAIR.to_string();
            ui.session.notice_is_error = true;
            ui.session.password.wipe();
            (None, None)
        } else {
            let mut secret = MemoryPassword::default();
            if let Some(text) = ui.session.password.expose() {
                secret.set(text);
            }
            ui.session.password.wipe();
            ui.session.busy = true;
            ui.pending_result = None;
            (
                Some(Launch {
                    hwnd: ui.hwnd,
                    operation: ui.session.operation,
                    address: ui.session.typed_address.clone(),
                    policy: ui.session.host_key_policy(),
                    secret,
                    pair: ui.pair.clone(),
                }),
                None,
            )
        }
    };
    if let Some((parent, overlay)) = close {
        reveal_settings(parent);
        unsafe { let _ = DestroyWindow(overlay); }
        return;
    }
    if let Some(launch) = launch {
        spawn_install(launch);
    }
    sync_children();
}

struct Launch {
    hwnd: isize,
    operation: Operation,
    address: String,
    policy: HostKeyPolicy,
    secret: MemoryPassword,
    pair: PairInput,
}

fn spawn_install(launch: Launch) {
    std::thread::spawn(move || {
        let Launch { hwnd, operation, address, policy, mut secret, pair } = launch;
        let bytes = packed_client();
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut transport = LiveTransport::new(policy);
            run_and_wipe(operation, &address, &mut secret, bytes, &pair, &mut transport)
        })) {
            Ok(res) => res,
            Err(_) => {
                crate::devlog::error("headset installer worker panicked");
                Err(InstallError::Transport)
            }
        };
        let _ = secret;
        {
            let mut guard = lock();
            if let Some(ui) = guard.as_mut() {
                if ui.hwnd == hwnd {
                    ui.pending_result = Some(result);
                }
            }
        }
        unsafe {
            let _ = PostMessageW(Some(hwnd_of(hwnd)), WM_INSTALL_DONE, WPARAM(0), LPARAM(0));
        }
    });
}

fn on_done() {
    let done = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        let result = ui.pending_result.take().unwrap_or(Err(InstallError::Transport));
        let operation = ui.session.operation;
        let address = ui.session.typed_address.clone();
        if result.is_ok() {
            if let Ok(mut settings) = ui.hub.settings.lock() {
                let client = if operation == Operation::Remove { None } else { ui.pair.client.as_ref() };
                headsetinstall::apply_client_record(&mut settings.values, operation, client);
                headsetinstall::apply_client_address(&mut settings.values, operation, &address);
                settings.save();
            }
            crate::devlog::action(log_line(operation, &address, &result));
        } else {
            crate::devlog::error(log_line(operation, &address, &result));
        }
        let finished = ui.session.apply_result(&result);
        if !finished && ui.session.step == Step::LaunchAndPair {
            let connected = crate::state::CLIENT_CONNECTED.load(Ordering::Relaxed);
            let pairing_required = crate::state::PAIRING_REQUIRED.load(Ordering::Relaxed);
            if pairing_required && !connected {
                ui.pair_code = ui
                    .hub
                    .pairing_code()
                    .or_else(|| ui.hub.open_pairing())
                    .unwrap_or_default();
            } else {
                ui.pair_code.clear();
            }
            if ui.session.on_connection_update(connected, pairing_required) {
                Some((hwnd_of(ui.parent), hwnd_of(ui.hwnd)))
            } else {
                None
            }
        } else if finished {
            Some((hwnd_of(ui.parent), hwnd_of(ui.hwnd)))
        } else {
            None
        }
    };
    if let Some((parent, overlay)) = done {
        reveal_settings(parent);
        unsafe { let _ = DestroyWindow(overlay); }
    } else {
        sync_children();
    }
}

fn sync_children() {
    let plan = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        poll_resolve(ui);
        let (width, height) = client_size(ui.hwnd);
        let m = metrics(ui.dpi);
        let view = ui.session.view(&ui.pair_code);
        let measure = |text: &str, size: i32| crate::font::regular().width(text, size as f32);
        let layout = layout_modal(width, height, &m, &view, &measure);
        ChildPlan {
            next: ui.next,
            aux: ui.aux,
            verb: ui.verb,
            cancel: ui.cancel,
            address: ui.address,
            password: ui.password,
            overlay: ui.hwnd,
            layout,
            show_address: ui.session.step == Step::ConfirmAddress,
            show_password: ui.session.step == Step::TypePassword,
            show_aux: view.aux.is_some(),
            show_verb: view.verb.is_some(),
            show_cancel: view.cancel.is_some(),
        }
    };
    place(&plan);
    unsafe {
        let _ = super::InvalidateRect(hwnd_of(plan.overlay), std::ptr::null(), 0);
        let _ = super::InvalidateRect(hwnd_of(plan.next), std::ptr::null(), 0);
        let _ = super::InvalidateRect(hwnd_of(plan.aux), std::ptr::null(), 0);
        let _ = super::InvalidateRect(hwnd_of(plan.verb), std::ptr::null(), 0);
        let _ = super::InvalidateRect(hwnd_of(plan.cancel), std::ptr::null(), 0);
    }
}

struct ChildPlan {
    next: isize,
    aux: isize,
    verb: isize,
    cancel: isize,
    address: isize,
    password: isize,
    overlay: isize,
    layout: ModalLayout,
    show_address: bool,
    show_password: bool,
    show_aux: bool,
    show_verb: bool,
    show_cancel: bool,
}

fn place(plan: &ChildPlan) {
    move_child(plan.next, plan.layout.button, true);
    if let Some(aux) = plan.layout.aux {
        move_child(plan.aux, aux, plan.show_aux);
    } else {
        unsafe { let _ = ShowWindow(hwnd_of(plan.aux), SW_HIDE); }
    }
    if let Some(verb) = plan.layout.verb {
        move_child(plan.verb, verb, plan.show_verb);
    } else {
        unsafe { let _ = ShowWindow(hwnd_of(plan.verb), SW_HIDE); }
    }
    if let Some(cancel) = plan.layout.cancel {
        move_child(plan.cancel, cancel, plan.show_cancel);
    } else {
        unsafe { let _ = ShowWindow(hwnd_of(plan.cancel), SW_HIDE); }
    }
    if let Some(edit) = plan.layout.field_edit {
        move_child(plan.address, edit, plan.show_address);
        move_child(plan.password, edit, plan.show_password);
    } else {
        unsafe {
            let _ = ShowWindow(hwnd_of(plan.address), SW_HIDE);
            let _ = ShowWindow(hwnd_of(plan.password), SW_HIDE);
        }
    }
}

fn move_child(hwnd: isize, rect: headsetinstall::PxRect, show: bool) {
    unsafe {
        let _ = SetWindowPos(hwnd_of(hwnd), None, rect.x, rect.y, rect.w.max(1), rect.h.max(1), SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = ShowWindow(hwnd_of(hwnd), if show { SW_SHOW } else { SW_HIDE });
    }
}

fn poll_resolve(ui: &mut Ui) {
    let Some(rx) = ui.resolving.as_ref() else {
        return;
    };
    let Ok(found) = rx.try_recv() else {
        return;
    };
    ui.resolving = None;
    let Some(ip) = found.filter(|ip| address_ok(ip)) else {
        return;
    };
    if ui.session.candidates.iter().any(|candidate| candidate.address == ip) {
        return;
    }
    let candidate = headsetinstall::Candidate { address: ip, source: headsetinstall::Source::Hostname };
    if let Some(index) = ui.session.candidates.iter().position(|candidate| candidate.address == "frame") {
        ui.session.candidates.insert(index, candidate);
    } else {
        ui.session.candidates.push(candidate);
    }
}

fn client_size(hwnd: isize) -> (i32, i32) {
    let mut rect = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd_of(hwnd), &mut rect);
    }
    (rect.right.max(1), rect.bottom.max(1))
}

fn window_text(hwnd: isize) -> String {
    let mut buf = vec![0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd_of(hwnd), &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

fn take_secret(hwnd: isize) -> String {
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetWindowTextW(hwnd_of(hwnd), &mut buf) }.max(0) as usize;
    let n = n.min(buf.len());
    let text = String::from_utf16_lossy(&buf[..n]);
    for unit in &mut buf {
        *unit = 0;
    }
    set_window_text(hwnd_of(hwnd), "");
    text
}

fn set_window_text(hwnd: HWND, text: &str) {
    let wide = crate::hostsys::wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

fn zero_string(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    for byte in &mut bytes {
        *byte = 0;
    }
}

fn resolve_frame() -> Option<String> {
    let addrs = ("frame", 22).to_socket_addrs().ok()?;
    addrs.into_iter().find_map(|addr| match addr.ip() {
        std::net::IpAddr::V4(ip) => Some(ip.to_string()),
        std::net::IpAddr::V6(_) => None,
    })
}
