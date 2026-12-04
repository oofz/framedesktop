//! Timestamped diagnostic log.
//!
//! - `--dev` / `FRAME_DESKTOP_DEV=1` (only in builds with the `dev` feature)
//!   enables dev-mode measurement switches and writes `FrameDesktop.log`.
//! - `-debug` / `--debug` (available in all builds, including release builds)
//!   enables opt-in troubleshooting logs in `%APPDATA%\FrameDesktop\debug.log`
//!   without turning on any dev measurement switches, dumps, or pairing bypasses.
//!
//! When neither flag is passed, no log file is opened and logging is a no-op.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: Mutex<Option<File>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Dev-mode measurement switch (`--dev` / `FRAME_DESKTOP_DEV=1`).
/// Only compiled in with the `dev` feature.
#[cfg(feature = "dev")]
pub fn requested() -> bool {
    std::env::args().any(|arg| arg == "--dev")
        || std::env::var("FRAME_DESKTOP_DEV").as_deref() == Ok("1")
}

/// Distribution build: dev mode is compiled out.
#[cfg(not(feature = "dev"))]
#[inline(always)]
pub const fn requested() -> bool {
    false
}

#[cfg(not(feature = "dev"))]
const _: () = assert!(!requested(), "a build without the dev feature has no dev mode");

/// Opt-in troubleshooting log switch (`-debug` or `--debug`). Works in both
/// dev and release builds without enabling any dev-only behavior.
pub fn debug_requested() -> bool {
    debug_flag_in(std::env::args().skip(1))
}

pub fn debug_flag_in<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().any(|arg| {
        let s = arg.as_ref();
        s.eq_ignore_ascii_case("-debug") || s.eq_ignore_ascii_case("--debug")
    })
}

pub fn debug_log_path() -> PathBuf {
    crate::settings::dir().join("debug.log")
}

pub fn init(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
    let truncate = std::fs::metadata(path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false);
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    let file = match opts.open(path) {
        Ok(file) => file,
        Err(err) => {
            eprintln!("{} ERROR log {}: {err}", stamp(), path.display());
            return;
        }
    };
    *LOG.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(file);
    ACTIVE.store(true, Ordering::Release);
    action(format!("=== log started pid={} {} ===", std::process::id(), path.display()));
}

#[cfg(test)]
pub fn close_for_test() {
    ACTIVE.store(false, Ordering::Release);
    *LOG.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
}

pub fn action(message: impl std::fmt::Display) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    write_line(&format!("{} {}", stamp(), message));
}

pub fn error(message: impl std::fmt::Display) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    write_line(&format!("{} ERROR {}", stamp(), message));
}

fn write_line(line: &str) {
    let mut guard = LOG.lock().unwrap_or_else(|poison| poison.into_inner());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_flag_matches_single_and_double_dash() {
        assert!(debug_flag_in(["-debug"]));
        assert!(debug_flag_in(["--debug"]));
        assert!(debug_flag_in(["--stream", "-DEBUG"]));
        assert!(!debug_flag_in(["--stream", "--scene"]));
        assert!(!debug_flag_in::<[&str; 0], &str>([]));
    }
}
