//! Safe same-directory Windows executable replacement, rollback, and cleanup.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::http::{MAX_EXE_BYTES, MIN_EXE_BYTES};

pub fn staged_path(exe: &Path) -> PathBuf {
    append_suffix(exe, ".new")
}

pub fn backup_path(exe: &Path) -> PathBuf {
    append_suffix(exe, ".old")
}

fn append_suffix(exe: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(exe.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

/// Best-effort startup cleanup of leftover `.old` / `.new` files next to `exe`.
pub fn cleanup_stale_for(exe: &Path) {
    let _ = fs::remove_file(backup_path(exe));
    let _ = fs::remove_file(staged_path(exe));
}

/// Checks size bounds and the Windows PE `MZ` header before trusting a downloaded binary.
pub fn validate_pe_file(path: &Path, min_bytes: u64, max_bytes: u64) -> Result<()> {
    let meta = fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    let len = meta.len();
    if len < min_bytes || len > max_bytes {
        bail!("unexpected binary size: {len} bytes");
    }
    let mut magic = [0u8; 2];
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    file.read_exact(&mut magic).context("read PE header")?;
    if &magic != b"MZ" {
        bail!("downloaded file is not a Windows executable");
    }
    Ok(())
}

pub fn validate_staged_exe(path: &Path) -> Result<()> {
    validate_pe_file(path, MIN_EXE_BYTES, MAX_EXE_BYTES)
}

/// Replaces `current_exe` with `staged_exe` using same-directory renames.
/// Windows permits renaming a running executable, so no external script is needed.
/// If moving `staged_exe` into place fails, `backup` is restored to `current_exe`.
pub fn swap_executable(current_exe: &Path, staged_exe: &Path) -> Result<()> {
    let backup = backup_path(current_exe);
    let _ = fs::remove_file(&backup);
    fs::rename(current_exe, &backup)
        .with_context(|| format!("rename {} -> {}", current_exe.display(), backup.display()))?;
    if let Err(err) = fs::rename(staged_exe, current_exe) {
        let _ = fs::rename(&backup, current_exe);
        return Err(err).with_context(|| {
            format!("rename {} -> {}", staged_exe.display(), current_exe.display())
        });
    }
    Ok(())
}

pub fn open_release_page(url: &str) -> bool {
    let verb = crate::hostsys::wide("open");
    let target = crate::hostsys::wide(url);
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    res.0 as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_replaces_exe_and_cleanup_removes_backup() {
        let dir = std::env::temp_dir().join(format!(
            "framedesktop-updater-swap-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("FrameDesktop.exe");
        let staged = staged_path(&exe);
        fs::write(&exe, b"MZold-binary").unwrap();
        fs::write(&staged, b"MZnew-binary").unwrap();
        validate_pe_file(&staged, 4, 1024).unwrap();

        swap_executable(&exe, &staged).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"MZnew-binary");
        assert_eq!(fs::read(backup_path(&exe)).unwrap(), b"MZold-binary");
        assert!(!staged.exists());

        cleanup_stale_for(&exe);
        assert!(!backup_path(&exe).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_rolls_back_when_staged_file_is_missing() {
        let dir = std::env::temp_dir().join(format!(
            "framedesktop-updater-rollback-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("FrameDesktop.exe");
        let staged = staged_path(&exe);
        fs::write(&exe, b"MZoriginal").unwrap();

        assert!(swap_executable(&exe, &staged).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"MZoriginal");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_pe_rejects_non_mz() {
        let dir = std::env::temp_dir().join(format!(
            "framedesktop-updater-pe-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("not-pe.bin");
        fs::write(&bad, b"<html>error</html>").unwrap();
        assert!(validate_pe_file(&bad, 4, 1024).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
