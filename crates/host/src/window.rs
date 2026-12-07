//! Win32 settings window, tray icon/menu, and mode-switch window loop.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, GetSysColorBrush, COLOR_BTNFACE, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{capture, control, devlog, hostsys, hostui, next_process, state, NextProcess};

#[derive(Clone)]
pub(crate) struct App {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) lines: Arc<Mutex<Vec<String>>>,
    pub(crate) want_key: Arc<AtomicBool>,
    pub(crate) hub: Arc<control::ControlHub>,
}

struct AppState {
    stop: Arc<AtomicBool>,
    want_key: Arc<AtomicBool>,
    hub: Arc<control::ControlHub>,
    quitting: AtomicBool,
}

const TRAY_MSG: u32 = WM_APP + 7;
const SHUTDOWN_MSG: u32 = WM_APP + 8;
static UI_HWND: AtomicIsize = AtomicIsize::new(0);

const HOTKEY_MONITOR: i32 = 1;
const ID_TRAY_SHOW: usize = 101;
const ID_TRAY_MONITOR: usize = 102;
const ID_TRAY_STEAMVR: usize = 103;
const ID_TRAY_STARTUP: usize = 105;
const ID_TRAY_QUIT: usize = 106;

static TRAY_TIP: Mutex<String> = Mutex::new(String::new());
static TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn should_close_window(stop: &AtomicBool, exit_code: u8) -> bool {
    stop.load(Ordering::Relaxed) || next_process(exit_code) != NextProcess::Stay
}

pub(crate) fn signal_window_shutdown() {
    let raw = UI_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), SHUTDOWN_MSG, WPARAM(0), LPARAM(0));
        }
    }
}

pub(crate) fn window_loop(app: &App, scene_mode: bool) -> i32 {
    unsafe {
        let class_name = widestring("FrameDesktopHost");
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let icon = hostui::load_icon(instance.into(), 0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            hbrBackground: hostui::background_brush(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let boxed = Box::new(AppState {
            stop: app.stop.clone(),
            want_key: app.want_key.clone(),
            hub: app.hub.clone(),
            quitting: AtomicBool::new(false),
        });
        let tray_start = std::env::args().any(|arg| arg == "--tray");
        let style = if tray_start {
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
        } else {
            WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN
        };
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(widestring("Frame Desktop").as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            760,
            420,
            None,
            None,
            Some(instance.into()),
            Some(Box::into_raw(boxed) as *const _),
        );
        let Ok(hwnd) = hwnd else {
            devlog::error("window create failed");
            return 1;
        };
        devlog::action("window up");
        state::WINDOW_OPEN.store(!tray_start, Ordering::Relaxed);
        UI_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        hostui::install(hwnd, scene_mode, &app.hub);
        tray_add(hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey(
            Some(hwnd),
            HOTKEY_MONITOR,
            windows::Win32::UI::Input::KeyboardAndMouse::MOD_CONTROL
                | windows::Win32::UI::Input::KeyboardAndMouse::MOD_ALT,
            0x4D,
        );
        SetTimer(Some(hwnd), 1, 200, None);
        if should_close_window(&app.stop, state::APP_EXIT.load(Ordering::SeqCst)) {
            devlog::action("window closing");
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            return 0;
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        message.wParam.0 as i32
    }
}

fn tray_data(hwnd: HWND, tip: &str) -> windows::Win32::UI::Shell::NOTIFYICONDATAW {
    let mut data = windows::Win32::UI::Shell::NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<windows::Win32::UI::Shell::NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: windows::Win32::UI::Shell::NIF_MESSAGE
            | windows::Win32::UI::Shell::NIF_ICON
            | windows::Win32::UI::Shell::NIF_TIP,
        uCallbackMessage: TRAY_MSG,
        ..Default::default()
    };
    let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let icon = hostui::load_icon(instance.into(), 16);
    if !icon.0.is_null() {
        data.hIcon = icon;
    }
    for (slot, ch) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = ch;
    }
    data
}

fn tray_add(hwnd: HWND) {
    unsafe {
        let mut data = tray_data(hwnd, "Frame Desktop");
        let _ = windows::Win32::UI::Shell::Shell_NotifyIconW(
            windows::Win32::UI::Shell::NIM_ADD,
            &mut data,
        );
    }
    devlog::action("tray icon added");
}

fn app_status() -> String {
    if state::SCENE_ACTIVE.load(Ordering::Relaxed) {
        let fps = state::SCENE_FPS.load(Ordering::Relaxed);
        if state::SHOW_FPS.load(Ordering::Relaxed) && fps > 0 {
            format!("Frame Desktop, {fps} fps")
        } else {
            "Frame Desktop".to_string()
        }
    } else if state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
        let mbps = state::BITRATE_BPS.load(Ordering::Relaxed) / 1_000_000;
        format!("Frame Desktop, streaming, {mbps} Mbit/s")
    } else if state::OVERLAY_MODE.load(Ordering::Relaxed) {
        "Frame Desktop, dashboard".to_string()
    } else {
        "Frame Desktop".to_string()
    }
}

/// The window timer calls this 5 times a second; the shell only hears about
/// a tooltip that changed.
fn tray_update(hwnd: HWND) {
    let tip = app_status();
    {
        let mut shown = TRAY_TIP.lock().unwrap_or_else(|poison| poison.into_inner());
        if *shown == tip {
            return;
        }
        shown.clone_from(&tip);
    }
    unsafe {
        let mut data = tray_data(hwnd, &tip);
        data.uFlags = windows::Win32::UI::Shell::NIF_TIP;
        let _ = windows::Win32::UI::Shell::Shell_NotifyIconW(
            windows::Win32::UI::Shell::NIM_MODIFY,
            &mut data,
        );
    }
}

fn show_settings_window(hwnd: HWND) {
    state::WINDOW_OPEN.store(true, Ordering::Relaxed);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
    hostui::repaint(hwnd);
}

/// Native menu. The owner is hidden after close, and a custom popup cannot
/// take capture from a window the shell will not foreground.
fn show_tray_menu(hwnd: HWND) {
    if TRAY_MENU_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let status = app_status();
    let startup = if hostui::startup::enabled() {
        "Start with Windows: on"
    } else {
        "Start with Windows"
    };
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        if !menu.0.is_null() {
            append_tray(menu, MF_STRING | MF_GRAYED, 0, &status);
            append_tray(menu, MF_SEPARATOR, 0, "");
            append_tray(menu, MF_STRING, ID_TRAY_SHOW, "Show window");
            append_tray(menu, MF_STRING, ID_TRAY_MONITOR, "Cycle monitor");
            append_tray(menu, MF_STRING, ID_TRAY_STEAMVR, "Launch SteamVR");
            append_tray(menu, MF_STRING, ID_TRAY_STARTUP, startup);
            append_tray(menu, MF_SEPARATOR, 0, "");
            append_tray(menu, MF_STRING, ID_TRAY_QUIT, "Quit");
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }
    TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
}

fn append_tray(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, label: &str) {
    let wide = widestring(label);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
    }
}

