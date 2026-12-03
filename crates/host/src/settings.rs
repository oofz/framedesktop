//! `%APPDATA%\FrameDesktop\settings.ini` (plain key=value) plus a
//! DPAPI-protected trusted-device secret in `trusted.bin` (W1/W3).

use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct Settings {
    pub values: BTreeMap<String, String>,
}

pub fn dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("FrameDesktop");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

impl Settings {
    pub fn load() -> Self {
        let mut values = BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(dir().join("settings.ini")) {
            for line in text.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    values.insert(key.trim().to_string(), value.trim().to_string());
                }
            }
        }
        Self { values }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Boolean settings flag: only the literal `1`/`true` enable it, so
    /// a missing or malformed value is always the safe (off) default.
    pub fn flag(&self, key: &str) -> bool {
        matches!(self.get(key), Some("1") | Some("true"))
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_string(), value.to_string());
        self.save();
    }

    pub fn save(&self) {
        let mut text = String::new();
        for (key, value) in &self.values {
            text.push_str(&format!("{key}={value}\n"));
        }
        let _ = std::fs::write(dir().join("settings.ini"), text);
    }

    /// Long-term pairing secret, DPAPI-unprotected from `trusted.bin`.
    pub fn trusted_secret(&self) -> Option<[u8; 32]> {
        let blob = std::fs::read(dir().join("trusted.bin")).ok()?;
        let plain = crate::hostsys::dpapi_unprotect(&blob)?;
        if plain.len() != 32 {
            return None;
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&plain);
        Some(out)
    }

    pub fn store_trusted_secret(&mut self, secret: &[u8; 32]) {
        if let Some(blob) = crate::hostsys::dpapi_protect(secret) {
            let _ = std::fs::write(dir().join("trusted.bin"), blob);
        }
        // The hex form is never written to the ini; this key only records that pairing exists.
        self.set("paired", "1");
        crate::devlog::action("trusted device stored".to_string());
    }

    pub fn host_id(&mut self) -> String {
        if let Some(id) = self.get("host_id") {
            return id.to_string();
        }
        let mut bytes = [0u8; 8];
        let _ = getrandom::getrandom(&mut bytes);
        let id = framedesktop_protocol::hex_bytes(&bytes);
        self.set("host_id", &id);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with(pairs: &[(&str, &str)]) -> Settings {
        let mut values = BTreeMap::new();
        for (k, v) in pairs {
            values.insert(k.to_string(), v.to_string());
        }
        Settings { values }
    }

    #[test]
    fn flags_are_opt_in_only() {
        assert!(!settings_with(&[]).flag("lock_on_disconnect"));
        assert!(!settings_with(&[("lock_on_disconnect", "0")]).flag("lock_on_disconnect"));
        assert!(!settings_with(&[("lock_on_disconnect", "yes")]).flag("lock_on_disconnect"));
        assert!(settings_with(&[("lock_on_disconnect", "1")]).flag("lock_on_disconnect"));
        assert!(settings_with(&[("lock_on_disconnect", "true")]).flag("lock_on_disconnect"));
    }
}
