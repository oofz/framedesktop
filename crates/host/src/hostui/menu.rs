#![allow(unused_imports)]

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, Ellipse, EndPaint, FillRect, GetStockObject, HOLLOW_BRUSH, LineTo, MoveToEx, NULL_PEN, PS_SOLID, Rectangle,
    RedrawWindow, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, SetWindowRgn, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_GUI_FONT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, FW_NORMAL, HBRUSH, HDC, HFONT, HGDIOBJ, OPAQUE, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};

use crate::control::ControlHub;
use crate::net::DEFAULT_BIND;

use super::*;
use super::widgets::*;

pub(crate) struct DropMenu {
    pub(crate) hwnd: usize,
    pub(crate) field: usize,
    pub(crate) hover: i32,
    pub(crate) count: i32,
    pub(crate) row: i32,
    pub(crate) pressed: bool,
}

pub(crate) fn hwnd_bits(hwnd: HWND) -> usize {
    hwnd.0 as usize
}

pub(crate) fn hwnd_of(bits: usize) -> HWND {
    HWND(bits as *mut core::ffi::c_void)
}

pub(crate) const VK_ESCAPE_KEY: i32 = 0x1B;
pub(crate) const VK_DOWN_KEY: i32 = 0x28;
pub(crate) const VK_F4_KEY: i32 = 0x73;
pub(crate) const VK_MENU_KEY: i32 = 0x12;
pub(crate) static DROP: Mutex<Option<DropMenu>> = Mutex::new(None);
pub(crate) static COMBO_PROC: AtomicIsize = AtomicIsize::new(0);

pub(crate) fn null_hwnd() -> HWND {
    HWND(std::ptr::null_mut())
}

pub(crate) fn is_list_box(hwnd: HWND) -> bool {
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, &mut name) };
    n > 0 && String::from_utf16_lossy(&name[..n as usize]).eq_ignore_ascii_case("ComboLBox")
        || n > 0 && String::from_utf16_lossy(&name[..n as usize]).eq_ignore_ascii_case("ListBox")
}

pub(crate) fn open_field() -> Option<HWND> {
    let slot = DROP.lock().ok()?;
    let menu = slot.as_ref()?;
    if menu.field == 0 || menu.hwnd == 0 {
        return None;
    }
    if unsafe { !IsWindowVisible(hwnd_of(menu.hwnd)).as_bool() } {
        return None;
    }
    Some(hwnd_of(menu.field))
}

/// Laser mouse stays off while the settings window or one of its menus has the user.
pub(crate) fn pointer_is_for_the_user() -> bool {
    if open_field().is_some() || action_visible() {
        return true;
    }
    let foreground = unsafe { GetForegroundWindow() };
    class_is_ours(foreground)
}

pub(crate) fn action_visible() -> bool {
    let Ok(slot) = ACTION.lock() else { return false };
    let Some(menu) = slot.as_ref() else { return false };
    menu.hwnd != 0 && !menu.rows.is_empty() && unsafe { IsWindowVisible(hwnd_of(menu.hwnd)).as_bool() }
}

pub(crate) fn class_is_ours(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut name = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut name) };
    if n <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&name[..n as usize]);
    class == "FrameDesktopHost" || class == "FdMenu" || class == "FdAction"
}

pub(crate) fn take_foreground(hwnd: HWND) {
    unsafe {
        use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        let foreground = GetForegroundWindow();
        let ours = GetCurrentThreadId();
        let theirs = GetWindowThreadProcessId(foreground, None);
        let attached = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}

pub(crate) fn mark_menu_pressed() {
    if let Ok(mut slot) = DROP.lock() {
        if let Some(menu) = slot.as_mut() {
            menu.pressed = true;
        }
    }
}

pub(crate) fn menu_pressed() -> bool {
    DROP.lock().ok().and_then(|slot| slot.as_ref().map(|menu| menu.pressed)).unwrap_or(false)
}

pub(crate) fn mark_action_pressed() {
    if let Ok(mut slot) = ACTION.lock() {
        if let Some(menu) = slot.as_mut() {
            menu.pressed = true;
        }
    }
}

pub(crate) fn action_pressed() -> bool {
    ACTION.lock().ok().and_then(|slot| slot.as_ref().map(|menu| menu.pressed)).unwrap_or(false)
}

pub(crate) fn install_field(hwnd: HWND) {
    unsafe {
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, field_proc as *const () as isize);
        if prev != 0 && COMBO_PROC.load(Ordering::SeqCst) == 0 {
            COMBO_PROC.store(prev, Ordering::SeqCst);
        }
    }
}

