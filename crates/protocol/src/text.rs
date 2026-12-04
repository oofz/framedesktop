//! Text control parsing, discovery beacons, and hex encoding helpers.

use crate::packet::{PORT, VERSION};

pub fn parse_key(text: &str) -> Option<[u8; 32]> {
    let hex: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn hex_key(key: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in key {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

/// Fetch `key` from a `key=value;key=value` control message.
pub fn control_get<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.split(';').find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (name == key).then_some(value)
    })
}

/// Discovery beacon (plaintext, carries no secret): host id, name, version, port.
pub fn beacon(host_id: &str, name: &str) -> Vec<u8> {
    format!("FD-BEACON;v={VERSION};id={host_id};name={name};port={PORT}").into_bytes()
}

pub fn parse_beacon(bytes: &[u8]) -> Option<(String, String, u16)> {
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.starts_with("FD-BEACON;") {
        return None;
    }
    let id = control_get(text, "id")?.to_string();
    let name = control_get(text, "name").unwrap_or("Frame Desktop").to_string();
    let port = control_get(text, "port").and_then(|p| p.parse().ok()).unwrap_or(PORT);
    Some((id, name, port))
}

/// Hex helpers for carrying pairing messages inside control text.
pub fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

pub fn unhex_bytes(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = char::from(bytes[i]).to_digit(16)?;
        let lo = char::from(bytes[i + 1]).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_hex_and_bytes_roundtrip() {
        let key = [0u8; 32];
        let text = hex_key(&key);
        assert_eq!(parse_key(&text), Some(key));
        assert_eq!(parse_key("zz"), None);

        let raw = [0x00, 0x0f, 0xab, 0xff];
        assert_eq!(hex_bytes(&raw), "000fabff");
        assert_eq!(unhex_bytes("000fabff"), Some(raw.to_vec()));
        assert_eq!(unhex_bytes("abc"), None);
        assert_eq!(unhex_bytes("zzzz"), None);
    }

    #[test]
    fn beacon_and_control_get_roundtrip() {
        let b = beacon("host-42", "DeskPC");
        assert_eq!(parse_beacon(&b), Some(("host-42".into(), "DeskPC".into(), PORT)));
        assert_eq!(parse_beacon(b"NOT-A-BEACON;id=1"), None);
        assert_eq!(control_get("cmd=pair;code=123456", "code"), Some("123456"));
        assert_eq!(control_get("cmd=pair;code=123456", "missing"), None);
    }
}
