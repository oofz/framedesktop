//! Standalone headset installer inside the Windows host.
//!
//! SteamVR never shows it and never needs a file on the headset. Standalone
//! shows one step at a time until the ARM64 client at
//! `/home/steamos/framedesktop-client` matches this build, or the person removes it.
//!
//! Connects over pure-Rust SSH (`headsetinstall::ssh`) with app-scoped host
//! keys in `%APPDATA%\FrameDesktop\known_hosts`. The password stays in memory
//! for that one operation and is never written to settings, logs, or files.

pub mod ssh;

use std::collections::BTreeMap;
use std::path::PathBuf;

pub use ssh::HostKeyPolicy;

pub const REMOTE_PATH: &str = "/home/steamos/framedesktop-client";
pub const REMOTE_LAUNCHER_PATH: &str = "/home/steamos/framedesktop-run.sh";
pub const REMOTE_ICON_PATH: &str = "/home/steamos/.local/share/framedesktop/icon.png";
pub const REMOTE_DESKTOP_PATH: &str = "/home/steamos/.local/share/applications/framedesktop.desktop";
pub const REMOTE_MODE: u32 = 0o755;
pub const REMOTE_FILE_MODE: u32 = 0o644;
pub const HOST_BUILD: &str = "win-1";
pub const KEY_CLIENT_PROTOCOL: &str = "headset_client_protocol";
pub const KEY_CLIENT_BUILD: &str = "headset_client_build";
pub const KEY_CLIENT_SETUP: &str = "headset_client_setup";
pub const KEY_CLIENT_ADDRESS: &str = "headset_client_address";
pub const CLIENT_SETUP_VERSION: &str = "2";

/// POSIX launcher script placed at `/home/steamos/framedesktop-run.sh` (LF only).
pub const LAUNCHER_SCRIPT: &[u8] = b"#!/bin/sh\n\
DIR=/opt/steamvr/bin/linuxarm64\n\
export LD_LIBRARY_PATH=\"$DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}\"\n\
CLIENT=\"$(dirname \"$0\")/framedesktop-client\"\n\
[ -x \"$CLIENT\" ] || CLIENT=\"${HOME:-/home/steamos}/framedesktop-client\"\n\
exec \"$CLIENT\"\n";

/// FreeDesktop entry placed in `~/.local/share/applications/` and handed to
/// Steam's live `addnonsteamgame` handler so the headset library shows
/// "Frame Desktop" with its icon.
pub const DESKTOP_ENTRY: &[u8] = b"[Desktop Entry]\n\
Type=Application\n\
Name=Frame Desktop\n\
Comment=View your PC desktop on Steam Frame\n\
Exec=/home/steamos/framedesktop-run.sh\n\
Path=/home/steamos\n\
Icon=/home/steamos/.local/share/framedesktop/icon.png\n\
Terminal=false\n\
Categories=Utility;\n";

pub const NOTICE_ADDRESS: &str = "Enter the headset address.";
pub const NOTICE_PASSWORD: &str = "Enter the password for this operation.";
pub const NOTICE_PAIR: &str = "This Windows build and the headset client are not a pair.";
pub const NOTICE_UNREACHABLE: &str =
    "Could not reach the headset. Check that it is awake and connected, then check the address.";
pub const NOTICE_REFUSED: &str =
    "Headset refused SSH. Enable Developer Mode and set a User Password in the headset, then try again.";
pub const NOTICE_AUTH_FAILED: &str =
    "Password rejected by the headset. Check the User Password in Developer settings and try again.";
pub const NOTICE_COPY: &str = "Headset could not save the client. Check free space on the headset and try again.";
pub const NOTICE_REMOVE: &str = "Could not remove the headset client.";
pub const NOTICE_TRANSPORT: &str =
    "Connection to the headset dropped before finishing. Keep it awake and try again.";
pub const NOTICE_REMOVED: &str = "The headset client was removed.";
pub const BUSY_INSTALL: &str = "Installing Frame Desktop on the headset...";
pub const BUSY_UPDATE: &str = "Updating Frame Desktop on the headset...";
pub const BUSY_REMOVE: &str = "Removing Frame Desktop from the headset...";
pub const PAIR_HINT: &str = "Point at the keypad and pull trigger. Waiting for headset...";

