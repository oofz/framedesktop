//! Renders the real settings window, its encoder menu, and the SteamVR sheet
//! offscreen into `target/ui-snapshots/*.png`. One test, because the window
//! state is process-wide. `cargo test -p framedesktop-host -- --ignored ui_pngs`

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::menu::{hwnd_bits, menu_hwnd, paint_menu, DROP};
use super::{child, ID_ADD_SCREEN, ID_ENCODER, ID_FPS, ID_REMOVE_SCREEN};
use crate::control::ControlHub;
use crate::settings::Settings;

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, dc: HDC, flags: u32) -> i32;
}

/// Client area through WM_PRINT. The full-content flag reads the DWM
/// surface, which lags the last owner-draw paint of an offscreen window.
const PW_CLIENTONLY: u32 = 0x1;
const BM_SETSTATE: u32 = 0x00F3;
/// Stands in for a headset whose software AV1 self-test reached this rate.
const SOFT_AV1_MPIX: u32 = 600;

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

/// Draws into a bitmap of `w` by `h` and returns it as RGBA.
fn render(w: i32, h: i32, draw: impl FnOnce(HDC)) -> Vec<u8> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bitmap.into());
        draw(mem);
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        GetDIBits(mem, bitmap, 0, h as u32, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        for px in pixels.chunks_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        pixels
    }
}

fn capture_window(hwnd: HWND, name: &str) {
    pump(Duration::from_millis(300));
    capture_now(hwnd, name);
}

/// No message pump first: a hover set by hand is undone by the
/// WM_MOUSELEAVE Windows posts, since the real pointer is elsewhere.
fn capture_now(hwnd: HWND, name: &str) {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    let pixels = render(w, h, |dc| unsafe {
        assert_ne!(PrintWindow(hwnd, dc, PW_CLIENTONLY), 0, "PrintWindow failed");
    });
    write_png(name, w as u32, h as u32, &pixels);
}

/// The encoder menu as it would open under its field, with `hover` under
/// the pointer. Drawn straight into a bitmap so no window takes focus.
fn capture_menu(field: HWND, hover: i32, name: &str) {
    unsafe {
        let count = SendMessageW(field, CB_GETCOUNT, None, None).0 as i32;
        assert!(count > 0, "encoder list is empty");
        let mut anchor = RECT::default();
        let _ = GetWindowRect(field, &mut anchor);
        let (w, row) = (anchor.right - anchor.left, anchor.bottom - anchor.top);
        let menu = menu_hwnd(field);
        let _ = SetWindowPos(menu, None, anchor.left, anchor.bottom, w, row * count, SWP_NOACTIVATE | SWP_NOZORDER);
        if let Some(slot) = DROP.lock().unwrap().as_mut() {
            slot.field = hwnd_bits(field);
            slot.hover = hover;
            slot.count = count;
            slot.row = row;
        }
        let pixels = render(w, row * count, |dc| paint_menu(menu, dc));
        if let Some(slot) = DROP.lock().unwrap().as_mut() {
            slot.field = 0;
        }
        write_png(name, w as u32, (row * count) as u32, &pixels);
    }
}

#[test]
#[ignore]
fn ui_pngs() {
    // Never read or write the user's settings.ini or trusted.bin.
    let scratch = std::env::temp_dir().join("framedesktop-ui-snapshot");
    std::fs::create_dir_all(&scratch).unwrap();
    std::env::set_var("APPDATA", &scratch);
    let hub = ControlHub::new([0; 32], Arc::new(AtomicBool::new(false)), Settings { values: BTreeMap::new() });
    let class: Vec<u16> = "FrameDesktopSnapshot\0".encode_utf16().collect();
    let title: Vec<u16> = "Frame Desktop\0".encode_utf16().collect();
    unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            hbrBackground: super::background_brush(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            -6000,
            -6000,
            760,
            420,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap();
        super::install(hwnd, false, &hub);
        super::refresh(hwnd, &hub);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
        capture_window(hwnd, "host-settings.png");

        if let (Some(add), Some(remove), Some(fps)) =
            (child(hwnd, ID_ADD_SCREEN), child(hwnd, ID_REMOVE_SCREEN), child(hwnd, ID_FPS))
        {
            SendMessageW(add, BM_SETSTATE, Some(WPARAM(1)), None);
            SendMessageW(fps, BM_SETSTATE, Some(WPARAM(1)), None);
            pump(Duration::from_millis(300));
            super::widgets::track_hover(remove, WM_MOUSEMOVE);
            capture_now(hwnd, "host-states.png");
            SendMessageW(add, BM_SETSTATE, Some(WPARAM(0)), None);
            SendMessageW(fps, BM_SETSTATE, Some(WPARAM(0)), None);
            pump(Duration::from_millis(100));
        }

        crate::state::PAIRING_REQUIRED.store(true, Ordering::Relaxed);
        super::refresh(hwnd, &hub);
        capture_window(hwnd, "host-pairing.png");
        crate::state::PAIRING_REQUIRED.store(false, Ordering::Relaxed);
        super::refresh(hwnd, &hub);

        let field = child(hwnd, ID_ENCODER).expect("encoder field");
        let codecs = super::lock_model().codecs.clone();
        let at = |codec| codecs.iter().position(|id| *id == codec).map(|i| i as i32);
        crate::state::set_client_codecs(vec![CODEC_HEVC, CODEC_H264]);
        crate::state::HEADSET_AV1_SOFT_MPIX.store(0, Ordering::Relaxed);
        capture_menu(field, at(CODEC_H264).unwrap_or(0), "host-encoder-blocked.png");
        if let Some(av1) = at(CODEC_AV1) {
            crate::state::set_client_codecs(vec![CODEC_HEVC, CODEC_H264, CODEC_AV1]);
            crate::state::HEADSET_AV1_SOFT_MPIX.store(SOFT_AV1_MPIX, Ordering::Relaxed);
            capture_menu(field, av1, "host-encoder-av1-software.png");
        }
        crate::state::set_client_codecs(Vec::new());
        crate::state::HEADSET_AV1_SOFT_MPIX.store(0, Ordering::Relaxed);
        let _ = DestroyWindow(hwnd);
    }
    steamvr_pngs();
}

/// The SteamVR sheet at rest, under the laser, and while a track is dragged.
fn steamvr_pngs() {
    use crate::scene_menu::{raster, row_center_laser_y, Row, SceneMenu, MENU_TEX_H, MENU_TEX_W, SLIDER_TRACK_L, SLIDER_TRACK_R};
    let mut menu = SceneMenu::default();
    menu.open = true;
    write_png("steamvr-menu.png", MENU_TEX_W, MENU_TEX_H, &raster(&menu));
    menu.laser_hover(MENU_TEX_W as f32 * 0.2, row_center_laser_y(Row::Quality));
    write_png("steamvr-menu-hover.png", MENU_TEX_W, MENU_TEX_H, &raster(&menu));
    let track_x = (SLIDER_TRACK_L + SLIDER_TRACK_R) * 0.5;
    menu.laser_hover(track_x, row_center_laser_y(Row::Curve));
    menu.laser_click(track_x, row_center_laser_y(Row::Curve));
    write_png("steamvr-menu-drag.png", MENU_TEX_W, MENU_TEX_H, &raster(&menu));
}

pub(crate) fn write_png(name: &str, w: u32, h: u32, rgba: &[u8]) {
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let file = std::fs::File::create(out.join(name)).unwrap();
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().unwrap().write_image_data(rgba).unwrap();
}
