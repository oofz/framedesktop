//! Windows shell integration: DPI awareness, font smoothing, keep-awake,
//! start-with-Windows, tray helpers, DPAPI, and launching SteamVR (W1/W2/V1).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows::Win32::System::Registry::{
    RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    RRF_RT_REG_DWORD,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, FE_FONTSMOOTHINGCLEARTYPE, FE_FONTSMOOTHINGSTANDARD, SPIF_SENDCHANGE,
    SPI_GETFONTSMOOTHINGTYPE, SPI_SETFONTSMOOTHINGTYPE,
};

/// Windows computer name for the discovery beacon. Semicolons and equals
/// signs are spaces so the beacon line stays one field.
pub fn computer_name() -> String {
    let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Frame Desktop".into());
    let name = name.trim();
    if name.is_empty() {
        return "Frame Desktop".into();
    }
    name.chars().map(|ch| if ch == ';' || ch == '=' { ' ' } else { ch }).collect()
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Per-Monitor-V2 DPI awareness (Q2). Must run before any window or capture.
pub fn set_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    crate::devlog::action("dpi awareness per-monitor-v2");
}

/// Older builds switched font smoothing to grayscale while streaming without
/// writing the profile, so a run killed mid-stream left the live setting
/// changed. The user wants system text left alone: only ever put it back.
pub fn restore_profile_font_smoothing() {
    let Some(saved) = profile_font_smoothing_type() else {
        return;
    };
    unsafe {
        let mut current = 0u32;
        let _ = SystemParametersInfoW(
            SPI_GETFONTSMOOTHINGTYPE,
            0,
            Some(&mut current as *mut u32 as *mut _),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if current == saved {
            return;
        }
        let _ = SystemParametersInfoW(SPI_SETFONTSMOOTHINGTYPE, 0, Some(saved as usize as *mut _), SPIF_SENDCHANGE);
    }
    crate::devlog::action(format!("font smoothing put back to the profile type {saved}"));
}

fn profile_font_smoothing_type() -> Option<u32> {
    let key = wide("Control Panel\\Desktop");
    let name = wide("FontSmoothingType");
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    let known = value == FE_FONTSMOOTHINGSTANDARD || value == FE_FONTSMOOTHINGCLEARTYPE;
    (status.is_ok() && known).then_some(value)
}

/// Lock the workstation (W14, opt-in via `lock_on_disconnect=1` in the
/// host settings; off by default so a dropped link never locks anyone
/// out of their own PC unexpectedly).
pub fn lock_workstation() {
    unsafe {
        let _ = windows::Win32::System::Shutdown::LockWorkStation();
    }
    crate::devlog::action("workstation locked on disconnect (opt-in)");
}

pub fn keep_awake(on: bool) {
    unsafe {
        if on {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        } else {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

pub fn set_start_with_windows(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let name = wide("FrameDesktop");
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            PWSTR::null(),
            windows::Win32::System::Registry::REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .is_ok()
        {
            if on {
                if let Ok(exe) = std::env::current_exe() {
                    let value = wide(&format!("\"{}\" --tray", exe.display()));
                    let bytes: Vec<u8> = value.iter().flat_map(|c| c.to_le_bytes()).collect();
                    let _ = RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&bytes));
                    crate::devlog::action("start with windows on");
                }
            } else {
                let _ = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
                crate::devlog::action("start with windows off");
            }
            let _ = CloseHandle(HANDLE(key.0 as _));
        }
    }
}

pub fn dpapi_protect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        if CryptProtectData(&input, PCWSTR::null(), None, None, None, 0, &mut out).is_err() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        Some(bytes)
    }
}

pub fn dpapi_unprotect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        if CryptUnprotectData(&input, None, None, None, None, 0, &mut out).is_err() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        Some(bytes)
    }
}

/// Launch SteamVR through its Steam URL (V1). Returns false when the
/// shell reports the launch did not start (result <= 32).
pub fn launch_steamvr() -> bool {
    let result = unsafe {
        let verb = wide("open");
        let url = wide("steam://rungameid/250820");
        ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(url.as_ptr()), PCWSTR::null(), PCWSTR::null(), windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL)
    };
    let ok = result.0 as usize > 32;
    if ok {
        crate::state::STEAMVR_ACTIVE.store(true, Ordering::Relaxed);
    }
    crate::devlog::action(format!("launch steamvr requested ok={ok}"));
    ok
}