pub(crate) fn call_combo(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let prev = COMBO_PROC.load(Ordering::SeqCst);
    unsafe {
        if prev == 0 {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let prev: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = std::mem::transmute(prev);
        CallWindowProcW(Some(prev), hwnd, msg, wparam, lparam)
    }
}

pub(crate) fn alt_held() -> bool {
    unsafe { GetKeyState(VK_MENU_KEY) < 0 }
}

pub(crate) unsafe extern "system" fn field_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    track_hover(hwnd, msg);
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_PAINT {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut paint);
        super::redraw::note(super::redraw::Event::Field);
        super::redraw::buffered(target, paint.rcPaint, |dc| paint_field(hwnd, dc));
        let _ = EndPaint(hwnd, &paint);
        return LRESULT(0);
    }
    if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
        return LRESULT(0);
    }
    if msg == WM_LBUTTONUP {
        show_menu(hwnd);
        return LRESULT(0);
    }
    if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
        && (wparam.0 == VK_F4_KEY as usize || (wparam.0 == VK_DOWN_KEY as usize && alt_held()))
    {
        show_menu(hwnd);
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN && wparam.0 == VK_ESCAPE_KEY as usize && open_field().is_some() {
        hide_menu();
        return LRESULT(0);
    }
    if msg == CB_SHOWDROPDOWN {
        if wparam.0 == 0 {
            hide_menu();
        } else {
            show_menu(hwnd);
        }
        return LRESULT(1);
    }
    call_combo(hwnd, msg, wparam, lparam)
}