const HOSTNAME: &str = "frame";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Standalone,
    SteamVr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientPresence {
    Absent,
    Mismatch,
    Compatible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairCheck {
    Accepted,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Install,
    Update,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    DeveloperMode,
    HeadsetPassword,
    ConfirmAddress,
    TypePassword,
    LaunchAndPair,
}

impl Step {
    pub const ALL: [Step; 5] = [
        Self::DeveloperMode,
        Self::HeadsetPassword,
        Self::ConfirmAddress,
        Self::TypePassword,
        Self::LaunchAndPair,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstallOutcome {
    pub shortcut_in_steam: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    DongleSubnet,
    Hostname,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryVersion {
    pub protocol: u8,
    pub build: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairInput {
    pub host: BinaryVersion,
    pub client: Option<BinaryVersion>,
    pub packed_client_build: String,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Copy { remote_path: String, mode: u32 },
    CopyStatic { remote_path: String, mode: u32, content: &'static [u8] },
    RegisterSteamShortcut { desktop_path: String, launcher_path: String },
    Remove { remote_path: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    Address,
    Password,
    Pair,
    Unreachable,
    Refused,
    HostKeyChanged { host: String, expected: String, actual: String },
    AuthFailed,
    RemoteFailed,
    Transport,
}

impl InstallError {
    pub fn notice(&self, operation: Operation) -> String {
        match self {
            Self::Address => NOTICE_ADDRESS.to_string(),
            Self::Password => NOTICE_PASSWORD.to_string(),
            Self::Pair => NOTICE_PAIR.to_string(),
            Self::Unreachable => NOTICE_UNREACHABLE.to_string(),
            Self::Refused => NOTICE_REFUSED.to_string(),
            Self::HostKeyChanged { actual, .. } => format!(
                "New SSH key on this headset ({}). If you reset or swapped it, enter the password and select Trust.",
                ssh::short_fingerprint(actual)
            ),
            Self::AuthFailed => NOTICE_AUTH_FAILED.to_string(),
            Self::RemoteFailed => {
                if operation == Operation::Remove {
                    NOTICE_REMOVE.to_string()
                } else {
                    NOTICE_COPY.to_string()
                }
            }
            Self::Transport => NOTICE_TRANSPORT.to_string(),
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Address => "invalid-address",
            Self::Password => "missing-password",
            Self::Pair => "pair-mismatch",
            Self::Unreachable => "unreachable",
            Self::Refused => "ssh-refused",
            Self::HostKeyChanged { .. } => "host-key-changed",
            Self::AuthFailed => "auth-failed",
            Self::RemoteFailed => "remote-failed",
            Self::Transport => "transport",
        }
    }
}

/// Cargo package `0.1.0` is not an identity. The host build and the packed
/// client build are different strings, and they must share this process's
/// protocol. A missing client, or a client this exe was not packed with, is rejected.
pub fn check_pair(pair: &PairInput) -> PairCheck {
    let Some(client) = &pair.client else {
        return PairCheck::Rejected;
    };
    if pair.host.build.is_empty() || client.build.is_empty() || pair.packed_client_build.is_empty() {
        return PairCheck::Rejected;
    }
    if pair.host.protocol != framedesktop_protocol::VERSION || client.protocol != pair.host.protocol {
        return PairCheck::Rejected;
    }
    if pair.host.build == client.build || client.build != pair.packed_client_build {
        return PairCheck::Rejected;
    }
    PairCheck::Accepted
}

pub fn packed_client() -> &'static [u8] {
    include_bytes!(concat!(env!("OUT_DIR"), "/packed-client.bin"))
}

pub fn fingerprint(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("arm-{:08x}", hash as u32)
}

pub fn this_pair() -> PairInput {
    let host = BinaryVersion { protocol: framedesktop_protocol::VERSION, build: HOST_BUILD.to_string() };
    let bytes = packed_client();
    if bytes.is_empty() {
        return PairInput { host, client: None, packed_client_build: String::new() };
    }
    let build = fingerprint(bytes);
    PairInput {
        host,
        client: Some(BinaryVersion { protocol: framedesktop_protocol::VERSION, build: build.clone() }),
        packed_client_build: build,
    }
}

pub fn debug_version_summary(pair: &PairInput) -> String {
    match &pair.client {
        Some(client) => format!(
            "host={} (p{}), client={} (p{})",
            pair.host.build, pair.host.protocol, client.build, client.protocol
        ),
        None => format!("host={} (p{}), client=missing", pair.host.build, pair.host.protocol),
    }
}

pub fn presence_of(protocol: Option<&str>, build: Option<&str>, pair: &PairInput) -> ClientPresence {
    presence_of_record(protocol, build, Some(CLIENT_SETUP_VERSION), pair)
}

pub fn presence_of_record(
    protocol: Option<&str>,
    build: Option<&str>,
    setup: Option<&str>,
    pair: &PairInput,
) -> ClientPresence {
    let client = pair.client.as_ref().filter(|_| check_pair(pair) == PairCheck::Accepted);
    match (protocol, build, setup, client) {
        (Some(protocol), Some(build), Some(setup), Some(client))
            if protocol == client.protocol.to_string()
                && build == client.build
                && setup == CLIENT_SETUP_VERSION =>
        {
            ClientPresence::Compatible
        }
        (None, None, None, _) => ClientPresence::Absent,
        (None, None, _, _) => ClientPresence::Absent,
        _ => ClientPresence::Mismatch,
    }
}

pub fn apply_client_record(values: &mut BTreeMap<String, String>, operation: Operation, client: Option<&BinaryVersion>) {
    match operation {
        Operation::Remove => {
            values.remove(KEY_CLIENT_PROTOCOL);
            values.remove(KEY_CLIENT_BUILD);
            values.remove(KEY_CLIENT_SETUP);
            values.remove(KEY_CLIENT_ADDRESS);
        }
        Operation::Install | Operation::Update => {
            if let Some(client) = client {
                values.insert(KEY_CLIENT_PROTOCOL.to_string(), client.protocol.to_string());
                values.insert(KEY_CLIENT_BUILD.to_string(), client.build.clone());
                values.insert(KEY_CLIENT_SETUP.to_string(), CLIENT_SETUP_VERSION.to_string());
            }
        }
    }
}

/// Persists the headset address that last succeeded, or clears it on remove.
pub fn apply_client_address(values: &mut BTreeMap<String, String>, operation: Operation, address: &str) {
    if operation == Operation::Remove {
        values.remove(KEY_CLIENT_ADDRESS);
    } else if address_ok(address) {
        values.insert(KEY_CLIENT_ADDRESS.to_string(), address.trim().to_string());
    }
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

pub fn install_commands() -> Vec<Command> {
    vec![
        Command::Copy { remote_path: REMOTE_PATH.to_string(), mode: REMOTE_MODE },
        Command::CopyStatic {
            remote_path: REMOTE_LAUNCHER_PATH.to_string(),
            mode: REMOTE_MODE,
            content: LAUNCHER_SCRIPT,
        },
        Command::CopyStatic {
            remote_path: REMOTE_ICON_PATH.to_string(),
            mode: REMOTE_FILE_MODE,
            content: crate::brand::ICON_PNG,
        },
        Command::CopyStatic {
            remote_path: REMOTE_DESKTOP_PATH.to_string(),
            mode: REMOTE_FILE_MODE,
            content: DESKTOP_ENTRY,
        },
        Command::RegisterSteamShortcut {
            desktop_path: REMOTE_DESKTOP_PATH.to_string(),
            launcher_path: REMOTE_LAUNCHER_PATH.to_string(),
        },
    ]
}

pub fn remove_commands() -> Vec<Command> {
    vec![
        Command::Remove { remote_path: REMOTE_PATH.to_string() },
        Command::Remove { remote_path: REMOTE_LAUNCHER_PATH.to_string() },
        Command::Remove { remote_path: REMOTE_DESKTOP_PATH.to_string() },
        Command::Remove { remote_path: REMOTE_ICON_PATH.to_string() },
    ]
}

pub fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[redacted]")
    }
}

pub fn log_line(operation: Operation, address: &str, result: &Result<InstallOutcome, InstallError>) -> String {
    let verb = match operation {
        Operation::Install => "install",
        Operation::Update => "update",
        Operation::Remove => "remove",
    };
    match result {
        Ok(outcome) => format!(
            "headset {verb} finished for {address} (steam_shortcut={})",
            outcome.shortcut_in_steam
        ),
        Err(err) => format!("headset {verb} failed for {address} ({})", err.kind_name()),
    }
}

pub trait Transport {
    fn execute_batch(
        &mut self,
        commands: &[Command],
        address: &str,
        password: &str,
        bytes: &[u8],
    ) -> Result<InstallOutcome, InstallError>;
}

pub struct LiveTransport {
    known_hosts: PathBuf,
    policy: HostKeyPolicy,
}

impl LiveTransport {
    pub fn new(policy: HostKeyPolicy) -> Self {
        Self { known_hosts: ssh::default_known_hosts_path(), policy }
    }

    pub fn with_known_hosts(known_hosts: PathBuf, policy: HostKeyPolicy) -> Self {
        Self { known_hosts, policy }
    }
}

impl Transport for LiveTransport {
    fn execute_batch(
        &mut self,
        commands: &[Command],
        address: &str,
        password: &str,
        bytes: &[u8],
    ) -> Result<InstallOutcome, InstallError> {
        ssh::execute_batch(commands, address, password, bytes, &self.known_hosts, &self.policy)
    }
}

pub fn run_operation(
    operation: Operation,
    address: &str,
    password: &str,
    bytes: &[u8],
    pair: &PairInput,
    transport: &mut dyn Transport,
) -> Result<InstallOutcome, InstallError> {
    if !address_ok(address) {
        return Err(InstallError::Address);
    }
    if password.is_empty() {
        return Err(InstallError::Password);
    }
    let commands = match operation {
        Operation::Remove => remove_commands(),
        Operation::Install | Operation::Update => {
            if check_pair(pair) != PairCheck::Accepted || bytes.is_empty() {
                return Err(InstallError::Pair);
            }
            install_commands()
        }
    };
    transport.execute_batch(&commands, address, password, bytes)
}

pub fn run_and_wipe(
    operation: Operation,
    address: &str,
    password: &mut MemoryPassword,
    bytes: &[u8],
    pair: &PairInput,
    transport: &mut dyn Transport,
) -> Result<InstallOutcome, InstallError> {
    let mut owned = MemoryPassword::default();
    if let Some(text) = password.expose() {
        owned.set(text);
    }
    password.wipe();
    let result = match owned.expose() {
        Some(text) => run_operation(operation, address, text, bytes, pair, transport),
        None => Err(InstallError::Password),
    };
    owned.wipe();
    result
}

pub struct MemoryPassword {
    bytes: Vec<u8>,
}

impl Default for MemoryPassword {
    fn default() -> Self {
        Self { bytes: Vec::new() }
    }
}

impl MemoryPassword {
    pub fn set(&mut self, text: &str) {
        self.wipe();
        self.bytes = text.as_bytes().to_vec();
    }

    pub fn expose(&self) -> Option<&str> {
        std::str::from_utf8(&self.bytes).ok().filter(|text| !text.is_empty())
    }

    pub fn wipe(&mut self) {
        for byte in &mut self.bytes {
            *byte = 0;
        }
        self.bytes.clear();
    }
}

impl Drop for MemoryPassword {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl std::fmt::Debug for MemoryPassword {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("MemoryPassword")
    }
}

pub fn modal_required(surface: Surface, presence: ClientPresence) -> bool {
    surface == Surface::Standalone && presence != ClientPresence::Compatible
}

pub fn settings_reachable(surface: Surface, presence: ClientPresence) -> bool {
    !modal_required(surface, presence)
}

pub fn headset_file_required(surface: Surface) -> bool {
    surface == Surface::Standalone
}

pub struct StepView {
    pub index: u32,
    pub count: u32,
    pub step_label: Option<&'static str>,
    pub title: &'static str,
    pub body: String,
    pub body_is_error: bool,
    pub button: &'static str,
    pub pair_code: String,
    pub pair_hint: Option<&'static str>,
    pub field: bool,
    pub aux: Option<&'static str>,
    pub verb: Option<&'static str>,
    pub cancel: Option<&'static str>,
}

impl StepView {
    pub fn step_count(&self) -> String {
        if let Some(label) = self.step_label {
            label.to_string()
        } else {
            format!("{} of {}", self.index, self.count)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn step_view(
    step: Step,
    operation: Operation,
    presence: ClientPresence,
    candidate_count: usize,
    notice: &str,
    notice_is_error: bool,
    pending_trust: bool,
    busy: bool,
    pair_code: &str,
    shortcut_in_steam: bool,
    paired_waiting_connect: bool,
    quick_update: bool,
    dismissible: bool,
    address: &str,
) -> StepView {
    let target = if address.trim().is_empty() { "your headset" } else { address.trim() };
    let (index, step_label, title, default_body, field) = match step {
        Step::DeveloperMode => (
            1,
            None,
            "Enable developer mode",
            "On the headset, open Steam Settings, System, and turn on Enable Developer Mode.".to_string(),
            false,
        ),
        Step::HeadsetPassword => (
            2,
            None,
            "Set a headset password",
            "In Settings, scroll down to Developer, scroll to User Password, and select Set User Password.".to_string(),
            false,
        ),
        Step::ConfirmAddress => (
            3,
            quick_update.then_some(if presence == ClientPresence::Compatible {
                "Headset app"
            } else {
                "Update available"
            }),
            "Confirm the address",
            "Keep the address this PC found, or type the one on the headset.".to_string(),
            true,
        ),
        Step::TypePassword if quick_update => {
            let label = if presence == ClientPresence::Compatible { "Headset app" } else { "Update available" };
            let (title, body) = match (operation, presence) {
                (Operation::Remove, _) => (
                    "Remove headset app",
                    format!("Enter your headset password to remove Frame Desktop from {target}."),
                ),
                (_, ClientPresence::Compatible) => (
                    "Headset app",
                    format!("Up to date on {target}. Enter your password to reinstall."),
                ),
                _ => (
                    "Update headset app",
                    format!("New version ready for {target}. Enter your headset password to update."),
                ),
            };
            (4, Some(label), title, body, true)
        }
        Step::TypePassword => (
            4,
            None,
            "Headset password",
            "Used once for this step, then forgotten.".to_string(),
            true,
        ),
        Step::LaunchAndPair => {
            let body = launch_body(pair_code, shortcut_in_steam, paired_waiting_connect).to_string();
            let label = quick_update.then_some("Updated");
            (5, label, "Open on your headset", body, false)
        }
    };
    let button = if busy {
        "Working..."
    } else if step == Step::LaunchAndPair {
        "Done"
    } else if step == Step::TypePassword {
        match (operation, presence, pending_trust) {
            (Operation::Install, _, false) => "Install",
            (Operation::Update, ClientPresence::Compatible, false) => "Reinstall",
            (Operation::Update, _, false) => "Update",
            (Operation::Remove, _, false) => "Remove",
            (Operation::Install, _, true) => "Trust and install",
            (Operation::Update, ClientPresence::Compatible, true) => "Trust and reinstall",
            (Operation::Update, _, true) => "Trust and update",
            (Operation::Remove, _, true) => "Trust and remove",
        }
    } else {
        "Continue"
    };
    let aux = match step {
        Step::TypePassword => Some("Change address"),
        Step::ConfirmAddress if quick_update => Some("Setup guide"),
        _ => None,
    };
    let verb = match step {
        Step::ConfirmAddress if candidate_count > 1 => Some("Next address"),
        Step::TypePassword => Some(match operation {
            Operation::Remove => match presence {
                ClientPresence::Compatible => "Reinstall",
                ClientPresence::Mismatch => "Update",
                ClientPresence::Absent => "Install",
            },
            _ => "Remove",
        }),
        _ => None,
    };
    let cancel = if dismissible && !busy && step != Step::LaunchAndPair {
        Some("Cancel")
    } else {
        None
    };
    let busy_text = match operation {
        Operation::Install => BUSY_INSTALL,
        Operation::Update => BUSY_UPDATE,
        Operation::Remove => BUSY_REMOVE,
    };
    let (body, body_is_error) = if busy {
        (busy_text.to_string(), false)
    } else if notice.is_empty() {
        (default_body, false)
    } else {
        (notice.to_string(), notice_is_error)
    };
    let shown_code = if step == Step::LaunchAndPair { pair_code.to_string() } else { String::new() };
    let pair_hint = if !shown_code.is_empty() { Some(PAIR_HINT) } else { None };
    StepView {
        index,
        count: Step::ALL.len() as u32,
        step_label,
        title,
        body,
        body_is_error,
        button,
        pair_code: shown_code,
        pair_hint,
        field,
        aux,
        verb,
        cancel,
    }
}

fn launch_body(pair_code: &str, shortcut_in_steam: bool, paired_waiting_connect: bool) -> &'static str {
    if !pair_code.is_empty() {
        if shortcut_in_steam {
            "1. On the headset, open Library, Non-Steam, and launch Frame Desktop.\n\
             2. Select this PC on the headset.\n\
             3. Enter this code on the headset:"
        } else {
            "1. On the headset, open Steam Library, Non-Steam, or run ~/framedesktop-run.sh in Desktop Mode.\n\
             2. Select this PC on the headset.\n\
             3. Enter this code on the headset:"
        }
    } else if paired_waiting_connect {
        "Paired with your headset. Connecting to the desktop stream now..."
    } else if shortcut_in_steam {
        "1. On the headset, open Library, Non-Steam, and launch Frame Desktop.\n\
         2. It will reconnect to this PC automatically."
    } else {
        "1. On the headset, open Steam Library, Non-Steam, or run ~/framedesktop-run.sh in Desktop Mode.\n\
         2. It will reconnect to this PC automatically."
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl PxRect {
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn contains(self, inner: PxRect) -> bool {
        inner.x >= self.x && inner.y >= self.y && inner.right() <= self.right() && inner.bottom() <= self.bottom()
    }
}

pub struct ModalMetrics {
    pub margin: i32,
    pub pad: i32,
    pub gap: i32,
    pub section: i32,
    pub button_h: i32,
    pub button_pad_x: i32,
    pub button_pad_y: i32,
    pub field_h: i32,
    pub field_pad: i32,
    pub pair_code_h: i32,
    pub title_line: i32,
    pub body_line: i32,
    pub label_line: i32,
    pub title_size: i32,
    pub body_size: i32,
    pub label_size: i32,
    pub slack: i32,
}

pub fn px(dpi: u32, dp: i32) -> i32 {
    dp * dpi as i32 / 96
}

pub fn metrics(dpi: u32) -> ModalMetrics {
    ModalMetrics {
        margin: px(dpi, 16),
        pad: px(dpi, 16),
        gap: px(dpi, 8),
        section: px(dpi, 12),
        button_h: px(dpi, 40),
        button_pad_x: px(dpi, 16),
        button_pad_y: px(dpi, 8),
        field_h: px(dpi, 48),
        field_pad: px(dpi, 8),
        pair_code_h: px(dpi, 56),
        title_line: px(dpi, 28),
        body_line: px(dpi, 20),
        label_line: px(dpi, 16),
        title_size: px(dpi, 22),
        body_size: px(dpi, 14),
        label_size: px(dpi, 12),
        slack: px(dpi, 8),
    }
}

/// Top of the settings column, just under the mode card. Mirrors the host window.
pub fn mode_card_bottom(dpi: u32) -> i32 {
    let m = metrics(dpi);
    m.margin + m.pad + m.label_line + m.gap + px(dpi, 48) + m.pad
}

pub struct ModalLayout {
    pub card: PxRect,
    pub step_count: PxRect,
    pub title: PxRect,
    pub body: PxRect,
    pub pair_code: Option<PxRect>,
    pub pair_hint: Option<PxRect>,
    pub field: Option<PxRect>,
    pub field_edit: Option<PxRect>,
    pub aux: Option<PxRect>,
    pub aux_label: Option<PxRect>,
    pub verb: Option<PxRect>,
    pub verb_label: Option<PxRect>,
    pub button: PxRect,
    pub button_label: PxRect,
    pub cancel: Option<PxRect>,
    pub cancel_label: Option<PxRect>,
}

pub fn wrap_lines(text: &str, max_width: i32, measure: impl Fn(&str) -> i32) -> Vec<String> {
    let mut lines = Vec::new();
    for raw_para in text.split('\n') {
        let para = raw_para.trim();
        if para.is_empty() {
            continue;
        }
        if measure(para) <= max_width {
            lines.push(para.to_string());
            continue;
        }
        let mut line = String::new();
        for word in para.split(' ') {
            if word.is_empty() {
                continue;
            }
            if line.is_empty() {
                line = word.to_string();
                continue;
            }
            let trial = format!("{line} {word}");
            if measure(&trial) <= max_width {
                line = trial;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

pub fn layout_modal(
    scrim_w: i32,
    _scrim_h: i32,
    m: &ModalMetrics,
    view: &StepView,
    measure: &dyn Fn(&str, i32) -> i32,
) -> ModalLayout {
    let card_x = m.margin;
    let card_w = (scrim_w - 2 * m.margin).max(0);
    let inner_x = card_x + m.pad;
    let inner_w = (card_w - 2 * m.pad).max(0);
    let wrap_w = (inner_w - m.slack).max(1);
    let mut y = m.section + m.pad;

    let step_count = PxRect { x: inner_x, y, w: inner_w, h: m.label_line };
    y = step_count.bottom() + m.gap;

    let title_n = wrap_lines(view.title, wrap_w, |text| measure(text, m.title_size)).len().max(1) as i32;
    let title = PxRect { x: inner_x, y, w: inner_w, h: title_n * m.title_line };
    y = title.bottom() + m.gap;

    let body_n = wrap_lines(&view.body, wrap_w, |text| measure(text, m.body_size)).len().max(1) as i32;
    let body = PxRect { x: inner_x, y, w: inner_w, h: body_n * m.body_line };
    y = body.bottom() + m.section;

    let mut pair_code = None;
    let mut pair_hint = None;
    if !view.pair_code.is_empty() {
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.pair_code_h };
        y = rect.bottom() + m.gap;
        pair_code = Some(rect);
        if let Some(hint) = view.pair_hint {
            let hint_n = wrap_lines(hint, wrap_w, |text| measure(text, m.label_size)).len().max(1) as i32;
            let hrect = PxRect { x: inner_x, y, w: inner_w, h: hint_n * m.label_line };
            y = hrect.bottom() + m.section;
            pair_hint = Some(hrect);
        }
    }

    let mut field = None;
    let mut field_edit = None;
    if view.field {
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.field_h };
        field_edit = Some(PxRect {
            x: rect.x + m.field_pad,
            y: rect.y + m.field_pad,
            w: (rect.w - 2 * m.field_pad).max(0),
            h: (rect.h - 2 * m.field_pad).max(0),
        });
        y = rect.bottom() + m.gap;
        field = Some(rect);
    }

    let mut aux = None;
    let mut aux_label = None;
    let mut verb = None;
    let mut verb_label = None;
    match (view.aux, view.verb) {
        (Some(_), Some(_)) => {
            let left_w = (inner_w - m.gap) / 2;
            let right_w = inner_w - m.gap - left_w;
            let left_rect = PxRect { x: inner_x, y, w: left_w, h: m.button_h };
            let right_rect = PxRect { x: inner_x + left_w + m.gap, y, w: right_w, h: m.button_h };
            aux_label = Some(inset_label(left_rect, m));
            verb_label = Some(inset_label(right_rect, m));
            aux = Some(left_rect);
            verb = Some(right_rect);
            y = left_rect.bottom() + m.gap;
        }
        (Some(_), None) => {
            let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
            aux_label = Some(inset_label(rect, m));
            aux = Some(rect);
            y = rect.bottom() + m.gap;
        }
        (None, Some(_)) => {
            let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
            verb_label = Some(inset_label(rect, m));
            verb = Some(rect);
            y = rect.bottom() + m.gap;
        }
        (None, None) => {}
    }

    let button = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
    let button_label = inset_label(button, m);
    y = button.bottom();

    let mut cancel = None;
    let mut cancel_label = None;
    if view.cancel.is_some() {
        y += m.gap;
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
        cancel_label = Some(inset_label(rect, m));
        cancel = Some(rect);
        y = rect.bottom();
    }

    y += m.pad;
    let card = PxRect { x: card_x, y: m.section, w: card_w, h: y - m.section };

    ModalLayout {
        card,
        step_count,
        title,
        body,
        pair_code,
        pair_hint,
        field,
        field_edit,
        aux,
        aux_label,
        verb,
        verb_label,
        button,
        button_label,
        cancel,
        cancel_label,
    }
}

fn inset_label(button: PxRect, m: &ModalMetrics) -> PxRect {
    PxRect {
        x: button.x + m.button_pad_x,
        y: button.y + m.button_pad_y,
        w: (button.w - 2 * m.button_pad_x).max(0),
        h: (button.h - 2 * m.button_pad_y).max(0),
    }
}

/// Width and height of the overlay on the standalone window, under the mode card.
#[cfg(test)]
pub(crate) fn standalone_scrim_px(dpi: u32) -> (i32, i32) {
    let p = |dp| px(dpi, dp);
    let margin = p(16);
    let pad = p(16);
    let label = p(16);
    let gap = p(8);
    let field = p(48);
    let row = p(8);
    let section = p(12);
    let width = margin + pad + p(320) + pad + margin;
    let mode_h = pad + label + gap + field + pad;
    let mut y = margin + mode_h + section;
    let connection_h = pad + label + gap + label + row + field + pad;
    y += connection_h + section;
    let picture_h = pad + label + gap + label + gap + field + pad + row + label + gap + field;
    y += picture_h + section;
    let display_h = pad + label + gap + label + gap + field + row + field + row + label + gap + field + pad;
    y += display_h + section;
    y += pad + field + pad + section;
    let client_h = y + margin;
    (width, client_h - (margin + mode_h))
}

pub struct Session {
    pub step: Step,
    pub candidates: Vec<Candidate>,
    pub typed_address: String,
    pub password: MemoryPassword,
    pub operation: Operation,
    pub presence: ClientPresence,
    pub notice: String,
    pub notice_is_error: bool,
    pub pending_trust_fingerprint: Option<String>,
    pub shortcut_in_steam: bool,
    pub saw_pairing_required: bool,
    pub paired_waiting_connect: bool,
    pub busy: bool,
    pub finished: bool,
    pub quick_update: bool,
    pub dismissible: bool,
}

impl Session {
    pub fn start(candidates: Vec<Candidate>, presence: ClientPresence) -> Self {
        let quick_update = presence != ClientPresence::Absent;
        let operation = if quick_update { Operation::Update } else { Operation::Install };
        let typed_address = candidates.first().map(|candidate| candidate.address.clone()).unwrap_or_default();
        let step = if !quick_update {
            Step::DeveloperMode
        } else if address_ok(&typed_address) {
            Step::TypePassword
        } else {
            Step::ConfirmAddress
        };
        Self {
            step,
            candidates,
            typed_address,
            password: MemoryPassword::default(),
            operation,
            presence,
            notice: String::new(),
            notice_is_error: false,
            pending_trust_fingerprint: None,
            shortcut_in_steam: true,
            saw_pairing_required: false,
            paired_waiting_connect: false,
            busy: false,
            finished: false,
            quick_update,
            dismissible: presence == ClientPresence::Compatible,
        }
    }

    /// Starts the overlay on demand from Settings -> Headset app so users can
    /// reinstall, remove, or walk through setup again, with a Cancel button.
    pub fn start_manual(candidates: Vec<Candidate>, presence: ClientPresence) -> Self {
        let mut session = Self::start(candidates, presence);
        session.dismissible = true;
        session
    }

    pub fn view(&self, pair_code: &str) -> StepView {
        step_view(
            self.step,
            self.operation,
            self.presence,
            self.candidates.len(),
            &self.notice,
            self.notice_is_error,
            self.pending_trust_fingerprint.is_some(),
            self.busy,
            pair_code,
            self.shortcut_in_steam,
            self.paired_waiting_connect,
            self.quick_update,
            self.dismissible,
            &self.typed_address,
        )
    }

    pub fn host_key_policy(&self) -> HostKeyPolicy {
        match &self.pending_trust_fingerprint {
            Some(fp) => HostKeyPolicy::TrustNewKey { expected_fingerprint: fp.clone() },
            None => HostKeyPolicy::AcceptNew,
        }
    }

    pub fn set_address(&mut self, address: &str) {
        let trimmed = address.trim().to_string();
        if trimmed != self.typed_address {
            self.pending_trust_fingerprint = None;
            self.typed_address = trimmed;
        }
    }

    pub fn set_password(&mut self, password: &str) {
        self.password.set(password);
    }

    pub fn cycle_address(&mut self) {
        if self.candidates.is_empty() {
            return;
        }
        let next = self
            .candidates
            .iter()
            .position(|candidate| candidate.address == self.typed_address)
            .map(|index| (index + 1) % self.candidates.len())
            .unwrap_or(0);
        self.typed_address = self.candidates[next].address.clone();
        self.pending_trust_fingerprint = None;
    }

    /// Secondary navigation action: "Change address" on the password step, or
    /// "Setup guide" on the address step to walk through Steps 1-2 if needed.
    pub fn aux_action(&mut self) {
        self.notice.clear();
        self.notice_is_error = false;
        self.pending_trust_fingerprint = None;
        match self.step {
            Step::TypePassword => {
                self.step = Step::ConfirmAddress;
            }
            Step::ConfirmAddress => {
                self.quick_update = false;
                self.step = Step::DeveloperMode;
            }
            _ => {}
        }
    }

    pub fn toggle_operation(&mut self) {
        self.operation = match self.operation {
            Operation::Remove => {
                if self.presence == ClientPresence::Absent {
                    Operation::Install
                } else {
                    Operation::Update
                }
            }
            _ => Operation::Remove,
        };
    }

    /// True when the filled button should run install, update, or remove.
    /// On the final LaunchAndPair step, clicking Done marks `self.finished`.
    pub fn advance(&mut self) -> bool {
        self.notice.clear();
        self.notice_is_error = false;
        match self.step {
            Step::DeveloperMode => {
                self.step = Step::HeadsetPassword;
                false
            }
            Step::HeadsetPassword => {
                self.step = Step::ConfirmAddress;
                false
            }
            Step::ConfirmAddress => {
                if !address_ok(&self.typed_address) {
                    self.notice = NOTICE_ADDRESS.to_string();
                    self.notice_is_error = true;
                    return false;
                }
                self.step = Step::TypePassword;
                false
            }
            Step::TypePassword => {
                if self.password.expose().is_none() {
                    self.notice = NOTICE_PASSWORD.to_string();
                    self.notice_is_error = true;
                    return false;
                }
                true
            }
            Step::LaunchAndPair => {
                self.finished = true;
                false
            }
        }
    }

    /// Applies the outcome of an async SSH install, update, or remove operation.
    /// Install and Update advance to Step 5 (LaunchAndPair) so the user sees
    /// where to open the app on the headset and enter the pairing code.
    pub fn apply_result(&mut self, result: &Result<InstallOutcome, InstallError>) -> bool {
        self.busy = false;
        self.password.wipe();
        match result {
            Ok(outcome) if self.operation != Operation::Remove => {
                self.pending_trust_fingerprint = None;
                self.notice.clear();
                self.notice_is_error = false;
                self.shortcut_in_steam = outcome.shortcut_in_steam;
                self.presence = ClientPresence::Compatible;
                self.step = Step::LaunchAndPair;
                false
            }
            Ok(_) => {
                self.pending_trust_fingerprint = None;
                self.presence = ClientPresence::Absent;
                self.operation = Operation::Install;
                self.notice = NOTICE_REMOVED.to_string();
                self.notice_is_error = false;
                false
            }
            Err(err) => {
                self.notice = err.notice(self.operation);
                self.notice_is_error = true;
                self.pending_trust_fingerprint = match err {
                    InstallError::HostKeyChanged { actual, .. } => Some(actual.clone()),
                    _ => None,
                };
                false
            }
        }
    }

    /// Live poll hook while Step 5 is visible. Returns `true` once the headset
    /// has connected and the wizard can automatically close to reveal settings.
    pub fn on_connection_update(&mut self, connected: bool, pairing_required: bool) -> bool {
        if self.step != Step::LaunchAndPair {
            return false;
        }
        if pairing_required {
            self.saw_pairing_required = true;
        } else if self.saw_pairing_required {
            self.paired_waiting_connect = true;
        }
        if connected {
            self.finished = true;
            return true;
        }
        false
    }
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
struct FakeTransport {
    commands: Vec<Command>,
    script: String,
    shortcut_in_steam: bool,
}

#[cfg(test)]
impl FakeTransport {
    fn new() -> Self {
        Self { commands: Vec::new(), script: String::new(), shortcut_in_steam: true }
    }
}

#[cfg(test)]
impl Transport for FakeTransport {
    fn execute_batch(
        &mut self,
        commands: &[Command],
        address: &str,
        password: &str,
        bytes: &[u8],
    ) -> Result<InstallOutcome, InstallError> {
        for command in commands {
            let payload_len = match command {
                Command::Copy { .. } => bytes.len(),
                Command::CopyStatic { content, .. } => content.len(),
                Command::RegisterSteamShortcut { .. } | Command::Remove { .. } => 0,
            };
            let line = format!("{command:?} {address} bytes={payload_len}");
            if !password.is_empty() && line.contains(password) {
                return Err(InstallError::Password);
            }
            self.script.push_str(&line);
            self.script.push('\n');
            self.commands.push(command.clone());
        }
        Ok(InstallOutcome { shortcut_in_steam: self.shortcut_in_steam })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "fixture-secret";

    fn accepted_pair() -> PairInput {
        let protocol = framedesktop_protocol::VERSION;
        PairInput {
            host: BinaryVersion { protocol, build: HOST_BUILD.to_string() },
            client: Some(BinaryVersion { protocol, build: "arm-1".to_string() }),
            packed_client_build: "arm-1".to_string(),
        }
    }

    #[test]
    fn version_pair_is_accepted_when_protocol_and_packed_build_match() {
        let pair = accepted_pair();
        assert_eq!(check_pair(&pair), PairCheck::Accepted);
        let client = pair.client.as_ref().unwrap();
        assert_eq!(pair.host.protocol, framedesktop_protocol::VERSION);
        assert_eq!(client.protocol, pair.host.protocol);
        assert_ne!(pair.host.build, client.build);
        assert_eq!(client.build, pair.packed_client_build);
        assert_ne!(pair.host.build, "0.1.0");
    }

    #[test]
    fn version_pair_is_rejected_when_protocol_or_packed_build_differs() {
        let mut pair = accepted_pair();
        pair.client.as_mut().unwrap().protocol = pair.host.protocol.wrapping_add(1);
        assert_eq!(check_pair(&pair), PairCheck::Rejected);

        let mut pair = accepted_pair();
        pair.host.protocol = pair.host.protocol.wrapping_add(1);
        pair.client.as_mut().unwrap().protocol = pair.host.protocol;
        assert_eq!(check_pair(&pair), PairCheck::Rejected);

        let mut pair = accepted_pair();
        pair.packed_client_build = "arm-9".to_string();
        assert_eq!(check_pair(&pair), PairCheck::Rejected);

        let mut pair = accepted_pair();
        pair.client = None;
        assert_eq!(check_pair(&pair), PairCheck::Rejected);

        let mut pair = accepted_pair();
        pair.host.build = "0.1.0".to_string();
        pair.client.as_mut().unwrap().build = "0.1.0".to_string();
        pair.packed_client_build = "0.1.0".to_string();
        assert_eq!(check_pair(&pair), PairCheck::Rejected, "one cargo version does not cover both binaries");

        let mut transport = FakeTransport::new();
        let err = run_operation(Operation::Install, "frame", SECRET, b"client-bytes", &pair, &mut transport);
        assert_eq!(err, Err(InstallError::Pair));
        assert!(transport.commands.is_empty());
        let err = run_operation(Operation::Install, "frame", SECRET, b"", &accepted_pair(), &mut transport);
        assert_eq!(err, Err(InstallError::Pair));
        assert!(transport.commands.is_empty());
    }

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
    fn password_is_not_persisted() {
        let mut values = BTreeMap::new();
        values.insert("quality_preset".to_string(), "0".to_string());
        let pair = accepted_pair();
        apply_client_record(&mut values, Operation::Install, pair.client.as_ref());
        let blob = values.iter().map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("\n");
        assert!(!blob.contains(SECRET));
        assert!(!blob.to_ascii_lowercase().contains("password"));
        assert_eq!(values.get(KEY_CLIENT_BUILD).map(String::as_str), Some("arm-1"));
        assert_eq!(values.get(KEY_CLIENT_SETUP).map(String::as_str), Some(CLIENT_SETUP_VERSION));
        assert!(!KEY_CLIENT_PROTOCOL.contains("password"));
        assert!(!KEY_CLIENT_BUILD.contains("password"));

        let mut password = MemoryPassword::default();
        password.set(SECRET);
        assert_eq!(format!("{password:?}"), "MemoryPassword");
        assert!(!format!("{password:?}").contains(SECRET));

        let mut transport = FakeTransport::new();
        run_and_wipe(Operation::Install, "192.0.2.20", &mut password, b"client-bytes", &pair, &mut transport).unwrap();
        assert!(password.expose().is_none());
        assert!(!transport.script.contains(SECRET));
        assert_eq!(redact(&format!("denied {SECRET}"), SECRET), "denied [redacted]");
        let logged = log_line(Operation::Install, "192.0.2.20", &Ok(InstallOutcome { shortcut_in_steam: true }));
        assert!(!logged.contains(SECRET));
        assert!(!logged.to_ascii_lowercase().contains("password"));
        let logged_err = log_line(Operation::Install, "192.0.2.20", &Err(InstallError::AuthFailed));
        assert!(!logged_err.contains(SECRET));
        assert!(logged_err.contains("auth-failed"));
    }

    #[test]
    fn install_commands_copy_client_launcher_desktop_and_register_shortcut() {
        assert!(!LAUNCHER_SCRIPT.contains(&b'\r'), "launcher script must be LF-only");
        assert!(!DESKTOP_ENTRY.contains(&b'\r'), "desktop entry must be LF-only");
        let commands = install_commands();
        assert_eq!(commands.len(), 5);
        assert_eq!(commands[0], Command::Copy { remote_path: REMOTE_PATH.to_string(), mode: 0o755 });
        assert_eq!(
            commands[1],
            Command::CopyStatic {
                remote_path: REMOTE_LAUNCHER_PATH.to_string(),
                mode: 0o755,
                content: LAUNCHER_SCRIPT,
            }
        );
        assert_eq!(
            commands[2],
            Command::CopyStatic {
                remote_path: REMOTE_ICON_PATH.to_string(),
                mode: 0o644,
                content: crate::brand::ICON_PNG,
            }
        );
        assert_eq!(
            commands[3],
            Command::CopyStatic {
                remote_path: REMOTE_DESKTOP_PATH.to_string(),
                mode: 0o644,
                content: DESKTOP_ENTRY,
            }
        );
        assert_eq!(
            commands[4],
            Command::RegisterSteamShortcut {
                desktop_path: REMOTE_DESKTOP_PATH.to_string(),
                launcher_path: REMOTE_LAUNCHER_PATH.to_string(),
            }
        );
        let shell = ssh::build_install_command(REMOTE_PATH, 0o755, 1234);
        assert!(shell.contains("chmod 755"));
        assert!(shell.contains(REMOTE_PATH));
    }

    #[test]
    fn remove_deletes_the_headset_files() {
        let commands = remove_commands();
        assert_eq!(commands.len(), 4);
        assert_eq!(commands[0], Command::Remove { remote_path: REMOTE_PATH.to_string() });
        assert_eq!(commands[1], Command::Remove { remote_path: REMOTE_LAUNCHER_PATH.to_string() });
        assert_eq!(commands[2], Command::Remove { remote_path: REMOTE_DESKTOP_PATH.to_string() });
        assert_eq!(commands[3], Command::Remove { remote_path: REMOTE_ICON_PATH.to_string() });
        let shell = ssh::build_remove_command(REMOTE_PATH);
        assert!(shell.contains("rm -f"));
        assert!(shell.contains(REMOTE_PATH));

        let mut bad = accepted_pair();
        bad.client = None;
        let mut transport = FakeTransport::new();
        run_operation(Operation::Remove, "frame", SECRET, b"", &bad, &mut transport).unwrap();
        assert_eq!(transport.commands, remove_commands());

        let mut values = BTreeMap::new();
        values.insert(KEY_CLIENT_BUILD.to_string(), "arm-1".to_string());
        values.insert(KEY_CLIENT_PROTOCOL.to_string(), "3".to_string());
        values.insert(KEY_CLIENT_SETUP.to_string(), CLIENT_SETUP_VERSION.to_string());
        apply_client_record(&mut values, Operation::Remove, None);
        assert!(values.get(KEY_CLIENT_BUILD).is_none());
        assert!(values.get(KEY_CLIENT_PROTOCOL).is_none());
        assert!(values.get(KEY_CLIENT_SETUP).is_none());
        assert!(!format!("{values:?}").contains(SECRET));
    }

    #[test]
    fn fake_transport_records_the_install_commands() {
        let pair = accepted_pair();
        let mut password = MemoryPassword::default();
        password.set(SECRET);
        let mut transport = FakeTransport::new();
        let bytes = b"not-a-real-client";
        run_and_wipe(Operation::Update, "192.0.2.20", &mut password, bytes, &pair, &mut transport).unwrap();
        assert_eq!(transport.commands, install_commands());
        assert!(transport.script.contains("bytes=17"));
        assert!(!transport.script.contains(SECRET));
        assert!(password.expose().is_none());
    }

    #[test]
    fn session_tracks_host_key_trust_and_advances_to_launch_and_pair_step() {
        let mut session = Session::start(
            vec![
                Candidate { address: "10.35.78.1".to_string(), source: Source::DongleSubnet },
                Candidate { address: "frame".to_string(), source: Source::Hostname },
            ],
            ClientPresence::Absent,
        );
        session.step = Step::TypePassword;
        assert_eq!(session.host_key_policy(), HostKeyPolicy::AcceptNew);

        let hk_err = InstallError::HostKeyChanged {
            host: "10.35.78.1".to_string(),
            expected: "SHA256:oldkey1234567890".to_string(),
            actual: "SHA256:qVyDqo6Xp8APU0vs8kYOwQQWEiQ2uww3izHQpjkxEy0".to_string(),
        };
        assert!(!session.apply_result(&Err(hk_err)));
        assert!(session.notice_is_error);
        assert_eq!(
            session.host_key_policy(),
            HostKeyPolicy::TrustNewKey {
                expected_fingerprint: "SHA256:qVyDqo6Xp8APU0vs8kYOwQQWEiQ2uww3izHQpjkxEy0".to_string(),
            }
        );
        let view = session.view("");
        assert_eq!(view.button, "Trust and install");
        assert!(view.body_is_error);

        // Changing the address clears pending trust.
        session.set_address("frame");
        assert_eq!(session.host_key_policy(), HostKeyPolicy::AcceptNew);

        // Auth failure after trusting clears pending trust too.
        session.pending_trust_fingerprint = Some("SHA256:abc".to_string());
        assert!(!session.apply_result(&Err(InstallError::AuthFailed)));
        assert_eq!(session.host_key_policy(), HostKeyPolicy::AcceptNew);
        assert_eq!(session.notice, NOTICE_AUTH_FAILED);

        // Success moves into Step 5 (LaunchAndPair) instead of abruptly closing.
        assert!(!session.apply_result(&Ok(InstallOutcome { shortcut_in_steam: true })));
        assert_eq!(session.step, Step::LaunchAndPair);
        assert!(!session.finished);
        assert!(!session.notice_is_error);
        assert_eq!(session.presence, ClientPresence::Compatible);
        let launch_view = session.view("482915");
        assert_eq!(launch_view.index, 5);
        assert_eq!(launch_view.count, 5);
        assert_eq!(launch_view.pair_code, "482915");
        assert_eq!(launch_view.button, "Done");
        assert!(launch_view.body.contains("Non-Steam"));
        assert!(launch_view.body.contains("Frame Desktop"));

        // Pairing completing transitions status; headset connecting auto-finishes.
        assert!(!session.on_connection_update(false, true));
        assert!(!session.paired_waiting_connect);
        assert!(!session.on_connection_update(false, false));
        assert!(session.paired_waiting_connect);
        assert!(session.on_connection_update(true, false));
        assert!(session.finished);
    }

    #[test]
    fn returning_users_jump_directly_to_one_step_update_with_escape_hatches() {
        let candidates = merge_saved_address(
            vec![
                Candidate { address: "10.35.78.1".to_string(), source: Source::DongleSubnet },
                Candidate { address: "frame".to_string(), source: Source::Hostname },
            ],
            Some("192.168.1.42"),
        );
        assert_eq!(candidates[0].address, "192.168.1.42");
        assert_eq!(candidates[1].address, "10.35.78.1");

        // Mismatch with a known address skips Steps 1-3 and lands directly on the Update password card.
        let mut session = Session::start(candidates.clone(), ClientPresence::Mismatch);
        assert_eq!(session.step, Step::TypePassword);
        assert!(session.quick_update);
        assert!(!session.dismissible);
        assert_eq!(session.operation, Operation::Update);
        let view = session.view("");
        assert_eq!(view.step_count(), "Update available");
        assert_eq!(view.title, "Update headset app");
        assert_eq!(view.button, "Update");
        assert_eq!(view.aux, Some("Change address"));
        assert_eq!(view.verb, Some("Remove"));
        assert_eq!(view.cancel, None);
        assert!(view.body.contains("192.168.1.42"));

        // Clicking "Change address" moves to ConfirmAddress with a "Setup guide" escape hatch.
        session.aux_action();
        assert_eq!(session.step, Step::ConfirmAddress);
        let addr_view = session.view("");
        assert_eq!(addr_view.aux, Some("Setup guide"));
        assert_eq!(addr_view.verb, Some("Next address"));

        // Clicking "Setup guide" drops back to Step 1 of the full guided walkthrough.
        session.aux_action();
        assert_eq!(session.step, Step::DeveloperMode);
        assert!(!session.quick_update);
        assert_eq!(session.view("").step_count(), "1 of 5");

        // Manual open from Settings when already Compatible starts on Reinstall with Cancel.
        let mut manual = Session::start_manual(candidates, ClientPresence::Compatible);
        assert_eq!(manual.step, Step::TypePassword);
        assert!(manual.quick_update);
        assert!(manual.dismissible);
        let manual_view = manual.view("");
        assert_eq!(manual_view.step_count(), "Headset app");
        assert_eq!(manual_view.button, "Reinstall");
        assert_eq!(manual_view.verb, Some("Remove"));
        assert_eq!(manual_view.cancel, Some("Cancel"));
        manual.toggle_operation();
        assert_eq!(manual.operation, Operation::Remove);
        assert_eq!(manual.view("").button, "Remove");
        assert_eq!(manual.view("").verb, Some("Reinstall"));
    }

    #[test]
    fn standalone_without_a_client_requires_the_modal_before_settings() {
        assert!(modal_required(Surface::Standalone, ClientPresence::Absent));
        assert!(!settings_reachable(Surface::Standalone, ClientPresence::Absent));
        assert!(modal_required(Surface::Standalone, ClientPresence::Mismatch));
        assert!(!settings_reachable(Surface::Standalone, ClientPresence::Mismatch));
        assert!(!modal_required(Surface::Standalone, ClientPresence::Compatible));
        assert!(settings_reachable(Surface::Standalone, ClientPresence::Compatible));
        assert!(headset_file_required(Surface::Standalone));

        let pair = accepted_pair();
        assert_eq!(presence_of(None, None, &pair), ClientPresence::Absent);
        assert_eq!(presence_of(Some("2"), Some("arm-1"), &pair), ClientPresence::Mismatch);
        assert_eq!(presence_of(Some("3"), Some("arm-9"), &pair), ClientPresence::Mismatch);
        let protocol = framedesktop_protocol::VERSION.to_string();
        assert_eq!(presence_of(Some(&protocol), Some("arm-1"), &pair), ClientPresence::Compatible);
        // Binary-only legacy install without setup version triggers Update.
        assert_eq!(
            presence_of_record(Some(&protocol), Some("arm-1"), None, &pair),
            ClientPresence::Mismatch
        );
        assert_eq!(
            presence_of_record(Some(&protocol), Some("arm-1"), Some(CLIENT_SETUP_VERSION), &pair),
            ClientPresence::Compatible
        );
    }

    #[test]
    fn steamvr_mode_has_no_install_modal() {
        for presence in [ClientPresence::Absent, ClientPresence::Mismatch, ClientPresence::Compatible] {
            assert!(!modal_required(Surface::SteamVr, presence));
            assert!(settings_reachable(Surface::SteamVr, presence));
        }
        assert!(!headset_file_required(Surface::SteamVr));
    }

    #[test]
    fn button_label_and_step_text_do_not_clip() {
        let face = crate::font::regular();
        let measure = |text: &str, size: i32| face.width(text, size as f32);
        let host_key_notice = InstallError::HostKeyChanged {
            host: "10.35.78.1".to_string(),
            expected: "SHA256:old".to_string(),
            actual: "SHA256:qVyDqo6Xp8APU0vs8kYOwQQWEiQ2uww3izHQpjkxEy0".to_string(),
        }
        .notice(Operation::Install);
        let notices: Vec<&str> = vec![
            "",
            NOTICE_ADDRESS,
            NOTICE_PASSWORD,
            NOTICE_PAIR,
            NOTICE_UNREACHABLE,
            NOTICE_REFUSED,
            NOTICE_AUTH_FAILED,
            NOTICE_COPY,
            NOTICE_REMOVE,
            NOTICE_TRANSPORT,
            NOTICE_REMOVED,
            host_key_notice.as_str(),
        ];
        for dpi in [96u32, 120, 144, 192] {
            let m = metrics(dpi);
            let (scrim_w, scrim_h) = standalone_scrim_px(dpi);
            assert!(m.pad > 0 && m.button_pad_x > 0 && m.button_pad_y > 0);
            assert!(m.button_h - 2 * m.button_pad_y >= m.body_line);
            for step in Step::ALL {
                for operation in [Operation::Install, Operation::Update, Operation::Remove] {
                    for presence in [ClientPresence::Absent, ClientPresence::Mismatch, ClientPresence::Compatible] {
                        for candidates in [0usize, 1, 2] {
                            for busy in [false, true] {
                                for pending_trust in [false, true] {
                                    for (pair_code, shortcut_in_steam, paired_waiting) in [
                                        ("", true, false),
                                        ("482915", true, false),
                                        ("482915", false, false),
                                        ("", false, false),
                                        ("", true, true),
                                    ] {
                                        for quick_update in [false, true] {
                                            for dismissible in [false, true] {
                                                for notice in &notices {
                                                    let view = step_view(
                                                        step,
                                                        operation,
                                                        presence,
                                                        candidates,
                                                        notice,
                                                        !notice.is_empty(),
                                                        pending_trust,
                                                        busy,
                                                        pair_code,
                                                        shortcut_in_steam,
                                                        paired_waiting,
                                                        quick_update,
                                                        dismissible,
                                                        "10.35.78.1",
                                                    );
                                                    let layout = layout_modal(scrim_w, scrim_h, &m, &view, &measure);
                                                    assert!(
                                                        layout.card.bottom() <= scrim_h,
                                                        "card spills at {dpi} dpi: {} / {}",
                                                        view.title,
                                                        view.body
                                                    );
                                                    assert!(layout.card.right() <= scrim_w);
                                                    assert!(layout.card.contains(layout.step_count));
                                                    assert!(layout.card.contains(layout.title));
                                                    assert!(layout.card.contains(layout.body));
                                                    assert!(layout.card.contains(layout.button));
                                                    assert!(layout.step_count.x >= layout.card.x + m.pad);
                                                    assert!(layout.title.x >= layout.card.x + m.pad);
                                                    assert!(layout.title.right() <= layout.card.right() - m.pad);
                                                    assert!(layout.body.right() <= layout.card.right() - m.pad);
                                                    assert!(layout.button.contains(layout.button_label));
                                                    assert!(layout.button_label.x >= layout.button.x + m.button_pad_x);
                                                    assert!(layout.button_label.right() <= layout.button.right() - m.button_pad_x);
                                                    assert!(layout.button_label.y >= layout.button.y + m.button_pad_y);
                                                    assert!(layout.button_label.bottom() <= layout.button.bottom() - m.button_pad_y);
                                                    assert!(layout.button_label.h >= m.body_line);
                                                    if let Some(code_rect) = layout.pair_code {
                                                        assert!(layout.card.contains(code_rect));
                                                    }
                                                    if let Some(hint_rect) = layout.pair_hint {
                                                        assert!(layout.card.contains(hint_rect));
                                                        let hint = view.pair_hint.unwrap();
                                                        assert!(!hint.contains('\u{2014}') && !hint.contains('\u{2013}'));
                                                        for line in wrap_lines(hint, (hint_rect.w - m.slack).max(1), |text| {
                                                            measure(text, m.label_size)
                                                        }) {
                                                            assert!(measure(&line, m.label_size) <= hint_rect.w, "{line}");
                                                        }
                                                    }
                                                    if let (Some(field), Some(edit)) = (layout.field, layout.field_edit) {
                                                        assert!(layout.card.contains(field));
                                                        assert!(field.contains(edit));
                                                        assert!(edit.x >= field.x + m.field_pad);
                                                        assert!(edit.right() <= field.right() - m.field_pad);
                                                    }
                                                    if let (Some(aux), Some(label)) = (layout.aux, layout.aux_label) {
                                                        assert!(layout.card.contains(aux));
                                                        assert!(aux.contains(label));
                                                        assert!(label.x >= aux.x + m.button_pad_x);
                                                        assert!(label.right() <= aux.right() - m.button_pad_x);
                                                    }
                                                    if let (Some(verb), Some(label)) = (layout.verb, layout.verb_label) {
                                                        assert!(layout.card.contains(verb));
                                                        assert!(verb.contains(label));
                                                        assert!(label.x >= verb.x + m.button_pad_x);
                                                        assert!(label.right() <= verb.right() - m.button_pad_x);
                                                    }
                                                    if let (Some(cancel), Some(label)) = (layout.cancel, layout.cancel_label) {
                                                        assert!(layout.card.contains(cancel));
                                                        assert!(cancel.contains(label));
                                                        assert!(label.x >= cancel.x + m.button_pad_x);
                                                        assert!(label.right() <= cancel.right() - m.button_pad_x);
                                                    }
                                                    let wrap_w = (layout.title.w - m.slack).max(1);
                                                    for line in wrap_lines(view.title, wrap_w, |text| measure(text, m.title_size)) {
                                                        assert!(measure(&line, m.title_size) <= layout.title.w, "{line}");
                                                    }
                                                    for line in wrap_lines(&view.body, (layout.body.w - m.slack).max(1), |text| {
                                                        measure(text, m.body_size)
                                                    }) {
                                                        assert!(measure(&line, m.body_size) <= layout.body.w, "{line}");
                                                    }
                                                    for line in wrap_lines(&view.step_count(), (layout.step_count.w - m.slack).max(1), |text| {
                                                        measure(text, m.label_size)
                                                    }) {
                                                        assert!(measure(&line, m.label_size) <= layout.step_count.w, "{line}");
                                                    }
                                                    assert!(measure(view.button, m.body_size) <= layout.button_label.w, "{}", view.button);
                                                    if let Some(aux) = view.aux {
                                                        assert!(measure(aux, m.body_size) <= layout.aux_label.unwrap().w, "{aux}");
                                                    }
                                                    if let Some(verb) = view.verb {
                                                        assert!(measure(verb, m.body_size) <= layout.verb_label.unwrap().w, "{verb}");
                                                    }
                                                    if let Some(cancel) = view.cancel {
                                                        assert!(measure(cancel, m.body_size) <= layout.cancel_label.unwrap().w, "{cancel}");
                                                    }
                                                    for text in [view.title, view.body.as_str(), view.button, view.step_count().as_str()] {
                                                        assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'), "{text}");
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
