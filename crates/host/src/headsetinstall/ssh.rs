//! Pure-Rust SSH transport for the standalone headset installer.
//!
//! Uses `russh` directly in-process so installing, updating, or removing
//! `/home/steamos/framedesktop-client` never depends on `ssh.exe`, `scp.exe`,
//! `SSH_ASKPASS`, Windows handle inheritance, or the user's global
//! `~/.ssh/known_hosts`.
//!
//! Host keys are pinned in `%APPDATA%\FrameDesktop\known_hosts`. Passwords
//! stay in memory for one operation and are never logged, passed on a command
//! line, placed in environment variables, or written to disk.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind};
use tokio::net::TcpStream;

use super::{redact, Command, InstallError, InstallOutcome};

pub const DEFAULT_USER: &str = "steamos";
pub const DEFAULT_PORT: u16 = 22;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const EXEC_TIMEOUT: Duration = Duration::from_secs(90);
const UPLOAD_CHUNK_BYTES: usize = 32 * 1024;
const OUTPUT_CAP_BYTES: usize = 4096;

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
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    /// Canonical `known_hosts` host column (`host` on port 22, `[host]:port` otherwise).
    pub key_host: String,
    pub display: String,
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

/// Parses `host`, `ipv4`, `ipv6`, `[ipv6]`, `host:port`, or `[ipv6]:port`.
pub fn parse_target(raw: &str) -> Option<SshTarget> {
    let address = raw.trim();
    if address.is_empty() || address.len() > 253 {
        return None;
    }
    if !address.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']')) {
        return None;
    }

    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (inside, tail) = rest.split_once(']')?;
        if inside.is_empty() || inside.contains('[') || inside.contains(']') {
            return None;
        }
        let host_ok = inside.parse::<Ipv6Addr>().is_ok() || valid_host_or_ipv4(inside);
        if !host_ok {
            return None;
        }
        let port = if tail.is_empty() {
            DEFAULT_PORT
        } else {
            let p = tail.strip_prefix(':')?.parse::<u16>().ok()?;
            if p == 0 {
                return None;
            }
            p
        };
        (inside.to_string(), port)
    } else if address.contains('[') || address.contains(']') {
        return None;
    } else {
        let colon_count = address.bytes().filter(|b| *b == b':').count();
        if colon_count == 0 {
            if !valid_host_or_ipv4(address) {
                return None;
            }
            (address.to_string(), DEFAULT_PORT)
        } else if colon_count == 1 {
            let (h, p_str) = address.split_once(':')?;
            if !valid_host_or_ipv4(h) {
                return None;
            }
            let port = p_str.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
            (h.to_string(), port)
        } else {
            // Bare IPv6 literal without port
            address.parse::<Ipv6Addr>().ok()?;
            (address.to_string(), DEFAULT_PORT)
        }
    };

    let lower = host.to_ascii_lowercase();
    let key_host = if port == DEFAULT_PORT {
        lower
    } else {
        format!("[{lower}]:{port}")
    };
    Some(SshTarget {
        host,
        port,
        key_host,
        display: address.to_string(),
    })
}

fn valid_host_or_ipv4(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && !host.ends_with('-')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

pub fn shell_single_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// Percent-encodes a filesystem path for `steam://addnonsteamgame/<path>`
/// matching `urllib.parse.quote(path, safe='')`.
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() * 3);
    for &byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Builds a single atomic POSIX shell command that ensures the parent directory
/// exists, streams stdin into a hidden sibling temp file, verifies the exact
/// byte count, applies `chmod`, and atomically renames over `remote_path`
/// (safe even if an older binary is currently executing on the headset).
pub fn build_install_command(remote_path: &str, mode: u32, expected_len: usize) -> String {
    let (dir, file) = match remote_path.rsplit_once('/') {
        Some((d, f)) if !d.is_empty() => (d, f),
        Some((_, f)) => ("/", f),
        None => (".", remote_path),
    };
    let dir_quoted = shell_single_quote(dir);
    let tmp_prefix = if dir == "/" {
        format!("/.{file}.tmp.")
    } else {
        format!("{dir}/.{file}.tmp.")
    };
    let tmp_quoted = shell_single_quote(&tmp_prefix);
    let dest_quoted = shell_single_quote(remote_path);
    format!(
        "mkdir -p {dir_quoted} && tmp={tmp_quoted}$$ && trap 'rm -f \"$tmp\"' EXIT HUP INT TERM && umask 077 && cat > \"$tmp\" && test \"$(wc -c < \"$tmp\" | tr -d '[:space:]')\" -eq {expected_len} && chmod {mode:o} \"$tmp\" && mv -f \"$tmp\" {dest_quoted}"
    )
}

