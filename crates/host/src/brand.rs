//! Steam and SteamVR branding artwork.
//!
//! 1. Sidecar SteamVR manifest art (`frame-desktop-tile.png` and
//!    `frame-desktop-capsule.png`) written beside `FrameDesktop.exe` so OpenVR
//!    manifests have both wide and portrait images.
//! 2. Steam non-Steam library artwork written into each user's
//!    `<Steam>/userdata/<id>/config/grid/` for any shortcut in `shortcuts.vdf`
//!    pointing at `FrameDesktop.exe`. Existing user artwork is never
//!    overwritten.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const TILE_NAME: &str = "frame-desktop-tile.png";
pub const CAPSULE_NAME: &str = "frame-desktop-capsule.png";

const TILE_PNG: &[u8] = include_bytes!("../../../assets/steamvr-460x215.png");
const HEADER_PNG: &[u8] = include_bytes!("../../../assets/steam-header-920x430.png");
const CAPSULE_PNG: &[u8] = include_bytes!("../../../assets/steam-capsule-600x900.png");
const HERO_PNG: &[u8] = include_bytes!("../../../assets/steam-hero-1920x620.png");
const LOGO_PNG: &[u8] = include_bytes!("../../../assets/steam-logo-1280x360.png");
pub(crate) const ICON_PNG: &[u8] = include_bytes!("../../../assets/steam-icon-256.png");

/// Steam client builds require an explicit `logoPosition` in `<appid>.json`
/// before rendering `<appid>_logo.png` over `<appid>_hero.png`.
const LOGO_POSITION_JSON: &[u8] =
    br#"{"nVersion":1,"logoPosition":{"pinnedPosition":"CenterCenter","nWidthPct":50,"nHeightPct":50}}"#;

pub fn install_tile(dir: &Path) -> Result<PathBuf> {
    write_if_changed(&dir.join(TILE_NAME), TILE_PNG)
}

pub fn install_capsule(dir: &Path) -> Result<PathBuf> {
    write_if_changed(&dir.join(CAPSULE_NAME), CAPSULE_PNG)
}

pub fn install_sidecar_art(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let tile = install_tile(dir)?;
    let capsule = install_capsule(dir)?;
    Ok((tile, capsule))
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    if std::fs::read(path).ok().as_deref() != Some(bytes) {
        std::fs::write(path, bytes).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(path.to_path_buf())
}

pub fn json_path(path: &str) -> String {
    path.replace('\\', "\\\\")
}

/// Scans Steam's read-only `userdata/*/config/shortcuts.vdf` files for any
/// non-Steam shortcut targeting `FrameDesktop.exe` and installs missing
/// vertical capsule, wide header, hero banner, logo, icon, and logo-position
/// files into `config/grid/`. Returns the number of files written.
pub fn install_steam_grid_art(exe: &Path) -> usize {
    let mut written = 0usize;
    for root in steam_roots() {
        written += install_steam_grid_art_in_root(&root, exe);
    }
    written
}

fn install_steam_grid_art_in_root(steam_root: &Path, exe: &Path) -> usize {
    let userdata = steam_root.join("userdata");
    let Ok(entries) = std::fs::read_dir(&userdata) else {
        return 0;
    };
    let mut written = 0usize;
    for entry in entries.flatten() {
        let user_dir = entry.path();
        if !user_dir.is_dir() {
            continue;
        }
        let config_dir = user_dir.join("config");
        let shortcuts_path = config_dir.join("shortcuts.vdf");
        let Ok(bytes) = std::fs::read(&shortcuts_path) else {
            continue;
        };
        let appids = matching_shortcut_appids(&bytes, exe);
        if appids.is_empty() {
            continue;
        }
        let grid_dir = config_dir.join("grid");
        for appid in appids {
            let count = install_grid_art_for_appid(&grid_dir, appid);
            if count > 0 {
                crate::devlog::action(format!("installed {count} Steam grid files for shortcut appid {appid}"));
                written += count;
            }
        }
    }
    written
}

/// Writes any missing Steam grid artwork files for `appid` into `grid_dir`.
/// Never overwrites an existing `.png`/`.jpg`/`.jpeg` artwork file so user
/// customizations stay intact.
pub(crate) fn install_grid_art_for_appid(grid_dir: &Path, appid: u32) -> usize {
    if std::fs::create_dir_all(grid_dir).is_err() {
        return 0;
    }
    let slots: [(&str, &[u8]); 5] = [
        ("p", CAPSULE_PNG),
        ("", HEADER_PNG),
        ("_hero", HERO_PNG),
        ("_logo", LOGO_PNG),
        ("_icon", ICON_PNG),
    ];
    let mut written = 0usize;
    for (suffix, bytes) in slots {
        let stem = format!("{appid}{suffix}");
        if has_existing_image(grid_dir, &stem) {
            continue;
        }
        if std::fs::write(grid_dir.join(format!("{stem}.png")), bytes).is_ok() {
            written += 1;
        }
    }
    let json_path = grid_dir.join(format!("{appid}.json"));
    let needs_json = match std::fs::read_to_string(&json_path) {
        Ok(text) => !text.contains("logoPosition"),
        Err(_) => true,
    };
    if needs_json && std::fs::write(&json_path, LOGO_POSITION_JSON).is_ok() {
        written += 1;
    }
    written
}

fn has_existing_image(dir: &Path, stem: &str) -> bool {
    ["png", "jpg", "jpeg"]
        .into_iter()
        .any(|ext| dir.join(format!("{stem}.{ext}")).is_file())
}

#[derive(Debug, PartialEq, Eq)]
struct ShortcutEntry {
    appid: Option<u32>,
    raw_exe: String,
    app_name: String,
}

fn matching_shortcut_appids(vdf: &[u8], exe: &Path) -> Vec<u32> {
    let target = normalize_exe_path(&exe.to_string_lossy());
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in parse_shortcuts_vdf(vdf) {
        if !shortcut_matches_exe(&entry.raw_exe, &target) {
            continue;
        }
        let appid = entry
            .appid
            .filter(|id| *id >= 0x8000_0000)
            .unwrap_or_else(|| legacy_shortcut_appid(&entry.raw_exe, &entry.app_name));
        if seen.insert(appid) {
            out.push(appid);
        }
    }
    out
}

fn normalize_exe_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    let without_verbatim = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    without_verbatim.replace('/', "\\").to_ascii_lowercase()
}

