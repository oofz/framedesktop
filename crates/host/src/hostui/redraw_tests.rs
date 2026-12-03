//! Flicker regression: the real settings window, offscreen, counting the
//! paints each user action causes. A paint that changes nothing is a frame
//! the user can see flash, so the expected counts are exact.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject, FillRect, GetDC, GetPixel,
    ReleaseDC, SelectObject, UpdateWindow, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::redraw::{self, Event};
use super::{child, ID_FPS, ID_LIGHT_MODE, ID_STARTUP};
use crate::control::ControlHub;
use crate::settings::Settings;

const MAGENTA: u32 = 0x00FF00FF;

#[link(name = "dwmapi")]
extern "system" {
    fn DwmIsCompositionEnabled(enabled: *mut i32) -> i32;
}

/// Without DWM redirection (for example a headless CI desktop), Windows clips
/// WM_PAINT to the visible display and any window above ours, so an off-screen
/// or occluded window never paints.
fn window_placement() -> (i32, i32, WINDOW_EX_STYLE) {
    let mut enabled = 0i32;
    let dwm = std::env::var_os("CI").is_none()
        && unsafe { DwmIsCompositionEnabled(&mut enabled) == 0 && enabled != 0 };
    if dwm {
        (-6000, -6000, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)
    } else {
        (0, 0, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST)
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => super::control_color(wparam, lparam),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn pump(for_: Duration) {
    let until = Instant::now() + for_;
    let mut msg = MSG::default();
    while Instant::now() < until {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Sends WM_ERASEBKGND with a magenta bitmap and reports whether it stayed magenta.
fn erase_leaves_pixels(hwnd: HWND) -> bool {
    unsafe {
        let screen = GetDC(None);
        let mem: HDC = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, 16, 16);
        let old = SelectObject(mem, bitmap.into());
        let fill = CreateSolidBrush(COLORREF(MAGENTA));
        let _ = FillRect(mem, &super::rect(0, 0, 16, 16), fill);
        let _ = SendMessageW(hwnd, WM_ERASEBKGND, Some(WPARAM(mem.0 as usize)), None);
        let kept = GetPixel(mem, 8, 8).0 == MAGENTA;
        SelectObject(mem, old);
        let _ = DeleteObject(fill.into());
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        kept
    }
}

#[test]
fn settings_window_repaints_only_what_changed() {
    // Never read or write the user's settings.ini or trusted.bin.
    let scratch = std::env::temp_dir().join("framedesktop-redraw-test");
    std::fs::create_dir_all(&scratch).unwrap();
    std::env::set_var("APPDATA", &scratch);
    let hub = ControlHub::new([0; 32], Arc::new(AtomicBool::new(false)), Settings { values: BTreeMap::new() });
    let class: Vec<u16> = "FrameDesktopRedrawTest\0".encode_utf16().collect();
    let title: Vec<u16> = "Frame Desktop\0".encode_utf16().collect();
    let hwnd = unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            hbrBackground: super::background_brush(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let (x, y, ex_style) = window_placement();
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            760,
            420,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap();
        super::install(hwnd, true, &hub);
        super::toggle_settings_sheet(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
        hwnd
    };
    let mut client = windows::Win32::Foundation::RECT::default();
    let mut fps_rect = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
        let _ = GetWindowRect(child(hwnd, ID_FPS).expect("fps switch"), &mut fps_rect);
    }
    assert!(fps_rect.bottom > fps_rect.top, "fps switch has empty rect: {fps_rect:?}");
    assert!(client.bottom >= 400, "settings sheet client area clipped too short: {client:?}");
    let fps_before = crate::state::SHOW_FPS.load(Ordering::Relaxed);
    let light_before = crate::state::LIGHT_MODE.load(Ordering::Relaxed);
    super::refresh(hwnd, &hub);
    pump(Duration::from_millis(300));
    redraw::start_recording();

    for _ in 0..10 {
        super::refresh(hwnd, &hub);
    }
    pump(Duration::from_millis(150));
    assert_eq!(redraw::take_events(), vec![], "two seconds of timer ticks with nothing changed");

    unsafe {
        let _ = SendMessageW(hwnd, WM_ACTIVATE, Some(WPARAM(WA_ACTIVE as usize)), None);
        let _ = SendMessageW(hwnd, WM_ACTIVATE, Some(WPARAM(WA_INACTIVE as usize)), None);
    }
    pump(Duration::from_millis(150));
    assert_eq!(redraw::take_events(), vec![], "activation, as the tray menu's SetForegroundWindow causes");

    super::on_command(hwnd, ID_FPS as usize, BN_CLICKED as usize, &hub);
    super::refresh(hwnd, &hub);
    pump(Duration::from_millis(150));
    assert_eq!(redraw::take_events(), vec![Event::Control(ID_FPS)], "one click repaints its switch once");

    super::on_command(hwnd, ID_LIGHT_MODE as usize, BN_CLICKED as usize, &hub);
    assert_eq!(crate::state::LIGHT_MODE.load(Ordering::Relaxed), !light_before);
    super::refresh(hwnd, &hub);
    pump(Duration::from_millis(150));
    let theme_events = redraw::take_events();
    assert!(theme_events.contains(&Event::Window), "toggling light mode repaints the window: {theme_events:?}");
    assert!(theme_events.contains(&Event::Control(ID_LIGHT_MODE)), "toggling light mode repaints its switch: {theme_events:?}");

    for _ in 0..5 {
        super::refresh(hwnd, &hub);
    }
    pump(Duration::from_millis(150));
    assert_eq!(redraw::take_events(), vec![], "timer ticks stay quiet after switching theme");

    let window_kept = erase_leaves_pixels(hwnd);
    let switch_kept = erase_leaves_pixels(child(hwnd, ID_STARTUP).expect("startup switch"));
    let light_kept = erase_leaves_pixels(child(hwnd, ID_LIGHT_MODE).expect("light mode switch"));

    super::on_command(hwnd, ID_LIGHT_MODE as usize, BN_CLICKED as usize, &hub);
    assert_eq!(crate::state::LIGHT_MODE.load(Ordering::Relaxed), light_before);
    super::on_command(hwnd, ID_FPS as usize, BN_CLICKED as usize, &hub);
    assert_eq!(crate::state::SHOW_FPS.load(Ordering::Relaxed), fps_before);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    assert!(window_kept, "the window's erase must not paint; WM_PAINT covers it");
    assert!(switch_kept, "a switch's erase must not paint; its owner draw covers it");
    assert!(light_kept, "light mode switch erase must not paint; its owner draw covers it");
}
