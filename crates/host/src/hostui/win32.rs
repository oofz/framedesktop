//! Win32/GDI/DWM helpers, owner-draw FFI structs, brushes, fonts, and control builders.

use std::sync::atomic::Ordering;
use std::sync::{Once, OnceLock};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateFontW, CreatePen, CreateSolidBrush, DrawTextW, GetStockObject,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_GUI_FONT, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, HGDIOBJ, HOLLOW_BRUSH,
    OPAQUE, OUT_DEFAULT_PRECIS, PS_SOLID, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::menu::{install_field, is_list_box, open_field};
use super::paint::{allow_window_theme, is_group_box};
use super::{m3, redraw, Fonts, FONTS, ICON_ID, ROBOTO_MEDIUM, ROBOTO_REGULAR};

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn DwmSetWindowAttribute(
        hwnd: *mut core::ffi::c_void,
        attribute: u32,
        value: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
}

#[link(name = "uxtheme", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn SetWindowTheme(
        hwnd: *mut core::ffi::c_void,
        sub_app: *const u16,
        sub_id: *const u16,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    pub(crate) fn GetKeyState(key: i32) -> i16;
    pub(crate) fn SetCapture(hwnd: HWND) -> HWND;
    pub(crate) fn GetCapture() -> HWND;
    pub(crate) fn ReleaseCapture() -> i32;
    pub(crate) fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: i32) -> i32;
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
#[derive(Clone, Copy)]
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

pub fn load_icon(instance: HINSTANCE, size: i32) -> HICON {
    let flags = if size == 0 { LR_DEFAULTSIZE } else { IMAGE_FLAGS(0) };
    unsafe {
        LoadImageW(
            Some(instance),
            PCWSTR(ICON_ID as usize as *const u16),
            IMAGE_ICON,
            size,
            size,
            flags,
        )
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
        let _ = MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub(crate) fn redraw_control(parent: HWND, id: i32) {
    if let Some(hwnd) = child(parent, id) {
        redraw::invalidate(hwnd);
    }
}

pub(crate) fn resize_to_client(hwnd: HWND, dpi: u32, width: i32, height: i32) {
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
        let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE::default(), dpi);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOZORDER,
        );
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
        let _ = SendMessageW(
            hwnd,
            CB_SETITEMHEIGHT,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(item.max(1) as isize)),
        );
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

pub(crate) fn widget(
    parent: HWND,
    class: &str,
    text: &str,
    style: WINDOW_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: &HFONT,
) -> Option<HWND> {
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
    let _ = FONTS.set(Fonts {
        title: title.0 as usize,
        label: label.0 as usize,
        body: body.0 as usize,
    });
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
                let _ = DrawTextW(
                    dc,
                    &mut wide,
                    &mut rect,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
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

#[cfg(test)]
mod tests {
    use super::{px, rect};

    #[test]
    fn px_and_rect_scale_with_dpi() {
        assert_eq!(px(96, 16), 16);
        assert_eq!(px(144, 16), 24);
        assert_eq!(px(192, 20), 40);

        let r = rect(10, 20, 100, 48);
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 20, 110, 68));
    }
}