pub(crate) fn paint_field(hwnd: HWND, dc: HDC) {
    let pal = m3::current();
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let dpi = GetDpiForWindow(hwnd).max(96);
        let _ = FillRect(dc, &client, brush(colors().card));
        let open = open_field() == Some(hwnd);
        let state = m3::State::of(hovered(hwnd), open, false);
        let fill = CreateSolidBrush(COLORREF(m3::state_layer(pal.surface_container_high, pal.on_surface, state)));
        let diameter = px(dpi, m3::SHAPE_XS) * 2;
        let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let old_brush = SelectObject(dc, HGDIOBJ(fill.0));
        let _ = RoundRect(dc, client.left, client.top, client.right + 1, client.bottom + 1, diameter, diameter);
        let square = RECT { top: (client.top + client.bottom) / 2, ..client };
        let _ = FillRect(dc, &square, fill);
        let _ = SelectObject(dc, old_brush);
        let _ = SelectObject(dc, old_pen);
        let line = px(dpi, if open { 2 } else { 1 }).max(1);
        let indicator = CreateSolidBrush(COLORREF(if open { pal.primary } else { pal.on_surface_variant }));
        let _ = FillRect(dc, &RECT { top: client.bottom - line, ..client }, indicator);
        let _ = DeleteObject(HGDIOBJ(indicator.0));
        let _ = DeleteObject(HGDIOBJ(fill.0));
        let text = field_label(hwnd);
        let font = HFONT(SendMessageW(hwnd, WM_GETFONT, None, None).0 as *mut core::ffi::c_void);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(dc, HGDIOBJ(font.0)) };
        let _ = SetTextColor(dc, COLORREF(pal.on_surface));
        let _ = SetBkMode(dc, TRANSPARENT);
        if !text.is_empty() {
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut rect = client;
            rect.left += px(dpi, PAD);
            rect.right -= px(dpi, 28);
            let _ = DrawTextW(dc, &mut wide, &mut rect, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
        chevron(dc, &client, dpi);
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

pub(crate) fn field_label(field: HWND) -> String {
    let sel = unsafe { SendMessageW(field, CB_GETCURSEL, None, None).0 };
    if sel < 0 {
        String::new()
    } else {
        field_text_at(field, sel as u32)
    }
}

pub(crate) fn field_text_at(field: HWND, index: u32) -> String {
    let id = unsafe { GetDlgCtrlID(field) } as u32;
    choice_text(id, index).or_else(|| combo_item_text(field, index)).unwrap_or_default()
}

pub(crate) fn show_menu(field: HWND) {
    if open_field() == Some(field) {
        hide_menu();
        return;
    }
    hide_menu();
    let count = unsafe { SendMessageW(field, CB_GETCOUNT, None, None).0 };
    if count <= 0 {
        return;
    }
    let mut anchor = RECT::default();
    unsafe {
        if GetWindowRect(field, &mut anchor).is_err() {
            return;
        }
    }
    let dpi = unsafe { GetDpiForWindow(field).max(96) };
    let row = (anchor.bottom - anchor.top).max(px(dpi, FIELD_H));
    let width = (anchor.right - anchor.left).max(1);
    let height = row * count as i32;
    let (x, y) = place_menu(anchor, height, dpi);
    let hwnd = menu_hwnd(field);
    if hwnd.0.is_null() {
        return;
    }
    let current = unsafe { SendMessageW(field, CB_GETCURSEL, None, None).0.max(0) as i32 };
    if let Ok(mut slot) = DROP.lock() {
        if let Some(menu) = slot.as_mut() {
            menu.field = hwnd_bits(field);
            menu.hover = current;
            menu.count = count as i32;
            menu.row = row;
            menu.pressed = false;
        }
    }
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let diameter = px(dpi, m3::SHAPE_XS) * 2;
        let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
        if !rgn.is_invalid() {
            let _ = SetWindowRgn(hwnd, Some(rgn), true);
        }
        let _ = SetCapture(hwnd);
        take_foreground(hwnd);
        let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
        let _ = InvalidateRect(field, std::ptr::null(), 0);
    }
}

pub(crate) fn menu_top(anchor_top: i32, anchor_bottom: i32, height: i32, gap: i32, screen: i32) -> i32 {
    let mut y = anchor_bottom + gap;
    if y + height > screen - gap {
        let above = anchor_top - gap - height;
        if above >= gap {
            y = above;
        }
    }
    y
}

pub(crate) fn place_menu(anchor: RECT, height: i32, dpi: u32) -> (i32, i32) {
    let gap = px(dpi, 4).max(4);
    let screen = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    (anchor.left, menu_top(anchor.top, anchor.bottom, height, gap, screen))
}

pub(crate) fn hide_menu() {
    let (hwnd, field) = {
        let Ok(mut slot) = DROP.lock() else { return };
        let Some(menu) = slot.as_mut() else { return };
        let field = std::mem::take(&mut menu.field);
        (menu.hwnd, field)
    };
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd_of(hwnd), SW_HIDE);
        let _ = ReleaseCapture();
        if field != 0 {
            let _ = InvalidateRect(hwnd_of(field), std::ptr::null(), 0);
        }
    }
}

pub(crate) fn menu_hwnd(field: HWND) -> HWND {
    if let Ok(slot) = DROP.lock() {
        if let Some(menu) = slot.as_ref() {
            if menu.hwnd != 0 {
                return hwnd_of(menu.hwnd);
            }
        }
    }
    ensure_menu_class();
    let parent = unsafe { GetParent(field).unwrap_or_else(|_| null_hwnd()) };
    let name = crate::hostsys::wide("FdMenu");
    let empty = [0u16];
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(name.as_ptr()),
            PCWSTR(empty.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_CLIPSIBLINGS.0),
            0,
            0,
            10,
            10,
            Some(parent),
            None,
            None,
            None,
        )
    };
    let Ok(hwnd) = hwnd else { return null_hwnd() };
    if let Ok(mut slot) = DROP.lock() {
        *slot = Some(DropMenu { hwnd: hwnd_bits(hwnd), field: 0, hover: -1, count: 0, row: 1, pressed: false });
    }
    hwnd
}