fn shortcut_matches_exe(raw_exe: &str, normalized_target: &str) -> bool {
    let norm = normalize_exe_path(raw_exe);
    if norm.is_empty() {
        return false;
    }
    if norm == normalized_target {
        return true;
    }
    norm == "framedesktop.exe" || norm.ends_with("\\framedesktop.exe")
}

/// Valve's pre-2023 non-Steam shortcut AppID formula, used only if a
/// `shortcuts.vdf` entry lacks an explicit `appid` integer field.
fn legacy_shortcut_appid(raw_exe: &str, app_name: &str) -> u32 {
    let mut key = Vec::with_capacity(raw_exe.len() + app_name.len());
    key.extend_from_slice(raw_exe.as_bytes());
    key.extend_from_slice(app_name.as_bytes());
    crc32_ieee(&key) | 0x8000_0000
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Parses Valve's binary VDF `shortcuts.vdf` without external dependencies.
fn parse_shortcuts_vdf(data: &[u8]) -> Vec<ShortcutEntry> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < data.len() {
        let tag = data[pos];
        pos += 1;
        if tag == 0x08 {
            break;
        }
        let Some(key) = read_cstr(data, &mut pos) else {
            break;
        };
        if tag == 0x00 && key.eq_ignore_ascii_case("shortcuts") {
            parse_shortcuts_map(data, &mut pos, &mut out);
        } else if !skip_vdf_value(data, &mut pos, tag) {
            break;
        }
    }
    out
}

fn parse_shortcuts_map(data: &[u8], pos: &mut usize, out: &mut Vec<ShortcutEntry>) {
    while *pos < data.len() {
        let tag = data[*pos];
        *pos += 1;
        if tag == 0x08 {
            return;
        }
        let Some(_index) = read_cstr(data, pos) else {
            return;
        };
        if tag == 0x00 {
            if let Some(entry) = parse_shortcut_entry(data, pos) {
                out.push(entry);
            }
        } else if !skip_vdf_value(data, pos, tag) {
            return;
        }
    }
}

fn parse_shortcut_entry(data: &[u8], pos: &mut usize) -> Option<ShortcutEntry> {
    let mut appid = None;
    let mut raw_exe = String::new();
    let mut app_name = String::new();
    while *pos < data.len() {
        let tag = data[*pos];
        *pos += 1;
        if tag == 0x08 {
            return Some(ShortcutEntry { appid, raw_exe, app_name });
        }
        let key = read_cstr(data, pos)?;
        match tag {
            0x01 => {
                let value = read_cstr(data, pos)?;
                if key.eq_ignore_ascii_case("exe") {
                    raw_exe = value;
                } else if key.eq_ignore_ascii_case("appname") {
                    app_name = value;
                }
            }
            0x02 => {
                let raw = read_bytes::<4>(data, pos)?;
                if key.eq_ignore_ascii_case("appid") {
                    appid = Some(u32::from_le_bytes(raw));
                }
            }
            other => {
                if !skip_vdf_value(data, pos, other) {
                    return None;
                }
            }
        }
    }
    None
}

