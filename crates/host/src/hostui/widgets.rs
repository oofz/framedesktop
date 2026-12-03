#![allow(unused_imports)]

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DrawTextW,
    Ellipse, EndPaint, FillRect, GetStockObject, HOLLOW_BRUSH, LineTo, MoveToEx, NULL_PEN, PS_SOLID, Rectangle,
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

pub(crate) struct Slider {
    pub(crate) id: i32,
    pub(crate) stops: usize,
    pub(crate) value: usize,
}

pub(crate) static SLIDERS: Mutex<Vec<Slider>> = Mutex::new(Vec::new());
/// Class procedure of BUTTON, shared by every owner-drawn control here.
pub(crate) static BUTTON_PREV: AtomicIsize = AtomicIsize::new(0);
/// Owner-drawn control under the mouse, 0 for none.
static HOVERED: AtomicIsize = AtomicIsize::new(0);
const WM_MOUSELEAVE: u32 = 0x02A3;

fn subclass_button(hwnd: HWND, proc_: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) {
    flat_theme(hwnd);
    unsafe {
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc_ as *const () as isize);
        let ours = [slider_proc as *const () as isize, button_proc as *const () as isize];
        if prev != 0 && !ours.contains(&prev) {
            BUTTON_PREV.store(prev, Ordering::SeqCst);
        }
    }
}

pub(crate) fn slider(parent: HWND, x: i32, y: i32, w: i32, h: i32, id: i32, stops: usize, font: &HFONT) {
    let Some(hwnd) = widget(parent, "BUTTON", "", bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), x, y, w, h, id, font) else {
        return;
    };
    if let Ok(mut sliders) = SLIDERS.lock() {
        sliders.retain(|slider| slider.id != id);
        sliders.push(Slider { id, stops: stops.max(1), value: 0 });
    }
    subclass_button(hwnd, slider_proc);
}

/// Flat owner-drawn button that repaints with a hover state layer.
pub(crate) fn owner_button(hwnd: HWND) {
    subclass_button(hwnd, button_proc);
}

pub(crate) fn tonal_button(parent: HWND, x: i32, y: i32, w: i32, h: i32, id: i32, label: &str, font: &HFONT) {
    if let Some(hwnd) = widget(parent, "BUTTON", label, bits(WS_TABSTOP.0 | BS_OWNERDRAW as u32), x, y, w, h, id, font) {
        owner_button(hwnd);
    }
}

pub(crate) fn hovered(hwnd: HWND) -> bool {
    !hwnd.0.is_null() && HOVERED.load(Ordering::Relaxed) == hwnd.0 as isize
}

pub(crate) fn track_hover(hwnd: HWND, msg: u32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
    let me = hwnd.0 as isize;
    let changed = match msg {
        WM_MOUSEMOVE => {
            let entered = HOVERED.swap(me, Ordering::Relaxed) != me;
            if entered {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut track);
                }
            }
            entered
        }
        WM_MOUSELEAVE => HOVERED.compare_exchange(me, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok(),
        _ => false,
    };
    if changed {
        unsafe {
            let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}

fn call_button(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let prev = BUTTON_PREV.load(Ordering::SeqCst);
    unsafe {
        if prev == 0 {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        } else {
            let prev: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = std::mem::transmute(prev);
            CallWindowProcW(Some(prev), hwnd, msg, wparam, lparam)
        }
    }
}

/// The owner draw fills its whole rect, so BUTTON's erase with the control
/// brush would only show as a flash before it.
pub(crate) unsafe extern "system" fn button_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    track_hover(hwnd, msg);
    call_button(hwnd, msg, wparam, lparam)
}

pub(crate) fn slider_value(id: i32) -> Option<usize> {
    SLIDERS.lock().ok().and_then(|sliders| sliders.iter().find(|slider| slider.id == id).map(|slider| slider.value))
}