pub(crate) fn ensure_menu_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let name = crate::hostsys::wide("FdMenu");
        let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
        let class = WNDCLASSW {
            style: CS_DROPSHADOW | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menu_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: HINSTANCE(instance.0),
            hIcon: HICON::default(),
            hCursor: cursor,
            hbrBackground: brush(colors().field),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(name.as_ptr()),
        };
        unsafe {
            let _ = RegisterClassW(&class);
        }
    });
}

pub(crate) unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_PAINT {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut paint);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        super::redraw::buffered(target, client, |dc| paint_menu(hwnd, dc));
        let _ = EndPaint(hwnd, &paint);
        return LRESULT(0);
    }
    if msg == WM_MOUSEMOVE {
        move_hover(signed_word(lparam.0, true));
        return LRESULT(0);
    }
    if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
        mark_menu_pressed();
        return LRESULT(0);
    }
    if msg == WM_LBUTTONUP {
        if menu_pressed() {
            pick(hwnd, signed_word(lparam.0, false), signed_word(lparam.0, true));
        }
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN && wparam.0 == VK_ESCAPE_KEY as usize {
        hide_menu();
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub(crate) fn signed_word(value: isize, high: bool) -> i32 {
    let bits = if high { (value >> 16) as u16 } else { value as u16 };
    bits as i16 as i32
}

pub(crate) fn move_hover(y: i32) {
    let hwnd = {
        let Ok(mut slot) = DROP.lock() else { return };
        let Some(menu) = slot.as_mut() else { return };
        if menu.row <= 0 {
            return;
        }
        let hover = y / menu.row;
        let id = unsafe { GetDlgCtrlID(hwnd_of(menu.field)) } as u32;
        let blocked = hover >= 0 && choice_blocked(id, hover as u32).is_some();
        if (0..menu.count).contains(&hover) && !blocked && menu.hover != hover {
            menu.hover = hover;
            menu.hwnd
        } else {
            return;
        }
    };
    unsafe {
        let _ = InvalidateRect(hwnd_of(hwnd), std::ptr::null(), 0);
    }
}

pub(crate) fn pick(hwnd: HWND, x: i32, y: i32) {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let inside = x >= 0 && y >= 0 && x < client.right && y < client.bottom;
    let (field, index) = {
        let Ok(slot) = DROP.lock() else {
            hide_menu();
            return;
        };
        let Some(menu) = slot.as_ref() else {
            hide_menu();
            return;
        };
        (hwnd_of(menu.field), if menu.row > 0 { y / menu.row } else { -1 })
    };
    let id = unsafe { GetDlgCtrlID(field) } as u32;
    if inside && index >= 0 && choice_blocked(id, index as u32).is_some() {
        return;
    }
    if !inside {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let target = unsafe { WindowFromPoint(pt) };
        hide_menu();
        if target != field && is_field(target) {
            show_menu(target);
        }
        return;
    }
    hide_menu();
    if index >= 0 {
        choose(field, index);
    }
}

pub(crate) fn choose(field: HWND, index: i32) {
    if index < 0 {
        return;
    }
    unsafe {
        let _ = SendMessageW(field, CB_SETCURSEL, Some(WPARAM(index as usize)), None);
        let _ = InvalidateRect(field, std::ptr::null(), 0);
        let Ok(parent) = GetParent(field) else { return };
        let id = GetDlgCtrlID(field) as usize;
        let wp = ((CBN_SELCHANGE as usize) << 16) | (id & 0xffff);
        let _ = SendMessageW(parent, WM_COMMAND, Some(WPARAM(wp)), Some(LPARAM(field.0 as isize)));
    }
}

pub(crate) fn is_field(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    matches!(unsafe { GetDlgCtrlID(hwnd) }, ID_ENCODER | ID_MONITOR | ID_QUALITY | ID_AUDIO)
}

pub(crate) fn paint_menu(hwnd: HWND, dc: HDC) {
    let pal = m3::current();
    let (count, row, hover, field) = {
        let Ok(slot) = DROP.lock() else { return };
        let Some(menu) = slot.as_ref() else { return };
        (menu.count, menu.row, menu.hover, hwnd_of(menu.field))
    };
    if row <= 0 {
        return;
    }
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let _ = FillRect(dc, &client, brush(colors().field));
        let dpi = GetDpiForWindow(hwnd).max(96);
        let font = HFONT(SendMessageW(field, WM_GETFONT, None, None).0 as *mut core::ffi::c_void);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(dc, HGDIOBJ(font.0)) };
        let _ = SetBkMode(dc, TRANSPARENT);
        let id = GetDlgCtrlID(field) as u32;
        let current = SendMessageW(field, CB_GETCURSEL, None, None).0 as i32;
        for index in 0..count {
            let mut item = RECT {
                left: 0,
                top: index * row,
                right: client.right,
                bottom: (index + 1) * row,
            };
            let blocked = choice_blocked(id, index as u32);
            let base = if index == current { pal.secondary_container } else { pal.surface_container_high };
            let content = if index == current { pal.on_secondary_container } else { pal.on_surface };
            let state = m3::State::of(index == hover && blocked.is_none(), false, false);
            let fill = m3::state_layer(base, content, state);
            if fill != pal.surface_container_high {
                let tint = CreateSolidBrush(COLORREF(fill));
                let _ = FillRect(dc, &item, tint);
                let _ = DeleteObject(HGDIOBJ(tint.0));
            }
            let mut text = field_text_at(field, index as u32);
            if text.is_empty() {
                continue;
            }
            let color = match blocked {
                Some(reason) => {
                    text = format!("{text} ({reason})");
                    m3::mix(base, content, m3::DISABLED_CONTENT)
                }
                None => content,
            };
            let _ = SetTextColor(dc, COLORREF(color));
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let pad = px(dpi, PAD);
            item.left += pad;
            item.right -= pad;
            let _ = DrawTextW(
                dc,
                &mut wide,
                &mut item,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        let old_pen = SelectObject(dc, HGDIOBJ(colors().outline_pen as *mut core::ffi::c_void));
        let old_brush = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
        let _ = Rectangle(dc, client.left, client.top, client.right, client.bottom);
        let _ = SelectObject(dc, old_brush);
        let _ = SelectObject(dc, old_pen);
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

pub struct ActionRow {
    pub label: String,
    pub id: usize,
    pub enabled: bool,
}

pub(crate) struct ActionMenu {
    pub(crate) hwnd: usize,
    pub(crate) owner: usize,
    pub(crate) hover: i32,
    pub(crate) row_h: i32,
    pub(crate) pressed: bool,
    pub(crate) rows: Vec<ActionRow>,
}

pub(crate) static ACTION: Mutex<Option<ActionMenu>> = Mutex::new(None);

pub fn show_action_menu(owner: HWND, x: i32, y: i32, rows: Vec<ActionRow>) {
    if rows.is_empty() {
        return;
    }
    hide_menu();
    hide_action_menu();
    let dpi = unsafe { GetDpiForWindow(owner).max(96) };
    let row_h = px(dpi, FIELD_H).max(1);
    let width = px(dpi, FIELD_W).max(1);
    let height = row_h * rows.len() as i32;
    let (x, y) = place_menu(RECT { left: x, top: y, right: x, bottom: y }, height, dpi);
    let hwnd = action_hwnd();
    if hwnd.0.is_null() {
        return;
    }
    if let Ok(mut slot) = ACTION.lock() {
        if let Some(menu) = slot.as_mut() {
            menu.owner = hwnd_bits(owner);
            menu.hover = -1;
            menu.row_h = row_h;
            menu.pressed = false;
            menu.rows = rows;
        }
    }
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let diameter = px(dpi, m3::SHAPE_XS) * 2;
        let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
        if !rgn.is_invalid() {
            let _ = SetWindowRgn(hwnd, Some(rgn), true);
        }
        let _ = SetCapture(hwnd);
        take_foreground(hwnd);
        let _ = InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

pub(crate) fn hide_action_menu() {
    let hwnd = {
        let Ok(mut slot) = ACTION.lock() else { return };
        let Some(menu) = slot.as_mut() else { return };
        menu.owner = 0;
        menu.rows.clear();
        menu.hwnd
    };
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd_of(hwnd), SW_HIDE);
        let _ = ReleaseCapture();
    }
}

pub(crate) fn action_hwnd() -> HWND {
    if let Ok(slot) = ACTION.lock() {
        if let Some(menu) = slot.as_ref() {
            if menu.hwnd != 0 {
                return hwnd_of(menu.hwnd);
            }
        }
    }
    ensure_action_class();
    let name = crate::hostsys::wide("FdAction");
    let empty = [0u16];
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(name.as_ptr()),
            PCWSTR(empty.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_CLIPSIBLINGS.0),
            0,
            0,
            10,
            10,
            None,
            None,
            None,
            None,
        )
    };
    let Ok(hwnd) = hwnd else { return null_hwnd() };
    if let Ok(mut slot) = ACTION.lock() {
        *slot = Some(ActionMenu { hwnd: hwnd_bits(hwnd), owner: 0, hover: -1, row_h: 1, pressed: false, rows: Vec::new() });
    }
    hwnd
}

pub(crate) fn ensure_action_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let name = crate::hostsys::wide("FdAction");
        let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
        let class = WNDCLASSW {
            style: CS_DROPSHADOW | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(action_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: HINSTANCE(instance.0),
            hIcon: HICON::default(),
            hCursor: cursor,
            hbrBackground: brush(colors().field),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(name.as_ptr()),
        };
        unsafe {
            let _ = RegisterClassW(&class);
        }
    });
}