fn skip_vdf_value(data: &[u8], pos: &mut usize, tag: u8) -> bool {
    match tag {
        0x00 => {
            while *pos < data.len() {
                let child = data[*pos];
                *pos += 1;
                if child == 0x08 {
                    return true;
                }
                if read_cstr(data, pos).is_none() || !skip_vdf_value(data, pos, child) {
                    return false;
                }
            }
            false
        }
        0x01 => read_cstr(data, pos).is_some(),
        0x02 | 0x03 | 0x04 | 0x06 => read_bytes::<4>(data, pos).is_some(),
        0x05 => {
            while *pos + 1 < data.len() {
                let lo = data[*pos];
                let hi = data[*pos + 1];
                *pos += 2;
                if lo == 0 && hi == 0 {
                    return true;
                }
            }
            false
        }
        0x07 => read_bytes::<8>(data, pos).is_some(),
        _ => false,
    }
}

fn read_cstr(data: &[u8], pos: &mut usize) -> Option<String> {
    let start = *pos;
    let rel_end = data.get(start..)?.iter().position(|&b| b == 0)?;
    let slice = &data[start..start + rel_end];
    *pos = start + rel_end + 1;
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn read_bytes<const N: usize>(data: &[u8], pos: &mut usize) -> Option<[u8; N]> {
    let end = pos.checked_add(N)?;
    let slice = data.get(*pos..end)?;
    *pos = end;
    slice.try_into().ok()
}

fn steam_roots() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for path in registry_steam_paths() {
        candidates.push(path);
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let vrpath = Path::new(&local).join("openvr").join("openvrpaths.vrpath");
        if let Ok(text) = std::fs::read_to_string(vrpath) {
            candidates.extend(steam_roots_from_vrpath(&text));
        }
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(root) = std::env::var(var) {
            candidates.push(PathBuf::from(root).join("Steam"));
        }
    }
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for path in candidates {
        let cleaned = path.to_string_lossy().replace('/', "\\");
        let trimmed = cleaned.trim_end_matches('\\');
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        let candidate = PathBuf::from(trimmed);
        if candidate.join("userdata").is_dir() && seen.insert(key) {
            roots.push(candidate);
        }
    }
    roots
}

fn steam_roots_from_vrpath(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for part in text.split('"') {
        let path_str = part.replace("\\\\", "\\").replace('/', "\\");
        let lower = path_str.to_ascii_lowercase();
        if lower.ends_with("\\config") {
            if let Some(parent) = Path::new(&path_str).parent() {
                out.push(parent.to_path_buf());
            }
        } else if let Some(idx) = lower.find("\\steamapps\\common\\steamvr") {
            out.push(PathBuf::from(&path_str[..idx]));
        }
    }
    out
}

