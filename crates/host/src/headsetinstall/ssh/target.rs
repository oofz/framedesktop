//! SSH target parsing and socket-address ordering (IPv4 before link-local IPv6).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

pub const DEFAULT_USER: &str = "steamos";
pub const DEFAULT_PORT: u16 = 22;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    /// Canonical `known_hosts` host column (`host` on port 22, `[host]:port` otherwise).
    pub key_host: String,
    pub display: String,
}

/// Parses `host`, `ipv4`, `ipv6`, `[ipv6]`, `host:port`, or `[ipv6]:port`.
pub fn parse_target(raw: &str) -> Option<SshTarget> {
    let address = raw.trim();
    if address.is_empty() || address.len() > 253 {
        return None;
    }
    if !address
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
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
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_lowercases_key_host_and_dedups_socket_addrs() {
        let target = parse_target("  Frame.LOCAL:2222 ").unwrap();
        assert_eq!(target.key_host, "[frame.local]:2222");
        assert_eq!(target.port, 2222);

        let a = SocketAddr::new(IpAddr::V4("10.0.0.1".parse().unwrap()), 22);
        let b = SocketAddr::new(IpAddr::V6("fe80::2".parse().unwrap()), 22);
        assert_eq!(sort_socket_addrs([b, a, a, b]), vec![a, b]);
    }
}