pub(crate) unsafe extern "system" fn action_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        let dc = HDC(wparam.0 as *mut core::ffi::c_void);
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        let _ = FillRect(dc, &rect, brush(colors().field));
        return LRESULT(1);
    }
    if msg == WM_PAINT {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        paint_action_menu(hwnd, dc);
        let _ = EndPaint(hwnd, &paint);
        return LRESULT(0);
    }
    if msg == WM_MOUSEMOVE {
        move_action_hover(signed_word(lparam.0, true));
        return LRESULT(0);
    }
    if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
        mark_action_pressed();
        return LRESULT(0);
    }
    if msg == WM_LBUTTONUP || msg == WM_RBUTTONUP {
        if action_pressed() {
            pick_action(hwnd, signed_word(lparam.0, false), signed_word(lparam.0, true));
        }
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN && wparam.0 == VK_ESCAPE_KEY as usize {
        hide_action_menu();
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub(crate) fn move_action_hover(y: i32) {
    let hwnd = {
        let Ok(mut slot) = ACTION.lock() else { return };
        let Some(menu) = slot.as_mut() else { return };
        if menu.row_h <= 0 {
            return;
        }
        let hover = y / menu.row_h;
        let enabled = menu.rows.get(hover as usize).is_some_and(|row| row.enabled);
        if enabled && menu.hover != hover {
            menu.hover = hover;
            menu.hwnd
        } else {
            return;
        }
    };
    unsafe {
        let _ = InvalidateRect(hwnd_of(hwnd), std::ptr::null(), 0);
    }
}

pub(crate) fn pick_action(hwnd: HWND, x: i32, y: i32) {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let inside = x >= 0 && y >= 0 && x < client.right && y < client.bottom;
    let choice = {
        let Ok(slot) = ACTION.lock() else {
            hide_action_menu();
            return;
        };
        let Some(menu) = slot.as_ref() else {
            hide_action_menu();
            return;
        };
        let index = if menu.row_h > 0 { y / menu.row_h } else { -1 };
        let row = menu.rows.get(index as usize);
        if inside && row.is_some_and(|row| row.enabled) {
            Some((hwnd_of(menu.owner), row.unwrap().id))
        } else {
            None
        }
    };
    hide_action_menu();
    if let Some((owner, id)) = choice {
        if !owner.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(owner), WM_COMMAND, WPARAM(id & 0xffff), LPARAM(0));
            }
        }
    }
}

