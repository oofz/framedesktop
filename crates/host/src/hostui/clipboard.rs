//! Unicode text onto the Windows clipboard.

use windows::Win32::Foundation::HWND;

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(owner: HWND) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn CloseClipboard() -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut core::ffi::c_void;
    fn GlobalLock(memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn GlobalUnlock(memory: *mut core::ffi::c_void) -> i32;
    fn GlobalFree(memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
}

pub(crate) fn copy_text(owner: HWND, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(owner) == 0 {
            return false;
        }
        let _ = EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
        let mut placed = false;
        if !memory.is_null() {
            let target = GlobalLock(memory) as *mut u16;
            if !target.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
                let _ = GlobalUnlock(memory);
                // The clipboard owns the memory only once SetClipboardData succeeds.
                placed = !SetClipboardData(CF_UNICODETEXT, memory).is_null();
            }
            if !placed {
                let _ = GlobalFree(memory);
            }
        }
        let _ = CloseClipboard();
        placed
    }
}