/// Registers `desktop_path` in the running Steam client's Non-Steam library
/// without editing `shortcuts.vdf` or restarting Steam. Checks `shortcuts.vdf`
/// read-only first to avoid duplicate entries, then signals Steam through
/// `/tmp/addnonsteamgamefile` + `steam://addnonsteamgame/...` and verifies
/// whether Steam consumed the marker file.
pub fn build_register_shortcut_command(desktop_path: &str, launcher_path: &str) -> String {
    let url = format!("steam://addnonsteamgame/{}", percent_encode_path(desktop_path));
    let url_quoted = shell_single_quote(&url);
    let launcher_name = launcher_path.rsplit('/').next().unwrap_or(launcher_path);
    let desktop_name = desktop_path.rsplit('/').next().unwrap_or(desktop_path);
    let launcher_quoted = shell_single_quote(launcher_name);
    let desktop_quoted = shell_single_quote(desktop_name);
    format!(
        "already=0; \
for f in \"$HOME/.local/share/Steam/userdata\"/*/config/shortcuts.vdf \"$HOME/.steam/steam/userdata\"/*/config/shortcuts.vdf; do \
[ -f \"$f\" ] || continue; \
if grep -aFq {launcher_quoted} \"$f\" 2>/dev/null || grep -aFq {desktop_quoted} \"$f\" 2>/dev/null || grep -aFq 'framedesktop-client' \"$f\" 2>/dev/null; then \
already=1; break; \
fi; \
done; \
if [ \"$already\" -eq 1 ]; then echo 'shortcut=exists'; exit 0; fi; \
pipe=''; \
for p in \"$HOME/.steam/steam.pipe\" \"$HOME/.local/share/Steam/steam.pipe\"; do \
if [ -p \"$p\" ]; then pipe=\"$p\"; break; fi; \
done; \
if [ -z \"$pipe\" ]; then echo 'shortcut=steam-not-running'; exit 0; fi; \
export XDG_RUNTIME_DIR=\"${{XDG_RUNTIME_DIR:-/run/user/$(id -u)}}\"; \
url={url_quoted}; \
touch /tmp/addnonsteamgamefile || exit 1; \
if command -v steam >/dev/null 2>&1; then \
timeout 10 steam -ifrunning \"$url\" </dev/null >/dev/null 2>&1 || true; \
i=0; while [ -e /tmp/addnonsteamgamefile ] && [ \"$i\" -lt 8 ]; do sleep 0.2; i=$((i+1)); done; \
if [ ! -e /tmp/addnonsteamgamefile ]; then echo 'shortcut=added-cli'; exit 0; fi; \
fi; \
printf '\"steam\" \"%s\"\\n' \"$url\" 1<>\"$pipe\" 2>/dev/null || true; \
i=0; while [ -e /tmp/addnonsteamgamefile ] && [ \"$i\" -lt 8 ]; do sleep 0.2; i=$((i+1)); done; \
if [ ! -e /tmp/addnonsteamgamefile ]; then echo 'shortcut=added-pipe'; exit 0; fi; \
rm -f /tmp/addnonsteamgamefile; \
echo 'shortcut=unconfirmed'"
    )
}

pub fn build_remove_command(remote_path: &str) -> String {
    format!("rm -f {}", shell_single_quote(remote_path))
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
            crate::devlog::error(format!("ssh hostkey: could not read {}: {err}", path.display()));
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
                return Ok(HostKeyDecision::Matched { fingerprint: actual_fp });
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
                crate::devlog::error(format!("ssh hostkey: could not save {}: {err}", path.display()));
                InstallError::Transport
            })?;
            Ok(HostKeyDecision::TrustedNew { fingerprint: actual_fp })
        }
        HostKeyPolicy::TrustNewKey { expected_fingerprint } => {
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
                crate::devlog::error(format!("ssh hostkey: could not update {}: {err}", path.display()));
                InstallError::Transport
            })?;
            Ok(HostKeyDecision::Replaced { fingerprint: actual_fp })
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
    hosts.split(',').any(|entry| entry.trim().eq_ignore_ascii_case(target))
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
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("known_hosts");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{stamp}.tmp", std::process::id()));
    std::fs::write(&tmp_path, bytes)?;

    #[cfg(windows)]
    {
        let src = crate::hostsys::wide(&tmp_path.to_string_lossy());
        let dst = crate::hostsys::wide(&path.to_string_lossy());
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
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

fn command_spec<'a>(command: &Command, client_bytes: &'a [u8]) -> Result<(&'static str, String, &'a [u8]), InstallError> {
    match command {
        Command::Copy { remote_path, mode } => {
            if client_bytes.is_empty() {
                return Err(InstallError::Pair);
            }
            Ok(("install", build_install_command(remote_path, *mode, client_bytes.len()), client_bytes))
        }
        Command::CopyStatic { remote_path, mode, content } => {
            Ok(("install-file", build_install_command(remote_path, *mode, content.len()), *content))
        }
        Command::RegisterSteamShortcut { desktop_path, launcher_path } => {
            Ok(("register-shortcut", build_register_shortcut_command(desktop_path, launcher_path), &[]))
        }
        Command::Remove { remote_path } => {
            Ok(("remove", build_remove_command(remote_path), &[]))
        }
    }
}

pub(crate) fn parse_shortcut_in_steam(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        matches!(
            line.trim(),
            "shortcut=exists" | "shortcut=added-cli" | "shortcut=added-pipe"
        )
    })
}

pub fn execute_batch(
    commands: &[Command],
    address: &str,
    password: &str,
    client_bytes: &[u8],
    known_hosts: &Path,
    policy: &HostKeyPolicy,
) -> Result<InstallOutcome, InstallError> {
    let target = parse_target(address).ok_or(InstallError::Address)?;
    if password.is_empty() {
        return Err(InstallError::Password);
    }

    let mut specs: Vec<(&'static str, String, &[u8])> = Vec::with_capacity(commands.len());
    for command in commands {
        specs.push(command_spec(command, client_bytes)?);
    }
    let total_payload: usize = specs.iter().map(|(_, _, p)| p.len()).sum();
    let batch_label = specs.first().map(|(label, _, _)| *label).unwrap_or("batch");

    let policy_label = match policy {
        HostKeyPolicy::AcceptNew => "accept-new",
        HostKeyPolicy::TrustNewKey { .. } => "trust-new-key",
    };
    crate::devlog::action(format!(
        "ssh {batch_label}: target={} key_host={} steps={} payload={} bytes policy={policy_label} known_hosts={}",
        target.display,
        target.key_host,
        specs.len(),
        total_payload,
        known_hosts.display()
    ));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            crate::devlog::error(format!("ssh runtime init failed: {err}"));
            InstallError::Transport
        })?;

    rt.block_on(execute_async(
        &target,
        DEFAULT_USER,
        password,
        &specs,
        known_hosts,
        policy,
    ))
}

#[allow(dead_code)]
pub fn execute_command(
    command: &Command,
    address: &str,
    password: &str,
    bytes: &[u8],
    known_hosts: &Path,
    policy: &HostKeyPolicy,
) -> Result<InstallOutcome, InstallError> {
    execute_batch(std::slice::from_ref(command), address, password, bytes, known_hosts, policy)
}

struct ClientHandler {
    known_hosts: PathBuf,
    key_host: String,
    policy: HostKeyPolicy,
    host_key_err: Arc<Mutex<Option<InstallError>>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        let alg = key.algorithm();
        let fp = key.fingerprint(HashAlg::Sha256).to_string();
        crate::devlog::action(format!(
            "ssh hostkey: server {} presented {} {}",
            self.key_host,
            alg.as_str(),
            fp
        ));

