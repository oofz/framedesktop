//! Standalone headset installer inside the Windows host.
//!
//! SteamVR never shows it and never needs a file on the headset. Standalone
//! shows one step at a time until the ARM64 client at
//! `/home/steamos/framedesktop-client` matches this build, or the person removes it.
//!
//! Connects over pure-Rust SSH (`headsetinstall::ssh`) with app-scoped host
//! keys in `%APPDATA%\FrameDesktop\known_hosts`. The password stays in memory
//! for that one operation and is never written to settings, logs, or files.

mod discover;
mod layout;
mod session;
pub mod ssh;
mod view;

use std::collections::BTreeMap;
use std::path::PathBuf;

pub use discover::{
    address_ok, local_candidates, merge_saved_address, Candidate, Source,
};
pub use layout::{
    layout_modal, metrics, mode_card_bottom, wrap_lines, ModalLayout, PxRect,
};
pub use session::Session;
pub use ssh::HostKeyPolicy;
pub use view::{modal_required, step_view, StepView};
#[cfg(test)]
pub use view::{headset_file_required, settings_reachable};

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

#[cfg(test)]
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

    #[cfg(test)]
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
}