/// Ask SteamVR to quit. The path comes from the OpenVR runtime list, then
/// a normal Program Files Steam install. This does not quit Steam.
pub fn leave_steamvr() -> bool {
    let Some(exe) = vrmonitor_exe() else {
        crate::devlog::action("leave steamvr: vrmonitor not found");
        return false;
    };
    let result = unsafe {
        let verb = wide("open");
        let file = wide(&exe);
        let params = wide("--quit");
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    let ok = result.0 as usize > 32;
    crate::devlog::action(format!("leave steamvr ok={ok}"));
    ok
}

fn vrmonitor_exe() -> Option<String> {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let path = std::path::Path::new(&local).join("openvr").join("openvrpaths.vrpath");
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Some(exe) = vrmonitor_from_vrpath(&text) {
                if std::path::Path::new(&exe).is_file() {
                    return Some(exe);
                }
            }
        }
    }
    for root in steam_install_roots() {
        let exe = root.join("steamapps").join("common").join("SteamVR").join("bin").join("win64").join("vrmonitor.exe");
        if exe.is_file() {
            return Some(exe.to_string_lossy().into_owned());
        }
    }
    None
}

fn steam_install_roots() -> Vec<std::path::PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
        .map(|root| std::path::PathBuf::from(root).join("Steam"))
        .filter(|path| path.is_dir())
        .collect()
}

pub(crate) fn vrmonitor_from_vrpath(text: &str) -> Option<String> {
    for part in text.split('"') {
        let path = part.replace("\\\\", "\\");
        if !path.to_ascii_lowercase().contains("steamvr") {
            continue;
        }
        let exe = std::path::Path::new(&path).join("bin").join("win64").join("vrmonitor.exe");
        return Some(exe.to_string_lossy().into_owned());
    }
    None
}

/// A live SteamVR session is the compositor. `vrserver.exe` often stays
/// behind after the session is gone, and that must not open the scene.
pub fn steamvr_session_live() -> bool {
    process_running("vrcompositor.exe")
}

pub fn process_running(name: &str) -> bool {
    let mut found = false;
    each_process(|entry| {
        found = process_exe(entry).eq_ignore_ascii_case(name);
        found
    });
    found
}

/// File name of a live process, without its directory. `None` if it is gone.
pub(crate) fn process_name(pid: u32) -> Option<String> {
    let mut found = None;
    each_process(|entry| {
        if entry.th32ProcessID != pid {
            return false;
        }
        found = Some(process_exe(entry));
        true
    });
    found
}

fn process_exe(entry: &PROCESSENTRY32W) -> String {
    let exe: Vec<u16> = entry.szExeFile.iter().take_while(|c| **c != 0).copied().collect();
    String::from_utf16_lossy(&exe)
}

fn each_process(mut visit: impl FnMut(&PROCESSENTRY32W) -> bool) {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                if visit(&entry) {
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
}

/// After a SteamVR launch, wait for the VR server to appear and then exit;
/// on exit the desktop session resumes with a fresh keyframe (V1).
pub fn spawn_steamvr_watcher(want_key: std::sync::Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("steamvr-watch".into())
        .spawn(move || {
            let mut seen = false;
            for _ in 0..600 {
                std::thread::sleep(Duration::from_secs(1));
                let running = process_running("vrserver.exe");
                if running {
                    seen = true;
                }
                if seen && !running {
                    break;
                }
                if !seen && !crate::state::STEAMVR_ACTIVE.load(Ordering::Relaxed) {
                    return;
                }
            }
            crate::state::STEAMVR_ACTIVE.store(false, Ordering::Relaxed);
            want_key.store(true, Ordering::Relaxed);
            crate::devlog::action("steamvr exited, desktop resume requested");
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::vrmonitor_from_vrpath;

    #[test]
    fn vrpath_runtime_points_at_vrmonitor() {
        let text = r#"{ "runtime": [ "C:\\Program Files (x86)\\Steam\\steamapps\\common\\SteamVR" ] }"#;
        let exe = vrmonitor_from_vrpath(text).unwrap();
        assert!(exe.ends_with(r"SteamVR\bin\win64\vrmonitor.exe"), "{exe}");
    }
}
