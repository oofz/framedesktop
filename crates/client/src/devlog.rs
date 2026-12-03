//! `--dev` / `FRAME_DESKTOP_DEV=1` writes one timestamped line per action.
//! Errors always go to stderr.
//!
//! Only builds with the `dev` feature have either switch. Without it
//! `requested()` is the constant `false`, actions compile to nothing, and no
//! log file is ever opened.

use std::time::{SystemTime, UNIX_EPOCH};

pub use imp::{action, init, requested};

pub fn error(message: impl std::fmt::Display) {
    let line = format!("{} ERROR {}", stamp(), message);
    imp::write_line(&line, false);
}

#[cfg(feature = "dev")]
mod imp {
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::sync::Mutex;

    static LOG: Mutex<Option<File>> = Mutex::new(None);

    pub fn requested() -> bool {
        std::env::args().any(|arg| arg == "--dev")
            || std::env::var("FRAME_DESKTOP_DEV").as_deref() == Ok("1")
    }

    pub fn init(path: &Path) {
        let file = match File::create(path) {
            Ok(file) => file,
            Err(err) => {
                eprintln!("{} ERROR dev log {}: {err}", super::stamp(), path.display());
                return;
            }
        };
        *LOG.lock().unwrap() = Some(file);
        action(format!("dev log {}", path.display()));
    }

    pub fn action(message: impl std::fmt::Display) {
        let line = format!("{} {}", super::stamp(), message);
        write_line(&line, true);
    }

    pub(super) fn write_line(line: &str, dev_only: bool) {
        let mut guard = LOG.lock().unwrap();
        if dev_only && guard.is_none() {
            return;
        }
        eprintln!("{line}");
        if let Some(file) = guard.as_mut() {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }
}

/// Distribution build: no switch and no file; errors still reach stderr.
#[cfg(not(feature = "dev"))]
mod imp {
    use std::path::Path;

    #[inline(always)]
    pub const fn requested() -> bool {
        false
    }

    #[inline(always)]
    pub fn init(_path: &Path) {}

    #[inline(always)]
    pub fn action(_message: impl std::fmt::Display) {}

    pub(super) fn write_line(line: &str, _dev_only: bool) {
        eprintln!("{line}");
    }

    const _: () = assert!(!requested(), "a build without the dev feature has no dev mode");
}

fn stamp() -> String {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = (y + if month <= 2 { 1 } else { 0 }) as i32;
    (year, month, day)
}