        match verify_or_store_host_key(&self.known_hosts, &self.key_host, &key, &self.policy) {
            Ok(HostKeyDecision::TrustedNew { fingerprint }) => {
                crate::devlog::action(format!(
                    "ssh hostkey: TOFU accepted and saved {} ({fingerprint})",
                    self.key_host
                ));
                Ok(true)
            }
            Ok(HostKeyDecision::Matched { fingerprint }) => {
                crate::devlog::action(format!(
                    "ssh hostkey: matched saved key for {} ({fingerprint})",
                    self.key_host
                ));
                Ok(true)
            }
            Ok(HostKeyDecision::Replaced { fingerprint }) => {
                crate::devlog::action(format!(
                    "ssh hostkey: updated saved key for {} ({fingerprint}) after user confirmation",
                    self.key_host
                ));
                Ok(true)
            }
            Err(err) => {
                if let InstallError::HostKeyChanged { host, expected, actual } = &err {
                    crate::devlog::error(format!(
                        "ssh hostkey: MISMATCH for {host} (expected {expected}, got {actual}); aborting before auth"
                    ));
                } else {
                    crate::devlog::error(format!("ssh hostkey: verification error: {err:?}"));
                }
                if let Ok(mut slot) = self.host_key_err.lock() {
                    *slot = Some(err);
                }
                Ok(false)
            }
        }
    }
}

async fn execute_async(
    target: &SshTarget,
    user: &str,
    password: &str,
    specs: &[(&str, String, &[u8])],
    known_hosts: &Path,
    policy: &HostKeyPolicy,
) -> Result<InstallOutcome, InstallError> {
    let stream = connect_tcp(target).await?;

    let mut config = client::Config::default();
    config.inactivity_timeout = Some(Duration::from_secs(30));
    config.keepalive_interval = Some(Duration::from_secs(5));
    config.keepalive_max = 3;
    config.nodelay = true;

    let host_key_err = Arc::new(Mutex::new(None));
    let handler = ClientHandler {
        known_hosts: known_hosts.to_path_buf(),
        key_host: target.key_host.clone(),
        policy: policy.clone(),
        host_key_err: Arc::clone(&host_key_err),
    };

    let hs_start = Instant::now();
    let mut session = match tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        client::connect_stream(Arc::new(config), stream, handler),
    )
    .await
    {
        Ok(Ok(handle)) => {
            crate::devlog::action(format!(
                "ssh handshake: completed for {} in {}ms",
                target.display,
                hs_start.elapsed().as_millis()
            ));
            handle
        }
        Ok(Err(err)) => {
            if let Some(hk_err) = host_key_err.lock().ok().and_then(|mut slot| slot.take()) {
                return Err(hk_err);
            }
            crate::devlog::error(format!("ssh handshake failed for {}: {err}", target.display));
            return Err(InstallError::Transport);
        }
        Err(_) => {
            crate::devlog::error(format!(
                "ssh handshake timed out for {} after {}s",
                target.display,
                HANDSHAKE_TIMEOUT.as_secs()
            ));
            return Err(InstallError::Unreachable);
        }
    };

    authenticate_in_memory(&mut session, target, user, password).await?;
    let mut outcome = InstallOutcome::default();
    let mut exec_result = Ok(());
    for (op_label, remote_cmd, payload) in specs {
        match run_remote_exec(&mut session, op_label, remote_cmd, payload, password).await {
            Ok(stdout) => {
                if *op_label == "register-shortcut" {
                    outcome.shortcut_in_steam = parse_shortcut_in_steam(&stdout);
                    if !stdout.is_empty() {
                        crate::devlog::action(format!("ssh register-shortcut: {stdout}"));
                    }
                }
            }
            Err(err) => {
                exec_result = Err(err);
                break;
            }
        }
    }
    let _ = session.disconnect(Disconnect::ByApplication, "", "en").await;
    exec_result.map(|()| outcome)
}

async fn connect_tcp(target: &SshTarget) -> Result<TcpStream, InstallError> {
    let lookup_start = Instant::now();
    let addrs: Vec<SocketAddr> = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::lookup_host((target.host.as_str(), target.port)),
    )
    .await
    {
        Ok(Ok(iter)) => sort_socket_addrs(iter),
        Ok(Err(err)) => {
            crate::devlog::error(format!("ssh dns lookup failed for {}: {err}", target.display));
            return Err(InstallError::Unreachable);
        }
        Err(_) => {
            crate::devlog::error(format!("ssh dns lookup timed out for {}", target.display));
            return Err(InstallError::Unreachable);
        }
    };

    if addrs.is_empty() {
        crate::devlog::error(format!("ssh dns lookup returned no addresses for {}", target.display));
        return Err(InstallError::Unreachable);
    }

    let addr_list: Vec<String> = addrs.iter().map(ToString::to_string).collect();
    crate::devlog::action(format!(
        "ssh connect: resolved {} -> [{}] in {}ms",
        target.display,
        addr_list.join(", "),
        lookup_start.elapsed().as_millis()
    ));

    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut saw_refused = false;
    for (idx, addr) in addrs.iter().enumerate() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let per_attempt = if addrs.len() > 1 && idx + 1 < addrs.len() {
            remaining.min(Duration::from_secs(4))
        } else {
            remaining
        };
        let attempt_start = Instant::now();
        crate::devlog::action(format!("ssh connect: trying tcp {addr}"));
        match tokio::time::timeout(per_attempt, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                crate::devlog::action(format!(
                    "ssh connect: tcp connected to {addr} in {}ms",
                    attempt_start.elapsed().as_millis()
                ));
                return Ok(stream);
            }
            Ok(Err(err)) => {
                if err.kind() == std::io::ErrorKind::ConnectionRefused {
                    saw_refused = true;
                }
                crate::devlog::error(format!("ssh connect: tcp {addr} failed: {err}"));
            }
            Err(_) => {
                crate::devlog::error(format!(
                    "ssh connect: tcp {addr} timed out after {}ms",
                    per_attempt.as_millis()
                ));
            }
        }
    }

    if saw_refused {
        Err(InstallError::Refused)
    } else {
        Err(InstallError::Unreachable)
    }
}