pub(crate) fn paint_action_menu(hwnd: HWND, dc: HDC) {
    let pal = m3::current();
    let snapshot = {
        let Ok(slot) = ACTION.lock() else { return };
        let Some(menu) = slot.as_ref() else { return };
        (menu.row_h, menu.hover, menu.rows.iter().map(|row| (row.label.clone(), row.enabled)).collect::<Vec<_>>())
    };
    let (row_h, hover, rows) = snapshot;
    if row_h <= 0 {
        return;
    }
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let _ = FillRect(dc, &client, brush(colors().field));
        let dpi = GetDpiForWindow(hwnd).max(96);
        let font = font_handle(|fonts| fonts.body);
        let old = if font.0.is_null() { HGDIOBJ::default() } else { SelectObject(dc, HGDIOBJ(font.0)) };
        let _ = SetBkMode(dc, TRANSPARENT);
        for (index, (label, enabled)) in rows.iter().enumerate() {
            let mut item = RECT {
                left: 0,
                top: index as i32 * row_h,
                right: client.right,
                bottom: (index as i32 + 1) * row_h,
            };
            if *enabled && hover == index as i32 {
                let tint = CreateSolidBrush(COLORREF(m3::state_layer(pal.surface_container_high, pal.on_surface, m3::State::Hover)));
                let _ = FillRect(dc, &item, tint);
                let _ = DeleteObject(HGDIOBJ(tint.0));
            }
            let color = if *enabled { pal.on_surface } else { m3::mix(pal.surface_container_high, pal.on_surface, m3::DISABLED_CONTENT) };
            let _ = SetTextColor(dc, COLORREF(color));
            let mut wide: Vec<u16> = label.encode_utf16().collect();
            let pad = px(dpi, PAD);
            item.left += pad;
            item.right -= pad;
            if !wide.is_empty() {
                let _ = DrawTextW(dc, &mut wide, &mut item, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
        }
        let old_pen = SelectObject(dc, HGDIOBJ(colors().outline_pen as *mut core::ffi::c_void));
        let old_brush = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
        let _ = Rectangle(dc, client.left, client.top, client.right, client.bottom);
        let _ = SelectObject(dc, old_brush);
        let _ = SelectObject(dc, old_pen);
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

pub(crate) fn chevron(dc: HDC, rect: &RECT, dpi: u32) {
    unsafe {
        let old = SelectObject(dc, HGDIOBJ(colors().muted_pen as *mut core::ffi::c_void));
        let size = px(dpi, 4).max(3);
        let x = rect.right - px(dpi, 14);
        let y = (rect.top + rect.bottom) / 2;
        let _ = MoveToEx(dc, x - size, y - size / 2, None);
        let _ = LineTo(dc, x, y + size / 2);
        let _ = LineTo(dc, x + size, y - size / 2);
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::menu_top;

    #[test]
    fn the_menu_opens_below_the_field_when_it_fits() {
        assert_eq!(menu_top(100, 140, 200, 4, 800), 144);
    }

    #[test]
    fn the_menu_flips_above_the_field_at_the_bottom_of_the_screen() {
        assert_eq!(menu_top(700, 740, 200, 4, 800), 496);
    }

    #[test]
    fn the_menu_stays_below_when_neither_side_fits() {
        assert_eq!(menu_top(20, 60, 900, 4, 800), 64);
    }
}
