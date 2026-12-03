//! Start with Windows: the switch and the tray item share one value. The
//! settings mirror and the switch change on the UI thread; the Run key is
//! written on a worker so a slow registry never stalls a paint.

use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::thread::JoinHandle;

use windows::Win32::Foundation::HWND;

use super::{child, redraw, ID_STARTUP, STARTUP_ON};
use crate::control::ControlHub;

/// Serializes Run-key writes. Each write reads the value when it runs, so
/// the last one always matches the last click.
static WRITE: Mutex<()> = Mutex::new(());

pub fn enabled() -> bool {
    STARTUP_ON.load(Ordering::Relaxed)
}

/// Flips the value from the tray menu or the switch.
pub fn toggle(hwnd: HWND, hub: &ControlHub) {
    set(hwnd, hub, !enabled());
}

pub(crate) fn set(hwnd: HWND, hub: &ControlHub, on: bool) {
    STARTUP_ON.store(on, Ordering::Relaxed);
    if let Ok(mut settings) = hub.settings.lock() {
        settings.set("start_with_windows", if on { "1" } else { "0" });
    }
    if let Some(switch) = child(hwnd, ID_STARTUP) {
        redraw::invalidate(switch);
    }
    write_in_background(crate::hostsys::set_start_with_windows, enabled);
}

fn write_in_background(write: fn(bool), value: fn() -> bool) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let _turn = WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
        write(value());
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    static WANTED: AtomicBool = AtomicBool::new(false);
    static WRITTEN: Mutex<Vec<bool>> = Mutex::new(Vec::new());

    fn fake_write(on: bool) {
        std::thread::sleep(std::time::Duration::from_millis(5));
        WRITTEN.lock().unwrap().push(on);
    }

    fn wanted() -> bool {
        WANTED.load(Ordering::Relaxed)
    }

    #[test]
    fn rapid_toggles_leave_the_last_value_written() {
        let mut workers = Vec::new();
        for click in 0..7 {
            WANTED.store(click % 2 == 0, Ordering::Relaxed);
            workers.push(write_in_background(fake_write, wanted));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        let written = WRITTEN.lock().unwrap();
        assert_eq!(written.len(), 7);
        assert_eq!(written.last(), Some(&true), "seven clicks from off end on");
    }
}
