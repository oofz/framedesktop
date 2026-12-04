//! POSIX shell command builders and sanitized stdout/stderr helpers for SSH exec.

use super::super::{redact, Command, InstallError};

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
    let url = format!(
        "steam://addnonsteamgame/{}",
        percent_encode_path(desktop_path)
    );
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

pub(super) fn command_spec<'a>(
    command: &Command,
    client_bytes: &'a [u8],
) -> Result<(&'static str, String, &'a [u8]), InstallError> {
    match command {
        Command::Copy { remote_path, mode } => {
            if client_bytes.is_empty() {
                return Err(InstallError::Pair);
            }
            Ok((
                "install",
                build_install_command(remote_path, *mode, client_bytes.len()),
                client_bytes,
            ))
        }
        Command::CopyStatic {
            remote_path,
            mode,
            content,
        } => Ok((
            "install-file",
            build_install_command(remote_path, *mode, content.len()),
            *content,
        )),
        Command::RegisterSteamShortcut {
            desktop_path,
            launcher_path,
        } => Ok((
            "register-shortcut",
            build_register_shortcut_command(desktop_path, launcher_path),
            &[],
        )),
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

pub(super) fn append_capped(dst: &mut Vec<u8>, src: &[u8], cap: usize) {
    let room = cap.saturating_sub(dst.len());
    if room > 0 {
        dst.extend_from_slice(&src[..src.len().min(room)]);
    }
}

pub(super) fn sanitize_output(bytes: &[u8], secret: &str) -> String {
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

    #[test]
    fn shell_single_quote_escapes_single_quotes_and_append_capped_bounds_size() {
        assert_eq!(shell_single_quote("it's/ok"), "'it'\\''s/ok'");
        let mut buf = Vec::new();
        append_capped(&mut buf, b"abcdef", 4);
        append_capped(&mut buf, b"ghij", 4);
        assert_eq!(buf, b"abcd");
    }
}
