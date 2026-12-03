//! Fullscreen game detection for the headset's game look (G1).
//!
//! A game is in front when the foreground window sits on the streamed
//! monitor, is not the shell or this process, and either Windows reports
//! exclusive or busy fullscreen (`SHQueryUserNotificationState`) or the
//! window is captionless and covers the whole monitor (borderless). The
//! raw sample is debounced so alt-tab and overlays do not flicker the look.
//! The control channel reads [`game_in_front`] into the `cmd=stats` reply.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static GAME_IN_FRONT: AtomicBool = AtomicBool::new(false);

const SAMPLE_EVERY: Duration = Duration::from_millis(250);
const HOLD: Duration = Duration::from_secs(1);
const MONITOR_REFRESH: Duration = Duration::from_secs(5);

/// Debounced: a fullscreen game owns the streamed monitor.
pub fn game_in_front() -> bool {
    GAME_IN_FRONT.load(Ordering::Relaxed)
}

pub fn spawn() {
    let _ = std::thread::Builder::new().name("gamescope".into()).spawn(|| {
        let mut debounce = Debounce::new(HOLD);
        let mut monitor = win::streamed_monitor();
        let mut monitor_at = Instant::now();
        loop {
            std::thread::sleep(SAMPLE_EVERY);
            if monitor_at.elapsed() >= MONITOR_REFRESH {
                monitor = win::streamed_monitor();
                monitor_at = Instant::now();
            }
            let raw = monitor.is_some_and(win::sample);
            if let Some(stable) = debounce.update(raw, Instant::now()) {
                GAME_IN_FRONT.store(stable, Ordering::Relaxed);
                crate::devlog::action(format!("game in front {stable}"));
            }
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// `window` covers all of `monitor`. Borderless windows often overhang by
/// a few pixels, so overhang counts.
pub fn covers(window: Rect, monitor: Rect) -> bool {
    monitor.right > monitor.left
        && monitor.bottom > monitor.top
        && window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

/// Shell surfaces that can be foreground and full size without being a game.
pub fn is_shell_class(class: &str) -> bool {
    const SHELL: [&str; 10] = [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Windows.UI.Core.CoreWindow",
        "XamlExplorerHostIslandWindow",
        "MultitaskingViewFrame",
        "TaskSwitcherWnd",
        "ForegroundStaging",
        "LockScreenBackstopFrame",
    ];
    SHELL.iter().any(|name| name.eq_ignore_ascii_case(class))
}

/// Stable flag that flips only after the raw sample holds the new value
/// for `hold`.
#[derive(Debug, Clone, Copy)]
pub struct Debounce {
    hold: Duration,
    stable: bool,
    pending: Option<(bool, Instant)>,
}

impl Debounce {
    pub fn new(hold: Duration) -> Self {
        Self { hold, stable: false, pending: None }
    }

    /// Feed one raw sample. Returns the new stable value when it flips.
    pub fn update(&mut self, raw: bool, now: Instant) -> Option<bool> {
        if raw == self.stable {
            self.pending = None;
            return None;
        }
        match self.pending {
            Some((value, since)) if value == raw => {
                if now.saturating_duration_since(since) >= self.hold {
                    self.stable = raw;
                    self.pending = None;
                    return Some(raw);
                }
            }
            _ => self.pending = Some((raw, now)),
        }
        None
    }
}

mod win {
    use super::{covers, is_shell_class, Rect};
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowLongW, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, GWL_STYLE, WS_CAPTION,
    };

    /// The monitor being streamed, by the centre of its desktop rectangle.
    pub fn streamed_monitor() -> Option<isize> {
        let index = crate::state::MONITOR_INDEX.load(std::sync::atomic::Ordering::Relaxed);
        let monitors = crate::capture::enumerate_monitors();
        let info = monitors.iter().find(|m| m.index == index).or(monitors.first())?;
        let center = POINT { x: info.left + info.width as i32 / 2, y: info.top + info.height as i32 / 2 };
        let monitor = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONULL) };
        (!monitor.is_invalid()).then_some(monitor.0 as isize)
    }

    pub fn sample(streamed: isize) -> bool {
        unsafe {
            let window = GetForegroundWindow();
            if window.is_invalid() || window == GetShellWindow() || window == GetDesktopWindow() || IsIconic(window).as_bool() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, Some(&mut pid as *mut u32));
            if pid == GetCurrentProcessId() {
                return false;
            }
            let mut name = [0u16; 64];
            let n = GetClassNameW(window, &mut name);
            if n > 0 && is_shell_class(&String::from_utf16_lossy(&name[..n as usize])) {
                return false;
            }
            let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
            if monitor.is_invalid() || monitor.0 as isize != streamed {
                return false;
            }
            if let Ok(state) = SHQueryUserNotificationState() {
                if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_BUSY {
                    return true;
                }
            }
            let style = GetWindowLongW(window, GWL_STYLE) as u32;
            if style & WS_CAPTION.0 == WS_CAPTION.0 {
                return false;
            }
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return false;
            }
            let mut rect = RECT::default();
            if GetWindowRect(window, &mut rect).is_err() {
                return false;
            }
            covers(rect_of(rect), rect_of(info.rcMonitor))
        }
    }

    fn rect_of(rect: RECT) -> Rect {
        Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = Rect { left: 0, top: 0, right: 3440, bottom: 1440 };

    #[test]
    fn covers_needs_the_whole_monitor() {
        assert!(covers(MONITOR, MONITOR));
        assert!(covers(Rect { left: -8, top: -8, right: 3448, bottom: 1448 }, MONITOR), "overhang counts");
        assert!(!covers(Rect { left: 0, top: 0, right: 3440, bottom: 1400 }, MONITOR), "taskbar gap");
        assert!(!covers(Rect { left: 0, top: 0, right: 1920, bottom: 1080 }, MONITOR));
        let second = Rect { left: 3440, top: 0, right: 5360, bottom: 1080 };
        assert!(!covers(MONITOR, second), "other monitor");
        assert!(!covers(MONITOR, Rect { left: 0, top: 0, right: 0, bottom: 0 }), "empty monitor");
    }

    #[test]
    fn shell_classes_are_not_games() {
        for class in ["Progman", "WorkerW", "shell_traywnd", "Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"] {
            assert!(is_shell_class(class), "{class}");
        }
        for class in ["UnrealWindow", "UnityWndClass", "SDL_app", "Chrome_WidgetWin_1"] {
            assert!(!is_shell_class(class), "{class}");
        }
    }

    #[test]
    fn debounce_holds_before_flipping() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut d = Debounce::new(Duration::from_secs(1));
        assert!(!d.stable);
        assert_eq!(d.update(true, at(0)), None);
        assert_eq!(d.update(true, at(750)), None, "not held long enough");
        assert_eq!(d.update(true, at(1000)), Some(true));
        assert!(d.stable);
        assert_eq!(d.update(true, at(1250)), None, "no repeat");
    }

    #[test]
    fn debounce_ignores_blips() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut d = Debounce::new(Duration::from_secs(1));
        d.update(true, at(0));
        d.update(true, at(1000));
        assert!(d.stable);
        // An alt-tab blip shorter than the hold leaves the game flag on.
        assert_eq!(d.update(false, at(1250)), None);
        assert_eq!(d.update(false, at(1500)), None);
        assert_eq!(d.update(true, at(1750)), None);
        assert_eq!(d.update(false, at(2000)), None, "the blip restarts the clock");
        assert_eq!(d.update(false, at(2750)), None);
        assert_eq!(d.update(false, at(3000)), Some(false));
        assert!(!d.stable);
    }
}
