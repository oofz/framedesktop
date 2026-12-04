//! Headset address discovery: dongle subnet derivation, Windows IP Helper
//! adapter enumeration, saved address merging, and address validation.

use super::ssh;

const HOSTNAME: &str = "frame";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    DongleSubnet,
    Hostname,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub ipv4: [u8; 4],
    pub prefix: u8,
    pub dongle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub address: String,
    pub source: Source,
}

/// Puts a previously working headset address first so updates require zero typing.
pub fn merge_saved_address(mut candidates: Vec<Candidate>, saved: Option<&str>) -> Vec<Candidate> {
    let Some(saved) = saved.map(str::trim).filter(|a| address_ok(a)) else {
        return candidates;
    };
    if let Some(pos) = candidates.iter().position(|c| c.address == saved) {
        let existing = candidates.remove(pos);
        candidates.insert(0, existing);
    } else {
        candidates.insert(0, Candidate { address: saved.to_string(), source: Source::Hostname });
    }
    candidates
}

/// USB wireless dongle descriptions. The PC's own Wi-Fi is not a headset.
pub fn is_frame_dongle(description: &str) -> bool {
    let text = description.to_ascii_lowercase();
    if text.contains("bluetooth") {
        return false;
    }
    if text.contains("steam frame") || text.contains("frame wireless") || text.contains("for valve") {
        return true;
    }
    if text.contains("wi-fi") || text.contains("wifi") || text.contains("wireless lan") {
        return false;
    }
    text.contains("ndis")
        || text.contains("rndis")
        || (text.contains("usb") && text.contains("ethernet"))
}

/// Candidates from the dongle's own subnet and the hostname `frame`.
/// The peer address is the first other host on that adapter's network.
/// Nothing here is a fixed address for every headset.
pub fn discover(adapters: &[Adapter], resolved_frame: Option<&str>) -> Vec<Candidate> {
    let mut found = Vec::new();
    for adapter in adapters.iter().filter(|adapter| adapter.dongle) {
        if let Some(peer) = peer_address(adapter.ipv4, adapter.prefix) {
            push_candidate(&mut found, Candidate { address: format_ip(peer), source: Source::DongleSubnet });
        }
    }
    if let Some(ip) = resolved_frame.map(str::trim).filter(|ip| !ip.is_empty()) {
        push_candidate(&mut found, Candidate { address: ip.to_string(), source: Source::Hostname });
    }
    push_candidate(&mut found, Candidate { address: HOSTNAME.to_string(), source: Source::Hostname });
    found
}

pub fn local_candidates() -> Vec<Candidate> {
    discover(&system_adapters(), None)
}

fn push_candidate(found: &mut Vec<Candidate>, candidate: Candidate) {
    if found.iter().any(|have| have.address == candidate.address) {
        return;
    }
    found.push(candidate);
}

fn peer_address(ipv4: [u8; 4], prefix: u8) -> Option<[u8; 4]> {
    if prefix == 0 || prefix >= 31 {
        return None;
    }
    let ip = u32::from_be_bytes(ipv4);
    let mask = u32::MAX << (32 - prefix);
    let network = ip & mask;
    let broadcast = network | !mask;
    for host in 1..4u32 {
        let peer = network.wrapping_add(host);
        if peer == ip || peer == network || peer == broadcast || (peer & mask) != network {
            continue;
        }
        return Some(peer.to_be_bytes());
    }
    None
}

fn format_ip(ip: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

pub fn address_ok(address: &str) -> bool {
    ssh::parse_target(address).is_some()
}

#[repr(C)]
#[allow(dead_code)]
pub(crate) struct IpAddrString {
    next: *mut IpAddrString,
    ip_address: [i8; 16],
    ip_mask: [i8; 16],
    context: u32,
}

#[repr(C)]
#[allow(dead_code)]
pub(crate) struct IpAdapterInfo {
    next: *mut IpAdapterInfo,
    combo_index: u32,
    adapter_name: [i8; 260],
    description: [i8; 132],
    address_length: u32,
    address: [u8; 8],
    index: u32,
    adapter_type: u32,
    dhcp_enabled: u32,
    current_ip: *mut IpAddrString,
    ip_address_list: IpAddrString,
    gateway_list: IpAddrString,
    dhcp_server: IpAddrString,
    have_wins: i32,
    primary_wins: IpAddrString,
    secondary_wins: IpAddrString,
    lease_obtained: i64,
    lease_expires: i64,
}

#[link(name = "iphlpapi")]
extern "system" {
    fn GetAdaptersInfo(info: *mut IpAdapterInfo, size: *mut u32) -> u32;
}

fn system_adapters() -> Vec<Adapter> {
    unsafe {
        let mut size = 0u32;
        let code = GetAdaptersInfo(std::ptr::null_mut(), &mut size);
        if code != 111 || size == 0 || size > 1_048_576 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        let code = GetAdaptersInfo(buf.as_mut_ptr() as *mut IpAdapterInfo, &mut size);
        if code != 0 {
            return Vec::new();
        }
        let start = buf.as_ptr() as usize;
        let end = start + buf.len();
        let mut cursor = buf.as_ptr() as *const IpAdapterInfo;
        let mut found = Vec::new();
        let mut guard = 0;
        while !cursor.is_null() && guard < 64 {
            guard += 1;
            let addr = cursor as usize;
            if addr < start || addr + std::mem::size_of::<IpAdapterInfo>() > end {
                break;
            }
            let info = &*cursor;
            if let Some(adapter) = adapter_from(
                &cstr_i8(&info.description),
                &cstr_i8(&info.ip_address_list.ip_address),
                &cstr_i8(&info.ip_address_list.ip_mask),
            ) {
                found.push(adapter);
            }
            let next = info.next;
            if next == cursor as *mut IpAdapterInfo {
                break;
            }
            cursor = next;
        }
        found
    }
}

fn adapter_from(description: &str, ip: &str, mask: &str) -> Option<Adapter> {
    let ipv4 = parse_ipv4(ip)?;
    if ipv4 == [0, 0, 0, 0] {
        return None;
    }
    let prefix = parse_ipv4(mask).map(|mask| u32::from_be_bytes(mask).count_ones() as u8).unwrap_or(0);
    if prefix == 0 || prefix > 30 {
        return None;
    }
    Some(Adapter { ipv4, prefix, dongle: is_frame_dongle(description) })
}

fn parse_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut parts = text.split('.');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let c = parts.next()?.parse().ok()?;
    let d = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([a, b, c, d])
}