/// Prefer IPv4 first, then global/ULA IPv6, then link-local IPv6 (which
/// frequently fails on Windows without a scope ID).
pub(crate) fn sort_socket_addrs(iter: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut seen = HashSet::new();
    let mut addrs: Vec<SocketAddr> = iter.into_iter().filter(|a| seen.insert(*a)).collect();
    addrs.sort_by_key(|addr| match addr.ip() {
        IpAddr::V4(_) => 0u8,
        IpAddr::V6(v6) if !is_ipv6_link_local(v6) => 1u8,
        IpAddr::V6(_) => 2u8,
    });
    addrs
}

fn is_ipv6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

async fn authenticate_in_memory(
    session: &mut client::Handle<ClientHandler>,
    target: &SshTarget,
    user: &str,
    password: &str,
) -> Result<(), InstallError> {
    crate::devlog::action(format!("ssh auth: trying password for {user}@{}", target.display));
    let auth_start = Instant::now();
    let result = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        session.authenticate_password(user, password),
    )
    .await
    .map_err(|_| {
        crate::devlog::error("ssh auth: password request timed out");
        InstallError::Transport
    })?
    .map_err(|err| {
        crate::devlog::error(format!("ssh auth: password transport error: {err}"));
        InstallError::Transport
    })?;

    match result {
        AuthResult::Success => {
            crate::devlog::action(format!(
                "ssh auth: password accepted for {user}@{} in {}ms",
                target.display,
                auth_start.elapsed().as_millis()
            ));
            return Ok(());
        }
        AuthResult::Failure { remaining_methods, partial_success } => {
            let methods: Vec<&'static str> = remaining_methods.iter().map(<&str>::from).collect();
            crate::devlog::action(format!(
                "ssh auth: password rejected (partial={partial_success}, remaining=[{}])",
                methods.join(", ")
            ));
            if !remaining_methods.contains(&MethodKind::KeyboardInteractive) {
                crate::devlog::error(format!("ssh auth: authentication failed for {user}@{}", target.display));
                return Err(InstallError::AuthFailed);
            }
        }
    }

    // Fallback: some PAM/OpenSSH configs require keyboard-interactive instead of raw password.
    crate::devlog::action(format!(
        "ssh auth: falling back to keyboard-interactive for {user}@{}",
        target.display
    ));
    let mut response = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        session.authenticate_keyboard_interactive_start(user, None),
    )
    .await
    .map_err(|_| InstallError::Transport)?
    .map_err(|err| {
        crate::devlog::error(format!("ssh auth: keyboard-interactive start failed: {err}"));
        InstallError::Transport
    })?;

    let mut sent_password = false;
    for round in 0..4u8 {
        match response {
            KeyboardInteractiveAuthResponse::Success => {
                crate::devlog::action(format!(
                    "ssh auth: keyboard-interactive accepted for {user}@{} in {}ms",
                    target.display,
                    auth_start.elapsed().as_millis()
                ));
                return Ok(());
            }
            KeyboardInteractiveAuthResponse::Failure { remaining_methods, .. } => {
                let methods: Vec<&'static str> = remaining_methods.iter().map(<&str>::from).collect();
                crate::devlog::error(format!(
                    "ssh auth: keyboard-interactive rejected (remaining=[{}])",
                    methods.join(", ")
                ));
                return Err(InstallError::AuthFailed);
            }
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                crate::devlog::action(format!(
                    "ssh auth: keyboard-interactive round {round} prompts={}",
                    prompts.len()
                ));
                let answers = if prompts.is_empty() {
                    Vec::new()
                } else if !sent_password {
                    sent_password = true;
                    vec![password.to_string(); prompts.len()]
                } else {
                    crate::devlog::error("ssh auth: keyboard-interactive re-prompted after password");
                    return Err(InstallError::AuthFailed);
                };
                response = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    session.authenticate_keyboard_interactive_respond(answers),
                )
                .await
                .map_err(|_| InstallError::Transport)?
                .map_err(|err| {
                    crate::devlog::error(format!("ssh auth: keyboard-interactive respond error: {err}"));
                    InstallError::Transport
                })?;
            }
        }
    }

    crate::devlog::error("ssh auth: keyboard-interactive exceeded max rounds");
    Err(InstallError::AuthFailed)
}

