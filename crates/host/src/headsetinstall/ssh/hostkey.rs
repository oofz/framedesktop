//! TOFU host-key pinning and atomic `known_hosts` persistence.

use std::path::{Path, PathBuf};

use russh::keys::{HashAlg, PublicKey};

use super::super::InstallError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyPolicy {
    /// Trust on first use for an unknown host, require an exact match on
    /// subsequent connections, and reject before sending the password if the
    /// host key changed.
    AcceptNew,
    /// Replace the stored key only if the server still presents this exact
    /// SHA-256 fingerprint (prevents TOCTOU swaps between prompt and retry).
    TrustNewKey { expected_fingerprint: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyDecision {
    TrustedNew { fingerprint: String },
    Matched { fingerprint: String },
    Replaced { fingerprint: String },
}

pub fn default_known_hosts_path() -> PathBuf {
    crate::settings::dir().join("known_hosts")
}

pub fn short_fingerprint(fp: &str) -> String {
    let max_chars = 23;
    if fp.chars().count() <= max_chars {
        fp.to_string()
    } else {
        fp.chars().take(max_chars).collect()
    }
}

pub fn verify_or_store_host_key(
    path: &Path,
    key_host: &str,
    server_key: &PublicKey,
    policy: &HostKeyPolicy,
) -> Result<HostKeyDecision, InstallError> {
    let actual_openssh = server_key.to_openssh().map_err(|_| InstallError::Transport)?;
    let actual_fp = server_key.fingerprint(HashAlg::Sha256).to_string();

    let existing_text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            crate::devlog::error(format!(
                "ssh hostkey: could not read {}: {err}",
                path.display()
            ));
            return Err(InstallError::Transport);
        }
    };

    let mut matched_existing = false;
    let mut stored_fingerprints: Vec<String> = Vec::new();
    for line in existing_text.lines() {
        if let Some((hosts, key_text)) = parse_known_hosts_line(line) {
            if host_list_matches(hosts, key_host) {
                if normalize_openssh_key(key_text).as_deref() == Some(actual_openssh.as_str()) {
                    matched_existing = true;
                }
                let fp = PublicKey::from_openssh(key_text)
                    .map(|k| k.fingerprint(HashAlg::Sha256).to_string())
                    .unwrap_or_else(|_| "unknown".to_string());
                stored_fingerprints.push(fp);
            }
        }
    }

    match policy {
        HostKeyPolicy::AcceptNew => {
            if matched_existing {
                return Ok(HostKeyDecision::Matched {
                    fingerprint: actual_fp,
                });
            }
            if !stored_fingerprints.is_empty() {
                return Err(InstallError::HostKeyChanged {
                    host: key_host.to_string(),
                    expected: stored_fingerprints[0].clone(),
                    actual: actual_fp,
                });
            }
            let mut updated = existing_text;
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&format!("{key_host} {actual_openssh}\n"));
            write_file_atomic(path, updated.as_bytes()).map_err(|err| {
                crate::devlog::error(format!(
                    "ssh hostkey: could not save {}: {err}",
                    path.display()
                ));
                InstallError::Transport
            })?;
            Ok(HostKeyDecision::TrustedNew {
                fingerprint: actual_fp,
            })
        }
        HostKeyPolicy::TrustNewKey {
            expected_fingerprint,
        } => {
            if actual_fp != *expected_fingerprint {
                return Err(InstallError::HostKeyChanged {
                    host: key_host.to_string(),
                    expected: expected_fingerprint.clone(),
                    actual: actual_fp,
                });
            }
            let mut kept_lines: Vec<String> = Vec::new();
            for line in existing_text.lines() {
                if let Some((hosts, key_text)) = parse_known_hosts_line(line) {
                    if host_list_matches(hosts, key_host) {
                        let remaining: Vec<&str> = hosts
                            .split(',')
                            .filter(|h| !h.trim().eq_ignore_ascii_case(key_host))
                            .collect();
                        if !remaining.is_empty() {
                            kept_lines.push(format!("{} {key_text}", remaining.join(",")));
                        }
                        continue;
                    }
                }
                kept_lines.push(line.to_string());
            }
            kept_lines.push(format!("{key_host} {actual_openssh}"));
            let mut updated = kept_lines.join("\n");
            updated.push('\n');
            write_file_atomic(path, updated.as_bytes()).map_err(|err| {
                crate::devlog::error(format!(
                    "ssh hostkey: could not update {}: {err}",
                    path.display()
                ));
                InstallError::Transport
            })?;
            Ok(HostKeyDecision::Replaced {
                fingerprint: actual_fp,
            })
        }
    }
}

fn parse_known_hosts_line(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('@') {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let hosts = parts.next()?;
    let alg = parts.next()?;
    let b64 = parts.next()?;
    // Return slice covering `<alg> <b64>` (excluding any trailing comment).
    let alg_start = trimmed.find(alg)?;
    let rest = &trimmed[alg_start..];
    let b64_offset = rest.find(b64)?;
    let key_end = b64_offset + b64.len();
    Some((hosts, &rest[..key_end]))
}

fn host_list_matches(hosts: &str, target: &str) -> bool {
    hosts
        .split(',')
        .any(|entry| entry.trim().eq_ignore_ascii_case(target))
}

fn normalize_openssh_key(key_text: &str) -> Option<String> {
    if let Ok(parsed) = PublicKey::from_openssh(key_text) {
        if let Ok(canonical) = parsed.to_openssh() {
            return Some(canonical);
        }
    }
    let mut parts = key_text.split_whitespace();
    let alg = parts.next()?;
    let b64 = parts.next()?;
    Some(format!("{alg} {b64}"))
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("known_hosts");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{stamp}.tmp", std::process::id()));
    std::fs::write(&tmp_path, bytes)?;

    #[cfg(windows)]
    {
        let src = crate::hostsys::wide(&tmp_path.to_string_lossy());
        let dst = crate::hostsys::wide(&path.to_string_lossy());
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_fingerprint_truncates_and_known_hosts_skips_comments() {
        assert_eq!(short_fingerprint("SHA256:short"), "SHA256:short");
        assert_eq!(short_fingerprint("SHA256:0123456789abcdef0123456789").len(), 23);
        assert_eq!(parse_known_hosts_line("# comment"), None);
        assert_eq!(parse_known_hosts_line("@cert-authority host ssh-ed25519 AAAA"), None);
        let parsed = parse_known_hosts_line("frame,10.0.0.1 ssh-ed25519 AAAABBBB trailing").unwrap();
        assert_eq!(parsed, ("frame,10.0.0.1", "ssh-ed25519 AAAABBBB"));
        assert!(host_list_matches(parsed.0, "FRAME"));
        assert!(host_list_matches(parsed.0, "10.0.0.1"));
        assert!(!host_list_matches(parsed.0, "10.0.0.2"));
    }
}