pub(crate) fn write_slider(parent: HWND, id: i32, value: usize) {
    let changed = SLIDERS.lock().ok().is_some_and(|mut sliders| {
        let Some(slider) = sliders.iter_mut().find(|slider| slider.id == id) else {
            return false;
        };
        let value = value.min(slider.stops.saturating_sub(1));
        if slider.value == value {
            return false;
        }
        slider.value = value;
        true
    });
    if changed {
        if let Some(hwnd) = child(parent, id) {
            unsafe {
                let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }
    }
}

/// Caption and the rate painted in it. `0` means the caption has no rate.
/// Both modes use [`framedesktop_protocol::rate::picture_fps`]: the session
/// rate once both displays have reported, otherwise a counted submit rate.
/// A missing display is not filled in with 144.
pub(crate) fn quality_picture(index: usize) -> (String, u32) {
    let name = QUALITY_NAMES.get(index).copied().unwrap_or("");
    let preset = index.min(3) as u8;
    let monitor = crate::state::MONITOR_HZ.load(Ordering::Relaxed);
    let headset = crate::state::HEADSET_HZ.load(Ordering::Relaxed);
    let scene = model_snapshot().is_some_and(|model| model.scene || model.overlay);
    let submitted = scene.then(|| crate::state::SCENE_FPS.load(Ordering::Relaxed)).filter(|fps| *fps > 0);
    let fps = framedesktop_protocol::rate::picture_fps(preset, monitor, headset, submitted);
    (super::linktext::quality_caption(name, fps), fps.unwrap_or(0))
}

pub(crate) fn slider_caption(id: i32, index: usize) -> String {
    match id {
        ID_QUALITY => quality_picture(index).0,
        _ => String::new(),
    }
}

/// Which quality stop the pointer is on. The half-width term rounds to the nearest stop.
pub(crate) fn slider_index(x: i32, width: i32, stops: usize) -> usize {
    let stops = stops.max(1);
    let width = width.max(1);
    if stops == 1 {
        return 0;
    }
    let x = x.clamp(0, width);
    ((x * (stops as i32 - 1) + width / 2) / width).clamp(0, stops as i32 - 1) as usize
}

pub(crate) fn move_slider(hwnd: HWND, x: i32) {
    let mut rect = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rect);
    }
    let width = rect.right.max(1);
    set_slider(hwnd, |slider| slider_index(x, width, slider.stops));
}

fn step_slider(hwnd: HWND, step: i32) {
    set_slider(hwnd, |slider| (slider.value as i32 + step).clamp(0, slider.stops as i32 - 1) as usize);
}

fn set_slider(hwnd: HWND, pick: impl FnOnce(&Slider) -> usize) {
    let id = unsafe { GetDlgCtrlID(hwnd) };
    let changed = SLIDERS.lock().ok().is_some_and(|mut sliders| {
        let Some(slider) = sliders.iter_mut().find(|slider| slider.id == id) else {
            return false;
        };
        let index = pick(slider);
        if slider.value == index {
            return false;
        }
        slider.value = index;
        true
    });
    if !changed {
        return;
    }
    unsafe {
        let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
        let parent = GetParent(hwnd).unwrap_or_default();
        if !parent.0.is_null() {
            let _ = SendMessageW(parent, WM_COMMAND, Some(WPARAM(id as usize & 0xffff)), Some(LPARAM(hwnd.0 as isize)));
        }
    }
}

pub(crate) unsafe extern "system" fn slider_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let x = lparam.0 as i16 as i32;
    track_hover(hwnd, msg);
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            let _ = SetCapture(hwnd);
            move_slider(hwnd, x);
            let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
            LRESULT(0)
        }
        WM_MOUSEMOVE if wparam.0 & 0x0001 != 0 => {
            move_slider(hwnd, x);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            move_slider(hwnd, x);
            let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
            LRESULT(0)
        }
        WM_KEYDOWN if (0x25..=0x28).contains(&wparam.0) => {
            step_slider(hwnd, if matches!(wparam.0, 0x25 | 0x28) { -1 } else { 1 });
            LRESULT(0)
        }
        _ => call_button(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::slider_index;

    #[test]
    fn quality_stops_round_to_the_nearest_notch() {
        assert_eq!(slider_index(0, 300, 4), 0);
        assert_eq!(slider_index(49, 300, 4), 0);
        assert_eq!(slider_index(50, 300, 4), 1);
        assert_eq!(slider_index(150, 300, 4), 2);
        assert_eq!(slider_index(300, 300, 4), 3);
        assert_eq!(slider_index(-20, 300, 4), 0);
        assert_eq!(slider_index(900, 300, 4), 3);
        assert_eq!(slider_index(10, 300, 1), 0);
    }
}
