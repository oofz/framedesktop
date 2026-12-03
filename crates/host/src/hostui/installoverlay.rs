//! Modal on the standalone window. One step, one filled button, both versions.
//! SteamVR does not create it. Settings controls stay hidden until the copy
//! finishes or the recorded client already matches.

use std::net::ToSocketAddrs;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};

use windows::Win32::Graphics::Gdi::{
    DrawTextW, FillRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, HDC, HFONT, HGDIOBJ, OPAQUE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::paint::{aa_gfx, drop_gfx, fill_round};
use super::widgets::owner_button;
use super::{
    background_brush, bits, brush, child, colors, flat_theme, m3, px, ui_font, widget, ID_ADD_SCREEN, ID_AUDIO,
    ID_ENCODER, ID_FPS, ID_LIGHT_MODE, ID_LINK_DEBUG, ID_MONITOR, ID_QUALITY, ID_REMOVE_SCREEN, ID_SETTINGS,
    ID_STARTUP, ID_STATUS, RADIUS,
};
use crate::control::ControlHub;
use crate::headsetinstall::{
    self, address_ok, layout_modal, log_line, metrics, mode_card_bottom, modal_required, packed_client, presence_of,
    run_and_wipe, this_pair, wrap_lines, ClientPresence, LiveTransport, MemoryPassword, ModalLayout, Operation, PairCheck,
    PairInput, Session, Step, StepView, Surface, NOTICE_COPY, NOTICE_PAIR, NOTICE_REMOVE, NOTICE_REMOVED,
    KEY_CLIENT_BUILD, KEY_CLIENT_PROTOCOL,
};

const ID_NEXT: i32 = 230;
const ID_VERB: i32 = 231;
const ID_ADDRESS: i32 = 232;
const ID_PASSWORD: i32 = 233;
const ES_PASSWORD: u32 = 0x0020;
const ES_AUTOHSCROLL: u32 = 0x0080;
const WM_INSTALL_DONE: u32 = WM_APP + 41;
const CLASS_NAME: &str = "FdInstall";

#[derive(Clone, Copy)]
struct Fonts {
    title: isize,
    body: isize,
    label: isize,
}

struct Ui {
    hwnd: isize,
    next: isize,
    verb: isize,
    address: isize,
    password: isize,
    parent: isize,
    session: Session,
    pair: PairInput,
    hub: std::sync::Arc<ControlHub>,
    dpi: u32,
    fonts: Fonts,
    resolving: Option<std::sync::mpsc::Receiver<Option<String>>>,
}

static UI: Mutex<Option<Ui>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Ui>> {
    UI.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn hwnd_of(bits: isize) -> HWND {
    HWND(bits as *mut core::ffi::c_void)
}

pub(crate) fn open_if_needed(parent: HWND, scene: bool, hub: &std::sync::Arc<ControlHub>) {
    let steamvr = scene || crate::state::OVERLAY_MODE.load(Ordering::Relaxed);
    let surface = if steamvr { Surface::SteamVr } else { Surface::Standalone };
    let pair = this_pair();
    let stored = hub.settings.lock().ok().map(|settings| {
        (
            settings.get(KEY_CLIENT_PROTOCOL).map(|value| value.to_string()),
            settings.get(KEY_CLIENT_BUILD).map(|value| value.to_string()),
        )
    });
    let (protocol, build) = stored.unwrap_or((None, None));
    let presence = presence_of(protocol.as_deref(), build.as_deref(), &pair);
    if !modal_required(surface, presence) {
        return;
    }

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
    let next = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, ID_NEXT, &body);
    let verb = widget(hwnd, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, ID_VERB, &body);
    let address = widget(hwnd, "EDIT", "", bits(WS_TABSTOP.0 | ES_AUTOHSCROLL), 0, 0, 10, 10, ID_ADDRESS, &body);
    let password = widget(hwnd, "EDIT", "", bits(WS_TABSTOP.0 | ES_PASSWORD | ES_AUTOHSCROLL), 0, 0, 10, 10, ID_PASSWORD, &body);
    let (Some(next), Some(verb), Some(address), Some(password)) = (next, verb, address, password) else {
        unsafe { let _ = DestroyWindow(hwnd); }
        return;
    };
    owner_button(next);
    owner_button(verb);
    flatten_edit(address);
    flatten_edit(password);

    let session = Session::start(headsetinstall::local_candidates(), presence);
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
            verb: verb.0 as isize,
            address: address.0 as isize,
            password: password.0 as isize,
            parent: parent.0 as isize,
            session,
            pair,
            hub: std::sync::Arc::clone(hub),
            dpi,
            fonts: Fonts { title: title_font.0 as isize, body: body.0 as isize, label: label_font.0 as isize },
            resolving: Some(rx),
        });
    }
    hide_settings(parent);
    sync_children();
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

