//! First-run pairing and trusted-host storage (W3, client side).
//!
//! Pairing runs over the TCP control port before any secret exists: the
//! client sends its pairing message as a plaintext line, the host replies,
//! both sides derive the same long-term secret from the 6-digit code via
//! the pairing exchange in the protocol crate, and the confirmation tags
//! must match before anything is stored. The stored file lives at
//! `~/.config/framedesktop/hosts` with mode 0600.
//! Auto-connect: later launches load the secret from here with no prompt.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

use framedesktop_protocol::{control_get, hex_bytes, pair_client_finish, pair_start_client, unhex_bytes};

pub fn hosts_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/steamos".into());
    std::path::Path::new(&home).join(".config/framedesktop/hosts")
}

pub struct TrustedHost {
    pub addr: String,
    pub id: String,
    pub secret: [u8; 32],
}

/// Load the stored host, if pairing completed before. A file written
/// before host ids were stored has an empty id.
pub fn load_stored() -> Option<TrustedHost> {
    let text = std::fs::read_to_string(hosts_path()).ok()?;
    let addr = control_get(&text, "host")?.to_string();
    let secret = framedesktop_protocol::parse_key(control_get(&text, "secret")?)?;
    let id = control_get(&text, "id").unwrap_or("").to_string();
    Some(TrustedHost { addr, id, secret })
}

/// The stored secret belongs to this beacon. A file with no id matches
/// the same address, including a port change on that IP.
pub fn same_host(stored: &TrustedHost, id: &str, addr: &str) -> bool {
    crate::autojoin::same_host(&stored.id, &stored.addr, id, addr)
}

pub fn store(host: &str, id: &str, secret: &[u8; 32]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = hosts_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = format!("id={id};host={host};secret={}\n", framedesktop_protocol::hex_key(secret));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let mut file = options.open(&path)?;
    file.write_all(text.as_bytes())?;
    crate::devlog::action(format!("trusted host stored {}", path.display()));
    Ok(())
}

pub fn forget() {
    let _ = std::fs::remove_file(hosts_path());
    crate::devlog::action("trusted host forgotten");
}

/// Run one pairing attempt against `host:port` with the 6-digit code.
/// Returns the derived long-term secret on success.
pub fn pair_with_host(addr: &str, code: &str) -> Option<[u8; 32]> {
    let mut stream = TcpStream::connect(addr).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let mut seed = [0u8; 64];
    if !crate::rng::os_random(&mut seed) {
        crate::devlog::action("pairing aborted: RNG unavailable");
        return None;
    }
    let (client, client_msg) = pair_start_client(code, &seed);
    let hello = format!("PAIR1;msg={}\n", hex_bytes(&client_msg));
    stream.write_all(hello.as_bytes()).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    if !line.starts_with("PAIR2") {
        crate::devlog::action("pairing refused by host");
        return None;
    }
    let host_msg = control_get(line.trim(), "msg").and_then(unhex_bytes)?;
    let host_confirm = control_get(line.trim(), "confirm").and_then(unhex_bytes)?;
    // (secret, cA to send, cB we expect from the host).
    let (secret, our_confirm, expected_host) = pair_client_finish(client, &host_msg)?;
    // Constant-time compare so a wrong confirmation is not narrowed by timing.
    if !framedesktop_protocol::handshake::ct_eq(&expected_host, &host_confirm) {
        crate::devlog::action("pairing confirmation mismatch (wrong code?)");
        return None;
    }
    let confirm_line = format!("PAIR3;confirm={}\n", hex_bytes(&our_confirm));
    stream.write_all(confirm_line.as_bytes()).ok()?;
    let mut result = String::new();
    reader.read_line(&mut result).ok()?;
    if result.starts_with("PAIRED") {
        crate::devlog::action("pairing complete");
        Some(secret)
    } else {
        crate::devlog::action("pairing rejected at confirmation");
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_text_roundtrip_shape() {
        // The stored format must parse back with the same helpers load uses.
        let secret = [7u8; 32];
        let text = format!("host=10.0.0.1:27500;secret={}\n", framedesktop_protocol::hex_key(&secret));
        assert_eq!(control_get(&text, "host"), Some("10.0.0.1:27500"));
        assert_eq!(
            framedesktop_protocol::parse_key(control_get(&text, "secret").unwrap()),
            Some(secret)
        );
    }
}
