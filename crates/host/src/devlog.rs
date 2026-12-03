//! `--dev` / `FRAME_DESKTOP_DEV=1` writes one timestamped line per action.
//!
//! Only builds with the `dev` feature have either switch. Without it
//! `requested()` is the constant `false`, every branch behind it compiles
//! out, and no log file is ever opened.

pub use imp::{action, error, init, requested};

#[cfg(feature = "dev")]
mod imp {
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    static LOG: Mutex<Option<File>> = Mutex::new(None);

    pub fn requested() -> bool {
        std::env::args().any(|arg| arg == "--dev")
            || std::env::var("FRAME_DESKTOP_DEV").as_deref() == Ok("1")
    }

    pub fn init(path: &Path) {
        let file = match File::create(path) {
            Ok(file) => file,
            Err(err) => {
                eprintln!("{} ERROR dev log {}: {err}", stamp(), path.display());
                return;
            }
        };
        *LOG.lock().unwrap() = Some(file);
        action(format!("dev log {}", path.display()));
    }

    pub fn action(message: impl std::fmt::Display) {
        write_line(&format!("{} {}", stamp(), message));
    }

    pub fn error(message: impl std::fmt::Display) {
        write_line(&format!("{} ERROR {}", stamp(), message));
    }

    fn write_line(line: &str) {
        let mut guard = LOG.lock().unwrap();
        let Some(file) = guard.as_mut() else {
            return;
        };
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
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
}

/// Distribution build: no switch, no file, no output.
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

    #[inline(always)]
    pub fn error(_message: impl std::fmt::Display) {}

    const _: () = assert!(!requested(), "a build without the dev feature has no dev mode");
}