pub(crate) fn keep_settings_covered(parent: HWND) {
    let overlay = {
        let guard = lock();
        guard.as_ref().filter(|ui| !ui.session.finished && ui.parent == parent.0 as isize).map(|ui| ui.hwnd)
    };
    let Some(overlay) = overlay else {
        return;
    };
    hide_settings(parent);
    unsafe {
        let _ = SetWindowPos(hwnd_of(overlay), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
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
    let sheet_open = super::SETTINGS_SHEET_OPEN.load(Ordering::Relaxed);
    for id in covered_ids() {
        if let Some(hwnd) = child(parent, id) {
            let flag = if matches!(id, ID_LIGHT_MODE | ID_STARTUP | ID_FPS) && !sheet_open { SW_HIDE } else { SW_SHOW };
            unsafe { let _ = ShowWindow(hwnd, flag); }
        }
    }
    super::redraw::invalidate_all(parent);
}

fn covered_ids() -> [i32; 13] {
    [
        ID_STATUS,
        ID_ENCODER,
        ID_MONITOR,
        ID_QUALITY,
        ID_AUDIO,
        ID_LIGHT_MODE,
        ID_STARTUP,
        ID_FPS,
        ID_ADD_SCREEN,
        ID_REMOVE_SCREEN,
        ID_LINK_DEBUG,
        ID_SETTINGS,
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
            on_done(wparam.0 != 0);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = lock().take();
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
    if let Some((dpi, fonts, view, layout)) = view {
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
                drop_gfx(gfx);
            }
        }
        let m = metrics(dpi);
        draw_block(dc, layout.step_count, &view.step_count(), m.label_size, m.label_line, m.slack, fonts.label, pal.on_surface_variant);
        draw_block(dc, layout.title, view.title, m.title_size, m.title_line, m.slack, fonts.title, pal.on_surface);
        draw_block(dc, layout.body, &view.body, m.body_size, m.body_line, m.slack, fonts.body, pal.on_surface_variant);
        let mut y = layout.versions.y;
        for line in &view.versions {
            let height = wrap_lines(line, (layout.versions.w - m.slack).max(1), |text| crate::font::regular().width(text, m.body_size as f32)).len().max(1) as i32
                * m.body_line;
            let rect = headsetinstall::PxRect { x: layout.versions.x, y, w: layout.versions.w, h: height };
            draw_block(dc, rect, line, m.body_size, m.body_line, m.slack, fonts.body, pal.on_surface_variant);
            y += height;
        }
    }
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &paint);
    }
}