fn tray_remove(hwnd: HWND) {
    unsafe {
        let mut data = tray_data(hwnd, "");
        let _ = windows::Win32::UI::Shell::Shell_NotifyIconW(
            windows::Win32::UI::Shell::NIM_DELETE,
            &mut data,
        );
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            let code = state::APP_EXIT.load(Ordering::SeqCst);
            let stopped = user_state(hwnd).is_some_and(|state| state.stop.load(Ordering::Relaxed));
            if stopped || next_process(code) != NextProcess::Stay {
                if let Some(state) = user_state(hwnd) {
                    state.quitting.store(true, Ordering::Relaxed);
                    state.stop.store(true, Ordering::Relaxed);
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if let Some(state) = user_state(hwnd) {
                hostui::refresh(hwnd, &state.hub);
            }
            tray_update(hwnd);
            LRESULT(0)
        }
        SHUTDOWN_MSG => {
            if let Some(state) = user_state(hwnd) {
                state.quitting.store(true, Ordering::Relaxed);
                state.stop.store(true, Ordering::Relaxed);
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            hostui::control_color(wparam, lparam)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_MONITOR {
                let count = capture::enumerate_monitors().len().max(1);
                let next = (state::MONITOR_INDEX.load(Ordering::Relaxed) + 1) % count;
                state::MONITOR_INDEX.store(next, Ordering::Relaxed);
                if let Some(state) = user_state(hwnd) {
                    state.want_key.store(true, Ordering::Relaxed);
                }
                devlog::action(format!("hotkey monitor cycle to {next}"));
            }
            LRESULT(0)
        }
        TRAY_MSG => {
            let event = lparam.0 as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                show_settings_window(hwnd);
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_SHOWWINDOW => {
            state::WINDOW_OPEN.store(wparam.0 != 0, Ordering::Relaxed);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xffff;
            let notify = (wparam.0 >> 16) & 0xffff;
            if notify == BN_CLICKED as usize && id == hostui::ID_MODE_SCENE as usize {
                switch_to_steamvr(hwnd);
                return LRESULT(0);
            }
            if notify == BN_CLICKED as usize && id == hostui::ID_MODE_STREAM as usize {
                request_mode_switch(hwnd, false);
                return LRESULT(0);
            }
            if notify == BN_CLICKED as usize && id == hostui::ID_HEADSET_APP as usize {
                if let Some(state) = user_state(hwnd) {
                    hostui::open_headset_app(hwnd, &state.hub);
                }
                return LRESULT(0);
            }
            if notify == BN_CLICKED as usize && id == hostui::ID_UPDATE as usize {
                if let Some(state) = user_state(hwnd) {
                    hostui::on_update_click(hwnd, &state.hub);
                    hostui::refresh(hwnd, &state.hub);
                }
                return LRESULT(0);
            }
            if hostui::handles(id) {
                if let Some(state) = user_state(hwnd) {
                    hostui::on_command(hwnd, id, notify, &state.hub);
                    hostui::refresh(hwnd, &state.hub);
                }
                return LRESULT(0);
            }
            match id {
                ID_TRAY_SHOW => show_settings_window(hwnd),
                ID_TRAY_MONITOR => {
                    let count = capture::enumerate_monitors().len().max(1);
                    let next = (state::MONITOR_INDEX.load(Ordering::Relaxed) + 1) % count;
                    state::MONITOR_INDEX.store(next, Ordering::Relaxed);
                    if let Some(state) = user_state(hwnd) {
                        state.want_key.store(true, Ordering::Relaxed);
                    }
                    devlog::action(format!("tray monitor cycle to {next}"));
                }
                ID_TRAY_STEAMVR => {
                    switch_to_steamvr(hwnd);
                }
                ID_TRAY_STARTUP => {
                    if let Some(state) = user_state(hwnd) {
                        hostui::startup::toggle(hwnd, &state.hub);
                    }
                }
                ID_TRAY_QUIT => {
                    state::APP_EXIT.store(state::EXIT_QUIT, Ordering::SeqCst);
                    if let Some(state) = user_state(hwnd) {
                        state.quitting.store(true, Ordering::Relaxed);
                        state.stop.store(true, Ordering::Relaxed);
                    }
                    hostsys::keep_awake(false);
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let _ = FillRect(dc, &paint.rcPaint, GetSysColorBrush(COLOR_BTNFACE));
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_CLOSE => {
            // Closing the window hides it to the tray (W1); Quit stops the host.
            let quitting =
                user_state(hwnd).is_some_and(|state| state.quitting.load(Ordering::Relaxed));
            if quitting {
                let _ = DestroyWindow(hwnd);
            } else {
                devlog::action("window hidden to tray");
                state::WINDOW_OPEN.store(false, Ordering::Relaxed);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            UI_HWND.store(0, Ordering::SeqCst);
            tray_remove(hwnd);
            let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !raw.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(raw));
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn switch_to_steamvr(hwnd: HWND) {
    let Some(model) = hostui::model_snapshot() else {
        return;
    };
    if !model.overlay && model.scene {
        return;
    }
    if let Some(app_state) = user_state(hwnd) {
        let accepted = {
            let mut machine = app_state.hub.vr.lock().unwrap();
            machine.request_launch(0, Instant::now())
        };
        if accepted && !hostsys::launch_steamvr() {
            app_state.hub.vr.lock().unwrap().on_launch_failed();
        }
    }
    notify_client_vr_launch();
    request_mode_switch(hwnd, true);
}

fn notify_client_vr_launch() {
    if !state::CLIENT_CONNECTED.load(Ordering::Relaxed) {
        return;
    }
    state::request_client_vr_yield();
    let deadline = Instant::now() + std::time::Duration::from_millis(120);
    while state::client_vr_yield_pending() && Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn request_mode_switch(hwnd: HWND, want_scene: bool) {
    if !state::resume_after_standalone(state::scene_resume_armed(), !want_scene) {
        state::clear_scene_resume();
    }
    let Some(model) = hostui::model_snapshot() else {
        return;
    };
    if !model.overlay && model.scene == want_scene {
        return;
    }
    state::APP_EXIT.store(
        if want_scene {
            state::EXIT_TO_SCENE
        } else {
            state::EXIT_TO_STREAM
        },
        Ordering::SeqCst,
    );
    devlog::action(if want_scene {
        "switch to SteamVR"
    } else {
        "switch to standalone"
    });
    if let Some(state) = user_state(hwnd) {
        state.quitting.store(true, Ordering::Relaxed);
        state.stop.store(true, Ordering::Relaxed);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn user_state(hwnd: HWND) -> Option<&'static AppState> {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const AppState;
    if raw.is_null() {
        None
    } else {
        Some(unsafe { &*raw })
    }
}

fn widestring(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::{should_close_window, widestring};

    #[test]
    fn ui_window_closes_on_stop_or_exit_code() {
        let running = AtomicBool::new(false);
        let stopped = AtomicBool::new(true);
        assert!(!should_close_window(&running, crate::state::EXIT_NONE));
        assert!(should_close_window(&stopped, crate::state::EXIT_NONE));
        assert!(should_close_window(&running, crate::state::EXIT_QUIT));
        assert!(should_close_window(&running, crate::state::EXIT_TO_STREAM));
        assert!(should_close_window(&running, crate::state::EXIT_TO_SCENE));
        assert!(should_close_window(&running, crate::state::EXIT_STEAMVR_CLOSED));
        assert!(should_close_window(&running, crate::state::EXIT_YIELD_TO_GAME));
    }

    #[test]
    fn widestring_encodes_utf16_with_nul_terminator() {
        assert_eq!(widestring(""), vec![0]);
        assert_eq!(widestring("AB"), vec![65, 66, 0]);
    }
}