async fn run_remote_exec(
    session: &mut client::Handle<ClientHandler>,
    op_label: &str,
    remote_cmd: &str,
    payload: &[u8],
    secret: &str,
) -> Result<String, InstallError> {
    let channel = tokio::time::timeout(HANDSHAKE_TIMEOUT, session.channel_open_session())
        .await
        .map_err(|_| InstallError::Transport)?
        .map_err(|err| {
            crate::devlog::error(format!("ssh exec: channel open failed: {err}"));
            InstallError::Transport
        })?;

    crate::devlog::action(format!(
        "ssh exec: starting {op_label} (payload={} bytes)",
        payload.len()
    ));
    channel
        .exec(true, remote_cmd.as_bytes())
        .await
        .map_err(|err| {
            crate::devlog::error(format!("ssh exec: exec request failed: {err}"));
            InstallError::Transport
        })?;

    let (mut reader, writer) = channel.split();
    let exec_start = Instant::now();

    let write_fut = async {
        let mut sent = 0usize;
        for chunk in payload.chunks(UPLOAD_CHUNK_BYTES) {
            if let Err(err) = writer.data_bytes(chunk.to_vec()).await {
                return Err(format!("write failed at {sent}/{} bytes: {err}", payload.len()));
            }
            sent += chunk.len();
        }
        if let Err(err) = writer.eof().await {
            if !payload.is_empty() {
                return Err(format!("eof failed after {sent} bytes: {err}"));
            }
        }
        if !payload.is_empty() {
            crate::devlog::action(format!(
                "ssh exec: uploaded {sent} bytes + EOF in {}ms",
                exec_start.elapsed().as_millis()
            ));
        }
        Ok::<(), String>(())
    };

    let read_fut = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut exit_status: Option<u32> = None;
        let mut exit_signal: Option<String> = None;
        let mut exec_rejected = false;

        while let Some(msg) = reader.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    append_capped(&mut stdout, &data, OUTPUT_CAP_BYTES);
                }
                ChannelMsg::ExtendedData { data, ext } if ext == 1 => {
                    append_capped(&mut stderr, &data, OUTPUT_CAP_BYTES);
                }
                ChannelMsg::ExitStatus { exit_status: code } => {
                    exit_status = Some(code);
                }
                ChannelMsg::ExitSignal { signal_name, error_message, .. } => {
                    exit_signal = Some(format!("{signal_name:?}: {error_message}"));
                }
                ChannelMsg::Failure => {
                    exec_rejected = true;
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        (stdout, stderr, exit_status, exit_signal, exec_rejected)
    };

    let (write_res, (stdout, stderr, exit_status, exit_signal, exec_rejected)) =
        match tokio::time::timeout(EXEC_TIMEOUT, async { tokio::join!(write_fut, read_fut) }).await {
            Ok(done) => done,
            Err(_) => {
                crate::devlog::error(format!(
                    "ssh exec: {op_label} timed out after {}s",
                    EXEC_TIMEOUT.as_secs()
                ));
                return Err(InstallError::Transport);
            }
        };

    let stderr_clean = sanitize_output(&stderr, secret);
    let stdout_clean = sanitize_output(&stdout, secret);
    crate::devlog::action(format!(
        "ssh exec: {op_label} finished in {}ms (exit={exit_status:?}, signal={exit_signal:?}, exec_rejected={exec_rejected}, write_ok={})",
        exec_start.elapsed().as_millis(),
        write_res.is_ok()
    ));

    if exec_rejected {
        crate::devlog::error(format!("ssh exec: server rejected exec for {op_label}"));
        return Err(InstallError::RemoteFailed);
    }
    if let Err(err) = &write_res {
        crate::devlog::error(format!("ssh exec: {err}"));
    }
    if !stderr_clean.is_empty() {
        crate::devlog::error(format!("ssh exec stderr: {stderr_clean}"));
    }
    if !stdout_clean.is_empty() && exit_status != Some(0) {
        crate::devlog::error(format!("ssh exec stdout: {stdout_clean}"));
    }

    match (exit_status, write_res) {
        (Some(0), Ok(())) if exit_signal.is_none() => Ok(stdout_clean),
        (Some(_), _) => Err(InstallError::RemoteFailed),
        (None, _) if exit_signal.is_some() => Err(InstallError::RemoteFailed),
        (None, _) => Err(InstallError::Transport),
    }
}

fn append_capped(dst: &mut Vec<u8>, src: &[u8], cap: usize) {
    let room = cap.saturating_sub(dst.len());
    if room > 0 {
        dst.extend_from_slice(&src[..src.len().min(room)]);
    }
}

