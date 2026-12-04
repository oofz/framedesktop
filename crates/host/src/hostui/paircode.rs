//! Pairing code in the Connection card. While a headset has to pair, this
//! view takes the place of the status line and the details switch, and the
//! code is the one primary element in the window: large digits in two
//! groups of three, each in its own cell, easy to read out and type in on
//! the headset.

use std::sync::{Mutex, MutexGuard};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FillRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HGDIOBJ, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::paint::{aa_gfx, drop_gfx, fill_round};
use super::{child, font_handle, m3, px, type_font, widget, ID_LINK_DEBUG, ID_STATUS};

pub(crate) const ID_PAIR_CODE: i32 = 214;
const CLASS: &str = "FdPairCode";
const CAPTION: &str = "Open Frame Desktop on headset, enter code";
const GROUP: usize = 3;

static SHOWN: Mutex<String> = Mutex::new(String::new());

fn shown() -> MutexGuard<'static, String> {
    SHOWN.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// `area` covers the status line and the details switch below it.
pub(crate) fn install(parent: HWND, area: RECT) {
    register_class();
    let body = font_handle(|fonts| fonts.body);
    let style = WINDOW_STYLE(WS_CHILD.0 | WS_CLIPSIBLINGS.0);
    let _ = widget(parent, CLASS, "", style, area.left, area.top, area.right - area.left, area.bottom - area.top, ID_PAIR_CODE, &body);
}

pub(crate) fn active() -> bool {
    !shown().is_empty()
}

/// Window timer hook. An empty `code` hands the space back to the status line.
pub(crate) fn update(parent: HWND, code: &str) {
    {
        let mut current = shown();
        if *current == code {
            return;
        }
        *current = code.to_string();
    }
    let sheet_open = super::SETTINGS_SHEET_OPEN.load(std::sync::atomic::Ordering::Relaxed);
    let pairing = !code.is_empty();
    unsafe {
        if let Some(view) = child(parent, ID_PAIR_CODE) {
            let name = crate::hostsys::wide(&format!("Pairing code {}", grouped(code)));
            let _ = SetWindowTextW(view, PCWSTR(name.as_ptr()));
            let _ = ShowWindow(view, if pairing && !sheet_open { SW_SHOW } else { SW_HIDE });
            let _ = super::InvalidateRect(view, std::ptr::null(), 0);
        }
        for id in [ID_STATUS, ID_LINK_DEBUG] {
            if let Some(other) = child(parent, id) {
                let _ = ShowWindow(other, if pairing || sheet_open { SW_HIDE } else { SW_SHOW });
            }
        }
    }
}

/// Digits in groups of three, the way the code is read aloud.
pub(crate) fn grouped(code: &str) -> String {
    let digits: Vec<char> = code.chars().collect();
    digits.chunks(GROUP).map(|chunk| chunk.iter().collect::<String>()).collect::<Vec<_>>().join(" ")
}

/// Caption band and one cell per digit, with a wider gap between groups.
fn layout(dpi: u32, width: i32, height: i32, digits: usize) -> (RECT, Vec<RECT>) {
    let caption_h = px(dpi, m3::LABEL_MEDIUM.line);
    let caption = RECT { left: 0, top: 0, right: width, bottom: caption_h };
    let top = caption_h + px(dpi, m3::SPACE_2);
    let groups = digits.div_ceil(GROUP).max(1);
    let gap = px(dpi, m3::SPACE_2);
    let group_gap = px(dpi, m3::SPACE_3 * 2);
    let gaps = digits.saturating_sub(groups) as i32 * gap + (groups as i32 - 1) * group_gap;
    let cell_w = if digits == 0 { 0 } else { (width - gaps) / digits as i32 };
    let used = cell_w * digits as i32 + gaps;
    let mut x = (width - used) / 2;
    let mut cells = Vec::with_capacity(digits);
    for index in 0..digits {
        if index > 0 {
            x += if index % GROUP == 0 { group_gap } else { gap };
        }
        cells.push(RECT { left: x, top, right: x + cell_w, bottom: height });
        x += cell_w;
    }
    (caption, cells)
}

fn paint(hwnd: HWND) {
    let pal = m3::current();
    let code = shown().clone();
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let screen = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let (w, h) = (client.right.max(1), client.bottom.max(1));
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old_bitmap = SelectObject(dc, HGDIOBJ(bitmap.0));
        let card = CreateSolidBrush(COLORREF(pal.surface_container));
        let _ = FillRect(dc, &client, card);
        let _ = DeleteObject(card.into());
        let dpi = GetDpiForWindow(hwnd).max(96);
        let digits: Vec<char> = code.chars().collect();
        let (caption, cells) = layout(dpi, w, h, digits.len());
        if let Some(gfx) = aa_gfx(dc) {
            for cell in &cells {
                fill_round(gfx, cell.left, cell.top, cell.right, cell.bottom, px(dpi, m3::SHAPE_M), pal.primary_container);
            }
            drop_gfx(gfx);
        }
        let _ = SetBkMode(dc, TRANSPARENT);
        let label_font = font_handle(|fonts| fonts.label);
        let old_font = SelectObject(dc, HGDIOBJ(label_font.0));
        let _ = SetTextColor(dc, COLORREF(pal.on_surface_variant));
        let mut words: Vec<u16> = CAPTION.encode_utf16().collect();
        let mut area = caption;
        let _ = DrawTextW(dc, &mut words, &mut area, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        let digit_font = type_font(dpi, m3::HEADLINE_MEDIUM);
        let _ = SelectObject(dc, HGDIOBJ(digit_font.0));
        let _ = SetTextColor(dc, COLORREF(pal.on_primary_container));
        for (digit, cell) in digits.iter().zip(&cells) {
            let mut glyph: Vec<u16> = digit.to_string().encode_utf16().collect();
            let mut area = *cell;
            let _ = DrawTextW(dc, &mut glyph, &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        }
        let _ = SelectObject(dc, old_font);
        let _ = DeleteObject(HGDIOBJ(digit_font.0));
        let _ = BitBlt(screen, 0, 0, w, h, Some(dc), 0, 0, SRCCOPY);
        let _ = SelectObject(dc, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

fn register_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let name = crate::hostsys::wide(CLASS);
        let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let class = WNDCLASSW {
            lpfnWndProc: Some(view_proc),
            hInstance: instance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn view_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::{grouped, layout};

    #[test]
    fn the_code_reads_in_groups_of_three() {
        assert_eq!(grouped("000000"), "000 000");
        assert_eq!(grouped("1234"), "123 4");
        assert_eq!(grouped(""), "");
    }

    #[test]
    fn cells_fill_the_row_with_a_wider_gap_between_groups() {
        let (caption, cells) = layout(96, 320, 72, 6);
        assert_eq!(cells.len(), 6);
        assert!(caption.bottom <= cells[0].top);
        assert!(cells.iter().all(|cell| cell.bottom - cell.top >= 48), "48 dp cells");
        assert!(cells[0].left >= 0 && cells[5].right <= 320);
        let inner = cells[1].left - cells[0].right;
        let between = cells[3].left - cells[2].right;
        assert!(between > inner, "{between} vs {inner}");
        assert_eq!(cells[0].right - cells[0].left, cells[5].right - cells[5].left);
    }
}