fn cstr_i8(bytes: &[i8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    let owned: Vec<u8> = bytes[..end].iter().map(|byte| *byte as u8).collect();
    String::from_utf8_lossy(&owned).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_returns_candidates_not_a_single_hardcoded_ip() {
        let adapters = [
            Adapter { ipv4: [192, 168, 4, 20], prefix: 24, dongle: true },
            Adapter { ipv4: [10, 0, 0, 5], prefix: 24, dongle: false },
        ];
        let found = discover(&adapters, None);
        assert!(found.len() >= 2, "{found:?}");
        assert!(found.iter().any(|candidate| candidate.address == "192.168.4.1" && candidate.source == Source::DongleSubnet));
        assert!(found.iter().any(|candidate| candidate.address == "frame" && candidate.source == Source::Hostname));
        assert!(found.iter().all(|candidate| candidate.address != "172.16.40.1"));
        assert!(found.iter().all(|candidate| !candidate.address.starts_with("10.0.0.")));

        let resolved = discover(&adapters, Some("192.0.2.40"));
        assert!(resolved.iter().any(|candidate| candidate.address == "192.0.2.40" && candidate.source == Source::Hostname));

        let other = discover(&[Adapter { ipv4: [172, 16, 40, 2], prefix: 24, dongle: true }], None);
        assert!(other.iter().any(|candidate| candidate.address == "172.16.40.1"), "a second fixture derives its own subnet");
        assert!(other.len() > 1);
        let other_subnet = other.iter().find(|candidate| candidate.source == Source::DongleSubnet).unwrap();
        let first_subnet = found.iter().find(|candidate| candidate.source == Source::DongleSubnet).unwrap();
        assert_ne!(other_subnet.address, first_subnet.address);

        let self_is_first = discover(&[Adapter { ipv4: [192, 168, 4, 1], prefix: 24, dongle: true }], None);
        assert!(self_is_first.iter().any(|candidate| candidate.address == "192.168.4.2"));
        assert!(self_is_first.iter().all(|candidate| candidate.address != "192.168.4.1"));

        let name_only = discover(&[], None);
        assert_eq!(name_only.iter().map(|candidate| candidate.address.as_str()).collect::<Vec<_>>(), vec!["frame"]);

        assert!(is_frame_dongle("Realtek 8832CU Wireless LAN WiFi 6 USB NIC For Valve"));
        assert!(is_frame_dongle("Steam Frame Wireless Adapter"));
        assert!(is_frame_dongle("Remote NDIS based Internet Sharing Device"));
        assert!(is_frame_dongle("RNDIS"));
        assert!(!is_frame_dongle("Realtek 8832CU Wireless LAN WiFi 6 USB NIC"));
        assert!(!is_frame_dongle("Intel(R) Wi-Fi 6 AX201"));
        assert!(!is_frame_dongle("Realtek Gaming GbE Family Controller"));
        assert!(!is_frame_dongle("Bluetooth Device (Personal Area Network)"));

        assert_eq!(std::mem::offset_of!(IpAdapterInfo, description), 272);
        assert_eq!(std::mem::offset_of!(IpAdapterInfo, ip_address_list), 440);
        assert_eq!(std::mem::size_of::<IpAddrString>(), 48);

        let live = local_candidates();
        assert!(live.iter().any(|candidate| candidate.address == "frame"));
        assert_ne!(live.iter().map(|candidate| candidate.address.as_str()).collect::<Vec<_>>(), vec!["172.16.40.1"]);
    }

    #[test]
    fn peer_address_and_adapter_from_reject_invalid_masks_and_zero_ip() {
        assert_eq!(peer_address([192, 168, 4, 2], 0), None);
        assert_eq!(peer_address([192, 168, 4, 2], 31), None);
        assert_eq!(peer_address([192, 168, 4, 2], 30), Some([192, 168, 4, 1]));
        assert_eq!(adapter_from("RNDIS", "0.0.0.0", "255.255.255.0"), None);
        assert_eq!(adapter_from("RNDIS", "192.168.4.2", "255.255.255.255"), None);
        let ok = adapter_from("RNDIS", "192.168.4.2", "255.255.255.0").unwrap();
        assert!(ok.dongle);
        assert_eq!(ok.prefix, 24);
        assert_eq!(parse_ipv4("1.2.3.4.5"), None);
    }
}
