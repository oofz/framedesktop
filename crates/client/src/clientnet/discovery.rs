//! Host discovery via UDP beacons and `/proc/net/arp` fallback.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct HostSight {
    pub id: String,
    pub name: String,
    pub addr: String,
}

/// Discovery: listen briefly for the host beacon, fall back to the ARP scan.
pub fn discover_host(explicit: Option<&str>) -> String {
    if let Some(host) = explicit {
        return if host.contains(':') {
            host.to_string()
        } else {
            format!("{host}:{}", framedesktop_protocol::PORT)
        };
    }
    if let Some(found) = listen_beacon(Duration::from_millis(1200)) {
        #[cfg(target_os = "linux")]
        crate::devlog::action(format!("discover beacon {found}"));
        return found;
    }
    let mut peers = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/net/arp") {
        for line in text.lines().skip(1) {
            let ip = line.split_whitespace().next().unwrap_or("");
            if dongle_peer(ip) {
                peers.push(ip.to_string());
            }
        }
    }
    #[cfg(target_os = "linux")]
    crate::devlog::action(format!("discover peers {}", peers.join(",")));
    if let Some(ip) = peers.first() {
        return format!("{ip}:{}", framedesktop_protocol::PORT);
    }
    String::new()
}

/// Collect beaconing PCs. Does not dial. The list drops a PC that has
/// been quiet for a few seconds.
pub fn watch_beacons(stop: Arc<AtomicBool>, out: Arc<Mutex<Vec<HostSight>>>) {
    let listen = format!("0.0.0.0:{}", framedesktop_protocol::PORT);
    let socket = match UdpSocket::bind(&listen) {
        Ok(socket) => socket,
        Err(_err) => {
            #[cfg(target_os = "linux")]
            crate::devlog::error(format!("beacon listen {listen}: {_err}"));
            return;
        }
    };
    #[cfg(target_os = "linux")]
    crate::devlog::action(format!("beacon listen {listen}"));
    let _ = socket.set_read_timeout(Some(Duration::from_millis(400)));
    let mut buf = [0u8; 512];
    let mut seen: Vec<(HostSight, Instant)> = Vec::new();
    let mut ignored_from = String::new();
    while !stop.load(Ordering::Relaxed) {
        if let Ok((size, from)) = socket.recv_from(&mut buf) {
            if let Some((id, name, port)) = framedesktop_protocol::parse_beacon(&buf[..size]) {
                let addr = format!("{}:{port}", from.ip());
                if let Some(slot) = seen.iter_mut().find(|(sight, _)| sight.id == id) {
                    slot.0.name = name;
                    slot.0.addr = addr;
                    slot.1 = Instant::now();
                } else {
                    #[cfg(target_os = "linux")]
                    crate::devlog::action(format!("beacon saw {name} {addr}"));
                    seen.push((HostSight { id, name, addr }, Instant::now()));
                }
            } else {
                let ip = from.ip().to_string();
                if ip != ignored_from {
                    #[cfg(target_os = "linux")]
                    crate::devlog::action(format!("beacon ignored {size} bytes from {ip}"));
                    ignored_from = ip;
                }
            }
        }
        let now = Instant::now();
        let before = seen.len();
        seen.retain(|(_, at)| now.duration_since(*at) < Duration::from_secs(4));
        if seen.len() != before {
            #[cfg(target_os = "linux")]
            {
                let left = seen
                    .iter()
                    .map(|(sight, _)| sight.addr.as_str())
                    .collect::<Vec<_>>()
                    .join(",");
                crate::devlog::action(format!("beacon expired, list [{left}]"));
            }
        }
        if let Ok(mut guard) = out.lock() {
            *guard = seen.iter().map(|(sight, _)| sight.clone()).collect();
        }
    }
}

fn listen_beacon(wait: Duration) -> Option<String> {
    let socket = UdpSocket::bind(format!("0.0.0.0:{}", framedesktop_protocol::PORT)).ok()?;
    let _ = socket.set_read_timeout(Some(wait));
    let mut buf = [0u8; 512];
    let (size, from) = socket.recv_from(&mut buf).ok()?;
    framedesktop_protocol::parse_beacon(&buf[..size])?;
    Some(format!("{}:{}", from.ip(), framedesktop_protocol::PORT))
}

/// Private unicast that can be the PC on the headset link. `.1` is usually
/// the access point, and `.0` / `.255` are not hosts. The beacon is preferred.
fn dongle_peer(ip: &str) -> bool {
    let octets: Vec<Option<u8>> = ip.split('.').map(|part| part.parse::<u8>().ok()).collect();
    if octets.len() != 4 || octets.iter().any(|part| part.is_none()) {
        return false;
    }
    let a = octets[0].unwrap();
    let b = octets[1].unwrap();
    let d = octets[3].unwrap();
    let private = a == 10 || (a == 172 && (16..32).contains(&b)) || (a == 192 && b == 168);
    private && d > 1 && d < 255
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arp_fallback_accepts_a_private_host_and_skips_the_access_point() {
        assert!(dongle_peer("192.168.0.20"));
        assert!(dongle_peer("10.1.2.20"));
        assert!(dongle_peer("172.16.0.5"));
        assert!(!dongle_peer("192.168.0.1"));
        assert!(!dongle_peer("192.0.2.10"));
        assert!(!dongle_peer("255.255.255.255"));
    }

    #[test]
    fn explicit_host_appends_default_port_when_missing() {
        assert_eq!(
            discover_host(Some("10.0.0.2")),
            format!("10.0.0.2:{}", framedesktop_protocol::PORT)
        );
        assert_eq!(discover_host(Some("10.0.0.2:9999")), "10.0.0.2:9999");
    }
}
