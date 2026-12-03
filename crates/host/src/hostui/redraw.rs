//! Repaint policy for the settings window. Every surface paints once per
//! WM_PAINT into a back buffer and copies it out in one blit; nothing erases
//! first; callers invalidate only the control whose state changed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, RedrawWindow, SelectObject, HDC,
    RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, SRCCOPY,
};

/// One paint the window actually performed, for the regression test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// The settings window's own client area.
    Window,
    /// An owner-drawn control, by id.
    Control(i32),
    /// A dropdown field.
    Field,
}

static RECORDING: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

pub(crate) fn note(event: Event) {
    if RECORDING.load(Ordering::Relaxed) {
        if let Ok(mut events) = EVENTS.lock() {
            events.push(event);
        }
    }
}

#[cfg(test)]
pub(crate) fn start_recording() {
    EVENTS.lock().unwrap().clear();
    RECORDING.store(true, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn take_events() -> Vec<Event> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}

/// Runs `draw` against an off-screen bitmap in `target`'s coordinates, then
/// copies `area` to `target` in one blit, so the screen never shows a fill
/// without what is drawn over it.
pub(crate) fn buffered(target: HDC, area: RECT, draw: impl FnOnce(HDC)) {
    let (w, h) = (area.right.max(1), area.bottom.max(1));
    unsafe {
        let mem = CreateCompatibleDC(Some(target));
        if mem.0.is_null() {
            draw(target);
            return;
        }
        let bitmap = CreateCompatibleBitmap(target, w, h);
        if bitmap.0.is_null() {
            let _ = DeleteDC(mem);
            draw(target);
            return;
        }
        let old = SelectObject(mem, bitmap.into());
        draw(mem);
        let _ = BitBlt(
            target,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            Some(mem),
            area.left,
            area.top,
            SRCCOPY,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
    }
}

/// Repaint `hwnd` at the next WM_PAINT, without an erase.
pub(crate) fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = super::InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}

/// The whole window once, children and frame included, without an erase.
/// For showing the window from the tray, not for state changes.
pub(crate) fn invalidate_all(hwnd: HWND) {
    unsafe {
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME);
    }
}