fn registry_steam_paths() -> Vec<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    };

    let queries: [(HKEY, &str, &str); 3] = [
        (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
    ];
    let mut out = Vec::new();
    for (hive, subkey, value) in queries {
        let subkey_w = crate::hostsys::wide(subkey);
        let value_w = crate::hostsys::wide(value);
        let mut bytes = 0u32;
        let ok = unsafe {
            RegGetValueW(
                hive,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut bytes),
            )
            .is_ok()
        };
        if !ok || bytes < 2 || bytes > 4096 {
            continue;
        }
        let mut buf = vec![0u16; (bytes as usize + 1) / 2];
        let ok = unsafe {
            RegGetValueW(
                hive,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut bytes),
            )
            .is_ok()
        };
        if !ok {
            continue;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let text = String::from_utf16_lossy(&buf[..len]).replace('/', "\\");
        if !text.is_empty() {
            out.push(PathBuf::from(text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_cstr(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    }

    fn push_str(buf: &mut Vec<u8>, key: &str, val: &str) {
        buf.push(0x01);
        push_cstr(buf, key);
        push_cstr(buf, val);
    }

    fn push_u32(buf: &mut Vec<u8>, key: &str, val: u32) {
        buf.push(0x02);
        push_cstr(buf, key);
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn sample_shortcuts_vdf(appid: Option<u32>, exe: &str, name: &str) -> Vec<u8> {
        let mut vdf = Vec::new();
        vdf.push(0x00);
        push_cstr(&mut vdf, "shortcuts");

        // Entry 0: unrelated app with nested tags map
        vdf.push(0x00);
        push_cstr(&mut vdf, "0");
        push_u32(&mut vdf, "appid", 0x9123_4567);
        push_str(&mut vdf, "AppName", "Other App");
        push_str(&mut vdf, "Exe", r#""C:\Games\Other\other.exe""#);
        vdf.push(0x00);
        push_cstr(&mut vdf, "tags");
        push_str(&mut vdf, "0", "favorite");
        vdf.push(0x08);
        vdf.push(0x08);

        // Entry 1: target app
        vdf.push(0x00);
        push_cstr(&mut vdf, "1");
        if let Some(id) = appid {
            push_u32(&mut vdf, "appid", id);
        }
        push_str(&mut vdf, "appname", name);
        push_str(&mut vdf, "exe", exe);
        push_u32(&mut vdf, "openvr", 1);
        vdf.push(0x00);
        push_cstr(&mut vdf, "tags");
        vdf.push(0x08);
        vdf.push(0x08);

        vdf.push(0x08);
        vdf.push(0x08);
        vdf
    }

    #[test]
    fn parses_binary_shortcuts_vdf_and_extracts_unsigned_appid() {
        // Signed -1441195210i32 == unsigned 2853772086u32
        let expected = (-1441195210i32) as u32;
        assert_eq!(expected, 2853772086);
        let vdf = sample_shortcuts_vdf(
            Some(expected),
            r#""C:\Games\FrameDesktop\FrameDesktop.exe""#,
            "Frame Desktop",
        );
        let ids = matching_shortcut_appids(&vdf, Path::new(r"C:\Games\FrameDesktop\FrameDesktop.exe"));
        assert_eq!(ids, vec![2853772086]);
    }

    #[test]
    fn falls_back_to_legacy_crc_appid_when_field_is_absent() {
        let vdf = sample_shortcuts_vdf(None, r#""C:\Tools\FrameDesktop.exe""#, "Frame Desktop");
        let ids = matching_shortcut_appids(&vdf, Path::new(r"C:\Tools\FrameDesktop.exe"));
        assert_eq!(ids.len(), 1);
        assert!(ids[0] >= 0x8000_0000);
        assert_eq!(ids[0], legacy_shortcut_appid(r#""C:\Tools\FrameDesktop.exe""#, "Frame Desktop"));
    }

    #[test]
    fn installs_grid_artwork_without_clobbering_existing_custom_images() {
        let base = std::env::temp_dir().join(format!("fd-grid-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let grid = base.join("userdata").join("12345").join("config").join("grid");
        std::fs::create_dir_all(&grid).unwrap();

        let appid = 2853772086u32;
        let vdf = sample_shortcuts_vdf(
            Some(appid),
            r#""C:\Games\FrameDesktop\FrameDesktop.exe""#,
            "Frame Desktop",
        );
        std::fs::write(base.join("userdata").join("12345").join("config").join("shortcuts.vdf"), &vdf).unwrap();

        // Simulate a user custom .jpg hero and broken partial .json
        let custom_hero = grid.join(format!("{appid}_hero.jpg"));
        std::fs::write(&custom_hero, b"user-hero").unwrap();
        std::fs::write(grid.join(format!("{appid}.json")), br#"{"nVersion":1}"#).unwrap();

        let first = install_steam_grid_art_in_root(&base, Path::new(r"C:\Games\FrameDesktop\FrameDesktop.exe"));
        // 4 missing PNGs (capsule, header, logo, icon) + repaired .json = 5 files
        assert_eq!(first, 5);
        assert!(grid.join(format!("{appid}p.png")).is_file());
        assert!(grid.join(format!("{appid}.png")).is_file());
        assert!(grid.join(format!("{appid}_logo.png")).is_file());
        assert!(grid.join(format!("{appid}_icon.png")).is_file());
        assert!(!grid.join(format!("{appid}_hero.png")).exists(), "custom .jpg hero was preserved");
        assert_eq!(std::fs::read(&custom_hero).unwrap(), b"user-hero");
        let json = std::fs::read_to_string(grid.join(format!("{appid}.json"))).unwrap();
        assert!(json.contains("logoPosition"));

        // Second run is a no-op
        let second = install_steam_grid_art_in_root(&base, Path::new(r"C:\Games\FrameDesktop\FrameDesktop.exe"));
        assert_eq!(second, 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extracts_steam_roots_from_openvrpaths() {
        let text = r#"{
            "config": [ "D:\\Steam\\config" ],
            "runtime": [ "D:\\Steam\\steamapps\\common\\SteamVR" ]
        }"#;
        let roots = steam_roots_from_vrpath(text);
        assert!(roots.iter().any(|p| p == Path::new(r"D:\Steam")), "{roots:?}");
    }
}