fn paint_model(ui: &Ui) -> (u32, Fonts, StepView, ModalLayout) {
    let view = ui.session.view(&ui.pair);
    let m = metrics(ui.dpi);
    let (width, height) = client_size(ui.hwnd);
    let measure = |text: &str, size: i32| crate::font::regular().width(text, size as f32);
    let layout = layout_modal(width, height, &m, &view, &measure);
    (ui.dpi, Fonts { title: ui.fonts.title, body: ui.fonts.body, label: ui.fonts.label }, view, layout)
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
    if id != ID_NEXT && id != ID_VERB {
        return false;
    }
    let filled = id == ID_NEXT;
    let (label, font, dpi) = {
        let guard = lock();
        let Some(ui) = guard.as_ref() else {
            return false;
        };
        let view = ui.session.view(&ui.pair);
        let label = if filled { view.button.to_string() } else { view.verb.unwrap_or("").to_string() };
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
    if id == ID_VERB {
        on_verb();
    } else if id == ID_NEXT {
        on_primary();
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
    let launch = {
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
        if !ui.session.advance() {
            None
        } else if matches!(ui.session.operation, Operation::Install | Operation::Update)
            && (headsetinstall::check_pair(&ui.pair) != PairCheck::Accepted || packed_client().is_empty())
        {
            ui.session.notice = NOTICE_PAIR.to_string();
            ui.session.password.wipe();
            None
        } else {
            let mut secret = MemoryPassword::default();
            if let Some(text) = ui.session.password.expose() {
                secret.set(text);
            }
            ui.session.password.wipe();
            ui.session.busy = true;
            Some(Launch {
                hwnd: ui.hwnd,
                operation: ui.session.operation,
                address: ui.session.typed_address.clone(),
                secret,
                pair: ui.pair.clone(),
            })
        }
    };
    if let Some(launch) = launch {
        spawn_install(launch);
    }
    sync_children();
}

struct Launch {
    hwnd: isize,
    operation: Operation,
    address: String,
    secret: MemoryPassword,
    pair: PairInput,
}

fn spawn_install(launch: Launch) {
    std::thread::spawn(move || {
        let Launch { hwnd, operation, address, mut secret, pair } = launch;
        let bytes = packed_client();
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_and_wipe(operation, &address, &mut secret, bytes, &pair, &mut LiveTransport).is_ok()
        }))
        .unwrap_or(false);
        let _ = secret;
        unsafe {
            let _ = PostMessageW(Some(hwnd_of(hwnd)), WM_INSTALL_DONE, WPARAM(if ok { 1 } else { 0 }), LPARAM(0));
        }
    });
}

fn on_done(ok: bool) {
    let done = {
        let mut guard = lock();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        ui.session.busy = false;
        ui.session.password.wipe();
        let operation = ui.session.operation;
        let address = ui.session.typed_address.clone();
        if ok && operation != Operation::Remove {
            if let Ok(mut settings) = ui.hub.settings.lock() {
                headsetinstall::apply_client_record(&mut settings.values, operation, ui.pair.client.as_ref());
                settings.save();
            }
            ui.session.finished = true;
            ui.session.presence = ClientPresence::Compatible;
            crate::devlog::action(log_line(operation, &address, true));
            Some((hwnd_of(ui.parent), hwnd_of(ui.hwnd)))
        } else if ok {
            if let Ok(mut settings) = ui.hub.settings.lock() {
                headsetinstall::apply_client_record(&mut settings.values, Operation::Remove, None);
                settings.save();
            }
            ui.session.presence = ClientPresence::Absent;
            ui.session.operation = Operation::Install;
            ui.session.notice = NOTICE_REMOVED.to_string();
            crate::devlog::action(log_line(operation, &address, true));
            None
        } else {
            ui.session.notice = if operation == Operation::Remove { NOTICE_REMOVE } else { NOTICE_COPY }.to_string();
            crate::devlog::action(log_line(operation, &address, false));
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
        let view = ui.session.view(&ui.pair);
        let measure = |text: &str, size: i32| crate::font::regular().width(text, size as f32);
        let layout = layout_modal(width, height, &m, &view, &measure);
        ChildPlan {
            next: ui.next,
            verb: ui.verb,
            address: ui.address,
            password: ui.password,
            overlay: ui.hwnd,
            layout,
            show_address: ui.session.step == Step::ConfirmAddress,
            show_password: ui.session.step == Step::TypePassword,
            show_verb: view.verb.is_some(),
        }
    };
    place(&plan);
    unsafe {
        let _ = super::InvalidateRect(hwnd_of(plan.overlay), std::ptr::null(), 0);
        let _ = super::InvalidateRect(hwnd_of(plan.next), std::ptr::null(), 0);
        let _ = super::InvalidateRect(hwnd_of(plan.verb), std::ptr::null(), 0);
    }
}

struct ChildPlan {
    next: isize,
    verb: isize,
    address: isize,
    password: isize,
    overlay: isize,
    layout: ModalLayout,
    show_address: bool,
    show_password: bool,
    show_verb: bool,
}

fn place(plan: &ChildPlan) {
    move_child(plan.next, plan.layout.button, true);
    if let Some(verb) = plan.layout.verb {
        move_child(plan.verb, verb, plan.show_verb);
    } else {
        unsafe { let _ = ShowWindow(hwnd_of(plan.verb), SW_HIDE); }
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