fn sanitize_output(bytes: &[u8], secret: &str) -> String {
    let text = String::from_utf8_lossy(bytes);
    let redacted = redact(&text, secret);
    if !secret.is_empty() && redacted.contains(secret) {
        return "[redacted]".to_string();
    }
    redacted
        .replace('\r', "")
        .trim()
        .chars()
        .take(320)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use russh::keys::ssh_key::private::Ed25519Keypair;
    use russh::keys::PrivateKey;
    use russh::server::{self, Auth, ChannelOpenHandle, Msg, Response, Server as _, Session};
    use russh::{Channel, ChannelId, MethodSet};
    use tokio::net::TcpListener;

    use crate::headsetinstall::{
        run_and_wipe, BinaryVersion, LiveTransport, MemoryPassword, Operation, PairInput, HOST_BUILD, REMOTE_PATH,
    };

    #[derive(Clone, Copy)]
    enum ServerAuthMode {
        Password,
        KeyboardInteractiveOnly,
    }

    #[derive(Default)]
    struct RecordedExec {
        commands: Vec<String>,
        payloads: Vec<Vec<u8>>,
        auth_attempts: AtomicUsize,
    }

    struct MockServer {
        expected_user: String,
        expected_password: String,
        auth_mode: ServerAuthMode,
        exit_status: u32,
        stderr_reply: String,
        recorded: Arc<Mutex<RecordedExec>>,
    }

    struct MockConn {
        expected_user: String,
        expected_password: String,
        auth_mode: ServerAuthMode,
        exit_status: u32,
        stderr_reply: String,
        recorded: Arc<Mutex<RecordedExec>>,
        active_cmd: Option<String>,
        stdin_buf: Vec<u8>,
    }

    impl server::Server for MockServer {
        type Handler = MockConn;

        fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> MockConn {
            MockConn {
                expected_user: self.expected_user.clone(),
                expected_password: self.expected_password.clone(),
                auth_mode: self.auth_mode,
                exit_status: self.exit_status,
                stderr_reply: self.stderr_reply.clone(),
                recorded: Arc::clone(&self.recorded),
                active_cmd: None,
                stdin_buf: Vec::new(),
            }
        }
    }

    impl server::Handler for MockConn {
        type Error = russh::Error;

        async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
            self.recorded.lock().unwrap().auth_attempts.fetch_add(1, Ordering::SeqCst);
            match self.auth_mode {
                ServerAuthMode::Password => {
                    if user == self.expected_user && password == self.expected_password {
                        Ok(Auth::Accept)
                    } else {
                        Ok(Auth::Reject {
                            proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                            partial_success: false,
                        })
                    }
                }
                ServerAuthMode::KeyboardInteractiveOnly => Ok(Auth::Reject {
                    proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                    partial_success: false,
                }),
            }
        }

        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            user: &str,
            _submethods: &str,
            response: Option<Response<'a>>,
        ) -> Result<Auth, Self::Error> {
            self.recorded.lock().unwrap().auth_attempts.fetch_add(1, Ordering::SeqCst);
            if user != self.expected_user {
                return Ok(Auth::reject());
            }
            match response {
                None => Ok(Auth::Partial {
                    name: Cow::Borrowed("SteamOS"),
                    instructions: Cow::Borrowed(""),
                    prompts: Cow::Owned(vec![(Cow::Borrowed("Password: "), false)]),
                }),
                Some(mut resp) => {
                    let answer = resp
                        .next()
                        .and_then(|bytes| String::from_utf8(bytes.to_vec()).ok())
                        .unwrap_or_default();
                    if answer == self.expected_password {
                        Ok(Auth::Accept)
                    } else {
                        Ok(Auth::reject())
                    }
                }
            }
        }

        async fn channel_open_session(
            &mut self,
            _channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel: ChannelId,
            data: &[u8],
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            let cmd = String::from_utf8_lossy(data).into_owned();
            self.active_cmd = Some(cmd.clone());
            self.stdin_buf.clear();
            session.channel_success(channel)?;
            // Commands that don't read stdin (like `rm -f`) can complete on EOF.
            Ok(())
        }

        async fn data(
            &mut self,
            _channel: ChannelId,
            data: &[u8],
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            self.stdin_buf.extend_from_slice(data);
            Ok(())
        }

        async fn channel_eof(
            &mut self,
            channel: ChannelId,
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            let cmd = self.active_cmd.take();
            if let Some(cmd) = &cmd {
                let mut rec = self.recorded.lock().unwrap();
                rec.commands.push(cmd.clone());
                rec.payloads.push(std::mem::take(&mut self.stdin_buf));
            }
            if cmd.as_deref().is_some_and(|c| c.contains("addnonsteamgame")) && self.exit_status == 0 {
                session.data(channel, b"shortcut=added-cli\n".to_vec())?;
            }
            if !self.stderr_reply.is_empty() {
                session.extended_data(channel, 1, self.stderr_reply.as_bytes().to_vec())?;
            }
            session.exit_status_request(channel, self.exit_status)?;
            session.eof(channel)?;
            session.close(channel)?;
            Ok(())
        }
    }

    struct TestServerHandle {
        addr: String,
        fingerprint: String,
        recorded: Arc<Mutex<RecordedExec>>,
        stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for TestServerHandle {
        fn drop(&mut self) {
            if let Some(tx) = self.stop_tx.take() {
                let _ = tx.send(());
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn test_host_key(seed_byte: u8) -> PrivateKey {
        let kp = Ed25519Keypair::from_seed(&[seed_byte; 32]);
        PrivateKey::from(kp)
    }

    fn spawn_mock_ssh_server(
        seed_byte: u8,
        password: &str,
        auth_mode: ServerAuthMode,
        exit_status: u32,
        stderr_reply: &str,
    ) -> TestServerHandle {
        let key = test_host_key(seed_byte);
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let recorded = Arc::new(Mutex::new(RecordedExec::default()));
        let rec_clone = Arc::clone(&recorded);
        let password = password.to_string();
        let stderr_reply = stderr_reply.to_string();

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<SocketAddr>();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let local_addr = listener.local_addr().unwrap();
                let _ = ready_tx.send(local_addr);

                let mut config = server::Config::default();
                config.keys.push(key);
                config.auth_rejection_time = Duration::from_millis(5);
                config.auth_rejection_time_initial = Some(Duration::from_millis(5));
                config.methods = match auth_mode {
                    ServerAuthMode::Password => MethodSet::from(&[MethodKind::Password][..]),
                    ServerAuthMode::KeyboardInteractiveOnly => {
                        MethodSet::from(&[MethodKind::KeyboardInteractive][..])
                    }
                };

                let mut server = MockServer {
                    expected_user: DEFAULT_USER.to_string(),
                    expected_password: password,
                    auth_mode,
                    exit_status,
                    stderr_reply,
                    recorded: rec_clone,
                };
                let running = server.run_on_socket(Arc::new(config), &listener);
                let handle = running.handle();
                tokio::spawn(async move {
                    let _ = stop_rx.await;
                    handle.shutdown("test done".into());
                });
                let _ = running.await;
            });
        });

        let local_addr = ready_rx.recv().unwrap();
        TestServerHandle {
            addr: local_addr.to_string(),
            fingerprint,
            recorded,
            stop_tx: Some(stop_tx),
            thread: Some(thread),
        }
    }

    fn temp_known_hosts(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fd-ssh-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("known_hosts")
    }

    fn test_pair() -> PairInput {
        let protocol = framedesktop_protocol::VERSION;
        PairInput {
            host: BinaryVersion { protocol, build: HOST_BUILD.to_string() },
            client: Some(BinaryVersion { protocol, build: "arm-test".to_string() }),
            packed_client_build: "arm-test".to_string(),
        }
    }

    #[test]
    fn parse_target_accepts_hosts_ips_and_ports_and_rejects_bad_input() {
        let t = parse_target("frame").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.key_host.as_str()), ("frame", 22, "frame"));

        let t = parse_target("10.35.78.1").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.key_host.as_str()), ("10.35.78.1", 22, "10.35.78.1"));

        let t = parse_target("127.0.0.1:2222").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.key_host.as_str()), ("127.0.0.1", 2222, "[127.0.0.1]:2222"));

        let t = parse_target("[::1]:2222").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.key_host.as_str()), ("::1", 2222, "[::1]:2222"));

        let t = parse_target("::1").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.key_host.as_str()), ("::1", 22, "::1"));

        for bad in ["", "   ", "-oProxyCommand=x", "frame-", "frame.", "a..b", "frame:0", "frame:99999", "frame;rm -rf /", "[::1"] {
            assert!(parse_target(bad).is_none(), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn sort_socket_addrs_puts_ipv4_ahead_of_link_local_ipv6() {
        let addrs = vec![
            SocketAddr::new(IpAddr::V6("fe80::1".parse().unwrap()), 22),
            SocketAddr::new(IpAddr::V6("fd00::1".parse().unwrap()), 22),
            SocketAddr::new(IpAddr::V4("10.35.78.1".parse().unwrap()), 22),
        ];
        let sorted = sort_socket_addrs(addrs);
        assert_eq!(sorted[0].ip().to_string(), "10.35.78.1");
        assert_eq!(sorted[1].ip().to_string(), "fd00::1");
        assert_eq!(sorted[2].ip().to_string(), "fe80::1");
    }

    #[test]
    fn install_command_is_atomic_verified_and_executable() {
        let cmd = build_install_command(REMOTE_PATH, 0o755, 4_007_664);
        assert!(cmd.contains("mkdir -p '/home/steamos'"));
        assert!(cmd.contains("trap 'rm -f \"$tmp\"' EXIT"));
        assert!(cmd.contains("cat > \"$tmp\""));
        assert!(cmd.contains("-eq 4007664"));
        assert!(cmd.contains("chmod 755 \"$tmp\""));
        assert!(cmd.contains("mv -f \"$tmp\" '/home/steamos/framedesktop-client'"));

        assert_eq!(
            percent_encode_path("/home/steamos/.local/share/applications/framedesktop.desktop"),
            "%2Fhome%2Fsteamos%2F.local%2Fshare%2Fapplications%2Fframedesktop.desktop"
        );
        let reg = build_register_shortcut_command(
            crate::headsetinstall::REMOTE_DESKTOP_PATH,
            crate::headsetinstall::REMOTE_LAUNCHER_PATH,
        );
        assert!(reg.contains("steam://addnonsteamgame/%2Fhome%2Fsteamos%2F.local%2Fshare%2Fapplications%2Fframedesktop.desktop"));
        assert!(reg.contains("/tmp/addnonsteamgamefile"));
        assert!(reg.contains("steam -ifrunning"));
        assert!(parse_shortcut_in_steam("shortcut=exists\n"));
        assert!(parse_shortcut_in_steam("shortcut=added-cli"));
        assert!(parse_shortcut_in_steam("shortcut=added-pipe"));
        assert!(!parse_shortcut_in_steam("shortcut=steam-not-running"));
        assert!(!parse_shortcut_in_steam("shortcut=unconfirmed"));
    }

    #[test]
    fn pure_rust_ssh_tofu_install_uploads_exact_bytes_and_saves_known_host() {
        let kh = temp_known_hosts("tofu");
        let secret = "frame-test-pass-99";
        let server = spawn_mock_ssh_server(1, secret, ServerAuthMode::Password, 0, "");
        // Payload larger than multiple 32 KiB chunks to exercise SSH windowing/streaming.
        let payload: Vec<u8> = (0..180_000usize).map(|i| (i.wrapping_mul(31) & 0xff) as u8).collect();

        let mut password = MemoryPassword::default();
        password.set(secret);
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        let outcome = run_and_wipe(Operation::Install, &server.addr, &mut password, &payload, &test_pair(), &mut transport).unwrap();
        assert!(outcome.shortcut_in_steam, "mock server reported shortcut=added-cli");

        assert!(password.expose().is_none(), "password must be wiped after operation");
        {
            let rec = server.recorded.lock().unwrap();
            // All 5 install steps run over a SINGLE SSH session (1 password auth).
            assert_eq!(rec.auth_attempts.load(Ordering::SeqCst), 1);
            assert_eq!(rec.commands.len(), 5);
            assert!(rec.commands[0].contains(REMOTE_PATH));
            assert!(rec.commands[0].contains(&payload.len().to_string()));
            assert_eq!(rec.payloads[0], payload);
            assert!(rec.commands[1].contains(crate::headsetinstall::REMOTE_LAUNCHER_PATH));
            assert_eq!(rec.payloads[1], crate::headsetinstall::LAUNCHER_SCRIPT);
            assert!(rec.commands[2].contains(crate::headsetinstall::REMOTE_ICON_PATH));
            assert_eq!(rec.payloads[2], crate::brand::ICON_PNG);
            assert!(rec.commands[3].contains(crate::headsetinstall::REMOTE_DESKTOP_PATH));
            assert_eq!(rec.payloads[3], crate::headsetinstall::DESKTOP_ENTRY);
            assert!(rec.commands[4].contains("addnonsteamgame"));
        }

        let kh_text = std::fs::read_to_string(&kh).unwrap();
        assert!(kh_text.contains(&format!("[{}]:", "127.0.0.1")));
        assert!(!kh_text.contains(secret), "known_hosts must never contain password");

        // Second connection with matching key must succeed without rewriting mismatch.
        let mut password2 = MemoryPassword::default();
        password2.set(secret);
        let mut transport2 = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        run_and_wipe(Operation::Update, &server.addr, &mut password2, b"v2-client", &test_pair(), &mut transport2).unwrap();
        assert_eq!(server.recorded.lock().unwrap().payloads[5], b"v2-client");

        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }

    #[test]
    fn host_key_mismatch_aborts_before_sending_password_and_trust_new_replaces_safely() {
        let kh = temp_known_hosts("mismatch");
        let secret = "never-send-on-mismatch";
        let server_new = spawn_mock_ssh_server(2, secret, ServerAuthMode::Password, 0, "");

        // Pre-seed known_hosts with a DIFFERENT key (seed 1) for this exact host:port.
        let target = parse_target(&server_new.addr).unwrap();
        let old_pub = test_host_key(1).public_key().clone();
        let old_fp = old_pub.fingerprint(HashAlg::Sha256).to_string();
        verify_or_store_host_key(&kh, &target.key_host, &old_pub, &HostKeyPolicy::AcceptNew).unwrap();

        // Attempt 1: AcceptNew must reject with HostKeyChanged BEFORE auth_password is ever called!
        let mut pw = MemoryPassword::default();
        pw.set(secret);
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        let err = run_and_wipe(Operation::Install, &server_new.addr, &mut pw, b"abc", &test_pair(), &mut transport)
            .unwrap_err();
        assert_eq!(
            err,
            InstallError::HostKeyChanged {
                host: target.key_host.clone(),
                expected: old_fp,
                actual: server_new.fingerprint.clone(),
            }
        );
        assert_eq!(
            server_new.recorded.lock().unwrap().auth_attempts.load(Ordering::SeqCst),
            0,
            "password must NEVER be sent to a host whose key changed"
        );

        // Attempt 2: TrustNewKey with a WRONG expected fingerprint must ALSO reject (TOCTOU guard).
        let mut pw_toctou = MemoryPassword::default();
        pw_toctou.set(secret);
        let mut transport_toctou = LiveTransport::with_known_hosts(
            kh.clone(),
            HostKeyPolicy::TrustNewKey { expected_fingerprint: "SHA256:wrongfingerprint".to_string() },
        );
        let err_toctou = run_and_wipe(
            Operation::Install,
            &server_new.addr,
            &mut pw_toctou,
            b"abc",
            &test_pair(),
            &mut transport_toctou,
        )
        .unwrap_err();
        assert!(matches!(err_toctou, InstallError::HostKeyChanged { .. }));
        assert_eq!(server_new.recorded.lock().unwrap().auth_attempts.load(Ordering::SeqCst), 0);

        // Attempt 3: TrustNewKey with the exact presented fingerprint replaces known_hosts and succeeds!
        let mut pw_ok = MemoryPassword::default();
        pw_ok.set(secret);
        let mut transport_ok = LiveTransport::with_known_hosts(
            kh.clone(),
            HostKeyPolicy::TrustNewKey { expected_fingerprint: server_new.fingerprint.clone() },
        );
        run_and_wipe(Operation::Install, &server_new.addr, &mut pw_ok, b"new-headset-ok", &test_pair(), &mut transport_ok)
            .unwrap();
        assert_eq!(server_new.recorded.lock().unwrap().payloads[0], b"new-headset-ok");

        // Attempt 4: Subsequent AcceptNew succeeds against the updated known_hosts.
        let mut pw_after = MemoryPassword::default();
        pw_after.set(secret);
        let mut transport_after = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        run_and_wipe(Operation::Install, &server_new.addr, &mut pw_after, b"after", &test_pair(), &mut transport_after)
            .unwrap();

        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }

    #[test]
    fn wrong_password_returns_auth_failed() {
        let kh = temp_known_hosts("badpw");
        let server = spawn_mock_ssh_server(3, "right-password", ServerAuthMode::Password, 0, "");
        let mut pw = MemoryPassword::default();
        pw.set("wrong-password");
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        let err = run_and_wipe(Operation::Install, &server.addr, &mut pw, b"data", &test_pair(), &mut transport)
            .unwrap_err();
        assert_eq!(err, InstallError::AuthFailed);
        assert!(pw.expose().is_none());
        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }

    #[test]
    fn keyboard_interactive_fallback_and_remove_work() {
        let kh = temp_known_hosts("kbdi");
        let secret = "kbdi-pass-42";
        let server = spawn_mock_ssh_server(4, secret, ServerAuthMode::KeyboardInteractiveOnly, 0, "");

        let mut pw = MemoryPassword::default();
        pw.set(secret);
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        run_and_wipe(Operation::Remove, &server.addr, &mut pw, b"", &test_pair(), &mut transport).unwrap();

        let rec = server.recorded.lock().unwrap();
        assert_eq!(rec.commands.len(), 4);
        assert_eq!(rec.commands[0], build_remove_command(REMOTE_PATH));
        assert_eq!(rec.commands[1], build_remove_command(crate::headsetinstall::REMOTE_LAUNCHER_PATH));
        assert_eq!(rec.commands[2], build_remove_command(crate::headsetinstall::REMOTE_DESKTOP_PATH));
        assert_eq!(rec.commands[3], build_remove_command(crate::headsetinstall::REMOTE_ICON_PATH));
        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }

    #[test]
    fn remote_nonzero_exit_returns_remote_failed_and_redacts_secret() {
        let kh = temp_known_hosts("remoteerr");
        let secret = "super-secret-token";
        let server = spawn_mock_ssh_server(
            5,
            secret,
            ServerAuthMode::Password,
            1,
            &format!("no space left on device ({secret})"),
        );

        assert!(!sanitize_output(format!("err {secret}").as_bytes(), secret).contains(secret));

        let mut pw = MemoryPassword::default();
        pw.set(secret);
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        let err = run_and_wipe(Operation::Install, &server.addr, &mut pw, b"bytes", &test_pair(), &mut transport)
            .unwrap_err();
        assert_eq!(err, InstallError::RemoteFailed);
        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }

    #[test]
    fn refused_port_returns_refused() {
        let kh = temp_known_hosts("refused");
        // Bind and immediately drop a loopback TCP listener to get an unused port that actively refuses.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = listener.local_addr().unwrap().to_string();
        drop(listener);

        let mut pw = MemoryPassword::default();
        pw.set("pass");
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        let err = run_and_wipe(Operation::Install, &closed_addr, &mut pw, b"bytes", &test_pair(), &mut transport)
            .unwrap_err();
        assert_eq!(err, InstallError::Refused);
        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }

    #[test]
    fn debug_log_records_ssh_trace_without_leaking_password() {
        let kh = temp_known_hosts("debuglog");
        let log_path = kh.parent().unwrap().join("debug.log");
        let secret = "UltraSecretSshPass_987654";
        let server = spawn_mock_ssh_server(6, secret, ServerAuthMode::Password, 0, "");

        crate::devlog::init(&log_path);
        let mut pw = MemoryPassword::default();
        pw.set(secret);
        let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
        run_and_wipe(Operation::Install, &server.addr, &mut pw, b"debug-log-test", &test_pair(), &mut transport).unwrap();
        crate::devlog::close_for_test();

        let log_text = std::fs::read_to_string(&log_path).unwrap();
        assert!(log_text.contains("ssh install:"), "missing install start line:\n{log_text}");
        assert!(log_text.contains("ssh connect:"), "missing connect line:\n{log_text}");
        assert!(log_text.contains("ssh hostkey:"), "missing hostkey line:\n{log_text}");
        assert!(log_text.contains("ssh auth: password accepted"), "missing auth line:\n{log_text}");
        assert!(log_text.contains("ssh exec: install finished"), "missing exec finish line:\n{log_text}");
        assert!(!log_text.contains(secret), "debug log leaked password!");

        let _ = std::fs::remove_dir_all(kh.parent().unwrap());
    }
}
