//! Standalone headset installer inside the Windows host.
//!
//! SteamVR never shows it and never needs a file on the headset. Standalone
//! shows one step at a time until the ARM64 client at
//! `/home/steamos/framedesktop-client` matches this build, or the person removes it.
//!
//! The password stays in memory for that one operation. It is not written to
//! settings, the log, or a file.

use std::collections::BTreeMap;
use std::path::PathBuf;

pub const REMOTE_PATH: &str = "/home/steamos/framedesktop-client";
pub const REMOTE_MODE: u32 = 0o755;
pub const HOST_BUILD: &str = "win-1";
pub const KEY_CLIENT_PROTOCOL: &str = "headset_client_protocol";
pub const KEY_CLIENT_BUILD: &str = "headset_client_build";

pub const NOTICE_ADDRESS: &str = "Enter the headset address.";
pub const NOTICE_PASSWORD: &str = "Enter the password for this operation.";
pub const NOTICE_PAIR: &str = "This Windows build and the headset client are not a pair.";
pub const NOTICE_COPY: &str = "Could not copy the headset client.";
pub const NOTICE_REMOVE: &str = "Could not remove the headset client.";
pub const NOTICE_REMOVED: &str = "The headset client was removed.";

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
}

impl Step {
    pub const ALL: [Step; 4] = [Self::DeveloperMode, Self::HeadsetPassword, Self::ConfirmAddress, Self::TypePassword];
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
    Remove { remote_path: String },
    Chmod { remote_path: String, mode: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallError {
    Address,
    Password,
    Pair,
    Transport,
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

pub fn version_lines(pair: &PairInput) -> [String; 2] {
    let host = format!("Windows host, protocol {}, {}", pair.host.protocol, pair.host.build);
    let client = match &pair.client {
        Some(client) => format!("Headset client, protocol {}, {}", client.protocol, client.build),
        None => "Headset client is not in this build".to_string(),
    };
    [host, client]
}

pub fn presence_of(protocol: Option<&str>, build: Option<&str>, pair: &PairInput) -> ClientPresence {
    let client = pair.client.as_ref().filter(|_| check_pair(pair) == PairCheck::Accepted);
    match (protocol, build, client) {
        (Some(protocol), Some(build), Some(client)) if protocol == client.protocol.to_string() && build == client.build => {
            ClientPresence::Compatible
        }
        (None, None, _) => ClientPresence::Absent,
        _ => ClientPresence::Mismatch,
    }
}

pub fn apply_client_record(values: &mut BTreeMap<String, String>, operation: Operation, client: Option<&BinaryVersion>) {
    match operation {
        Operation::Remove => {
            values.remove(KEY_CLIENT_PROTOCOL);
            values.remove(KEY_CLIENT_BUILD);
        }
        Operation::Install | Operation::Update => {
            if let Some(client) = client {
                values.insert(KEY_CLIENT_PROTOCOL.to_string(), client.protocol.to_string());
                values.insert(KEY_CLIENT_BUILD.to_string(), client.build.clone());
            }
        }
    }
}

/// USB wireless dongle descriptions. The PC's own Wi-Fi is not a headset.
pub fn is_frame_dongle(description: &str) -> bool {
    let text = description.to_ascii_lowercase();
    if text.contains("bluetooth") || text.contains("wi-fi") || text.contains("wifi") || text.contains("wireless lan") {
        return false;
    }
    text.contains("ndis")
        || text.contains("rndis")
        || text.contains("steam frame")
        || text.contains("frame wireless")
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
    !address.is_empty()
        && address.len() <= 253
        && !address.starts_with('-')
        && !address.ends_with('-')
        && !address.ends_with('.')
        && !address.contains("..")
        && address.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

pub fn install_commands() -> Vec<Command> {
    vec![
        Command::Copy { remote_path: REMOTE_PATH.to_string(), mode: REMOTE_MODE },
        Command::Chmod { remote_path: REMOTE_PATH.to_string(), mode: REMOTE_MODE },
    ]
}

pub fn remove_commands() -> Vec<Command> {
    vec![Command::Remove { remote_path: REMOTE_PATH.to_string() }]
}

pub fn plan_argv(command: &Command, address: &str, local: &str) -> Vec<String> {
    match command {
        Command::Copy { remote_path, .. } => {
            let mut args = vec!["scp".to_string()];
            args.extend(scp_args(local, address, remote_path));
            args
        }
        Command::Chmod { remote_path, mode } => {
            let mode = format!("{mode:o}");
            let mut args = vec!["ssh".to_string()];
            args.extend(ssh_args(address, &["chmod", &mode, remote_path]));
            args
        }
        Command::Remove { remote_path } => {
            let mut args = vec!["ssh".to_string()];
            args.extend(ssh_args(address, &["rm", "-f", remote_path]));
            args
        }
    }
}

fn option_args() -> Vec<String> {
    let pairs = [
        ("StrictHostKeyChecking", "accept-new"),
        ("PreferredAuthentications", "password"),
        ("PubkeyAuthentication", "no"),
        ("NumberOfPasswordPrompts", "1"),
        ("ConnectTimeout", "8"),
    ];
    let mut args = Vec::new();
    for (key, value) in pairs {
        args.push("-o".into());
        args.push(format!("{key}={value}"));
    }
    args
}

fn scp_args(local: &str, address: &str, remote: &str) -> Vec<String> {
    let mut args = option_args();
    args.push(local.to_string());
    args.push(format!("steamos@{address}:{remote}"));
    args
}

fn ssh_args(address: &str, remote: &[&str]) -> Vec<String> {
    let mut args = option_args();
    args.push(format!("steamos@{address}"));
    args.extend(remote.iter().map(|part| (*part).to_string()));
    args
}

/// Environment for one ssh child. The password is not one of these values.
pub fn askpass_env(exe: &str, handle: isize) -> [(&'static str, String); 4] {
    [
        ("SSH_ASKPASS", exe.to_string()),
        ("SSH_ASKPASS_REQUIRE", "force".to_string()),
        ("DISPLAY", "1".to_string()),
        ("FD_ASKPASS_FD", handle.to_string()),
    ]
}

pub fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[redacted]")
    }
}

pub fn log_line(operation: Operation, address: &str, ok: bool) -> String {
    let verb = match operation {
        Operation::Install => "install",
        Operation::Update => "update",
        Operation::Remove => "remove",
    };
    if ok {
        format!("headset {verb} finished for {address}")
    } else {
        format!("headset {verb} failed for {address}")
    }
}

pub trait Transport {
    fn execute(&mut self, command: &Command, address: &str, password: &str, bytes: &[u8]) -> Result<(), InstallError>;
}

pub struct LiveTransport;

impl Transport for LiveTransport {
    fn execute(&mut self, command: &Command, address: &str, password: &str, bytes: &[u8]) -> Result<(), InstallError> {
        execute_live(command, address, password, bytes)
    }
}

pub fn run_operation(
    operation: Operation,
    address: &str,
    password: &str,
    bytes: &[u8],
    pair: &PairInput,
    transport: &mut dyn Transport,
) -> Result<(), InstallError> {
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
    for command in &commands {
        let payload = if matches!(command, Command::Copy { .. }) { bytes } else { &[] };
        transport.execute(command, address, password, payload)?;
    }
    Ok(())
}

pub fn run_and_wipe(
    operation: Operation,
    address: &str,
    password: &mut MemoryPassword,
    bytes: &[u8],
    pair: &PairInput,
    transport: &mut dyn Transport,
) -> Result<(), InstallError> {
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

/// Reads the one-shot pipe and writes it to stdout, then exits.
/// A normal launch does not set `FD_ASKPASS_FD` and is left alone.
pub fn serve_askpass() -> bool {
    let Ok(fd) = std::env::var("FD_ASKPASS_FD") else {
        return false;
    };
    let Ok(handle) = fd.parse::<isize>() else {
        std::process::exit(1);
    };
    if handle == 0 {
        std::process::exit(1);
    }
    let mut buf = Vec::new();
    unsafe {
        let mut chunk = [0u8; 64];
        loop {
            let mut read = 0u32;
            let ok = ReadFile(handle, chunk.as_mut_ptr(), chunk.len() as u32, &mut read, std::ptr::null_mut());
            if ok == 0 || read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read as usize]);
            if buf.len() > 4096 {
                break;
            }
        }
        for byte in &mut chunk {
            *byte = 0;
        }
        CloseHandle(handle);
    }
    if !buf.ends_with(b"\n") {
        buf.push(b'\n');
    }
    let _ = std::io::Write::write_all(&mut std::io::stdout(), &buf);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    for byte in &mut buf {
        *byte = 0;
    }
    std::process::exit(0);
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
    pub title: &'static str,
    pub body: String,
    pub button: &'static str,
    pub versions: [String; 2],
    pub field: bool,
    pub verb: Option<&'static str>,
}

impl StepView {
    pub fn step_count(&self) -> String {
        format!("{} of {}", self.index, self.count)
    }
}

pub fn step_view(
    step: Step,
    operation: Operation,
    presence: ClientPresence,
    candidate_count: usize,
    pair: &PairInput,
    notice: &str,
    busy: bool,
) -> StepView {
    let (index, title, body, field) = match step {
        Step::DeveloperMode => (1, "Enable developer mode", "Steam Settings, System, Enable Developer Mode.", false),
        Step::HeadsetPassword => (
            2,
            "Set a headset password",
            "In the headset, open Settings, scroll down to Developer, scroll to User Password, and select Set User Password.",
            false,
        ),
        Step::ConfirmAddress => (3, "Confirm the address", "Keep the address this PC found, or type the one on the headset.", true),
        Step::TypePassword => (4, "Password for this copy", "Used for this operation, then forgotten.", true),
    };
    let button = if busy {
        "Working"
    } else if step == Step::TypePassword {
        match operation {
            Operation::Install => "Install",
            Operation::Update => "Update",
            Operation::Remove => "Remove",
        }
    } else {
        "Continue"
    };
    let verb = match step {
        Step::ConfirmAddress if candidate_count > 1 => Some("Next address"),
        Step::TypePassword => Some(match operation {
            Operation::Remove => match presence {
                ClientPresence::Mismatch => "Update",
                _ => "Install",
            },
            _ => "Remove",
        }),
        _ => None,
    };
    StepView {
        index,
        count: 4,
        title,
        body: if notice.is_empty() { body.to_string() } else { notice.to_string() },
        button,
        versions: version_lines(pair),
        field,
        verb,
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
    pub versions: PxRect,
    pub field: Option<PxRect>,
    pub field_edit: Option<PxRect>,
    pub verb: Option<PxRect>,
    pub verb_label: Option<PxRect>,
    pub button: PxRect,
    pub button_label: PxRect,
}

pub fn wrap_lines(text: &str, max_width: i32, measure: impl Fn(&str) -> i32) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if measure(text) <= max_width {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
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
    y = body.bottom() + m.gap;

    let mut version_h = 0;
    for line in &view.versions {
        version_h += wrap_lines(line, wrap_w, |text| measure(text, m.body_size)).len().max(1) as i32 * m.body_line;
    }
    let versions = PxRect { x: inner_x, y, w: inner_w, h: version_h.max(m.body_line) };
    y = versions.bottom() + m.gap;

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

    let mut verb = None;
    let mut verb_label = None;
    if view.verb.is_some() {
        let rect = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
        verb_label = Some(inset_label(rect, m));
        y = rect.bottom() + m.gap;
        verb = Some(rect);
    }

    let button = PxRect { x: inner_x, y, w: inner_w, h: m.button_h };
    let button_label = inset_label(button, m);
    y = button.bottom() + m.pad;
    let card = PxRect { x: card_x, y: m.section, w: card_w, h: y - m.section };

    ModalLayout { card, step_count, title, body, versions, field, field_edit, verb, verb_label, button, button_label }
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
    pub busy: bool,
    pub finished: bool,
}

impl Session {
    pub fn start(candidates: Vec<Candidate>, presence: ClientPresence) -> Self {
        let operation = if presence == ClientPresence::Mismatch { Operation::Update } else { Operation::Install };
        let typed_address = candidates.first().map(|candidate| candidate.address.clone()).unwrap_or_default();
        Self {
            step: Step::DeveloperMode,
            candidates,
            typed_address,
            password: MemoryPassword::default(),
            operation,
            presence,
            notice: String::new(),
            busy: false,
            finished: false,
        }
    }

    pub fn view(&self, pair: &PairInput) -> StepView {
        step_view(self.step, self.operation, self.presence, self.candidates.len(), pair, &self.notice, self.busy)
    }

    pub fn set_address(&mut self, address: &str) {
        self.typed_address = address.trim().to_string();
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
    }

    pub fn toggle_operation(&mut self) {
        self.operation = match self.operation {
            Operation::Remove => {
                if self.presence == ClientPresence::Mismatch {
                    Operation::Update
                } else {
                    Operation::Install
                }
            }
            _ => Operation::Remove,
        };
    }

    /// True when the filled button should run install, update, or remove.
    pub fn advance(&mut self) -> bool {
        self.notice.clear();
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
                    return false;
                }
                self.step = Step::TypePassword;
                false
            }
            Step::TypePassword => {
                if self.password.expose().is_none() {
                    self.notice = NOTICE_PASSWORD.to_string();
                    return false;
                }
                true
            }
        }
    }
}

fn execute_live(command: &Command, address: &str, password: &str, bytes: &[u8]) -> Result<(), InstallError> {
    if !address_ok(address) {
        return Err(InstallError::Address);
    }
    if matches!(command, Command::Copy { .. }) && bytes.is_empty() {
        return Err(InstallError::Pair);
    }
    let temp = if matches!(command, Command::Copy { .. }) { Some(write_temp(bytes)?) } else { None };
    let local = temp.as_ref().map(|file| file.0.to_string_lossy().into_owned()).unwrap_or_default();
    let argv = plan_argv(command, address, &local);
    if !password.is_empty() && argv.iter().any(|arg| arg == password) {
        return Err(InstallError::Password);
    }
    let ask = AskPass::open(password)?;
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    ask.apply(&mut cmd);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::piped());
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000);
    let spawn = cmd.spawn();
    drop(ask);
    let child = spawn.map_err(|_| InstallError::Transport)?;
    let output = child.wait_with_output().map_err(|_| InstallError::Transport)?;
    if !output.status.success() {
        log_failure(&String::from_utf8_lossy(&output.stderr), password);
        return Err(InstallError::Transport);
    }
    Ok(())
}

fn log_failure(stderr: &str, secret: &str) {
    let redacted = redact(stderr, secret);
    if !secret.is_empty() && redacted.contains(secret) {
        return;
    }
    let line: String = redacted.chars().filter(|c| *c != '\r').take(240).collect();
    crate::devlog::error(format!("headset client operation failed: {line}"));
}

struct TempCopy(PathBuf);

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn write_temp(bytes: &[u8]) -> Result<TempCopy, InstallError> {
    let path = std::env::temp_dir().join(format!("fd-client-{}", std::process::id()));
    std::fs::write(&path, bytes).map_err(|_| InstallError::Transport)?;
    Ok(TempCopy(path))
}

struct AskPass {
    read: isize,
}

impl AskPass {
    fn open(password: &str) -> Result<Self, InstallError> {
        let mut read = 0isize;
        let mut write = 0isize;
        let attrs = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor: std::ptr::null_mut(),
            inherit: 1,
        };
        if unsafe { CreatePipe(&mut read, &mut write, &attrs, 0) } == 0 {
            return Err(InstallError::Transport);
        }
        unsafe { SetHandleInformation(write, 1, 0) };
        let mut payload = password.as_bytes().to_vec();
        if !payload.ends_with(b"\n") {
            payload.push(b'\n');
        }
        let expected = payload.len();
        let mut written = 0u32;
        let ok = unsafe { WriteFile(write, payload.as_ptr(), payload.len() as u32, &mut written, std::ptr::null_mut()) };
        unsafe { CloseHandle(write) };
        for byte in &mut payload {
            *byte = 0;
        }
        if ok == 0 || written as usize != expected {
            unsafe { CloseHandle(read) };
            return Err(InstallError::Transport);
        }
        Ok(Self { read })
    }

    fn apply(&self, cmd: &mut std::process::Command) {
        let exe = std::env::current_exe().map(|path| path.display().to_string()).unwrap_or_default();
        for (key, value) in askpass_env(&exe, self.read) {
            cmd.env(key, value);
        }
    }
}

impl Drop for AskPass {
    fn drop(&mut self) {
        if self.read != 0 {
            unsafe { CloseHandle(self.read) };
            self.read = 0;
        }
    }
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut core::ffi::c_void,
    inherit: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreatePipe(read: *mut isize, write: *mut isize, attrs: *const SecurityAttributes, size: u32) -> i32;
    fn SetHandleInformation(handle: isize, mask: u32, flags: u32) -> i32;
    fn WriteFile(handle: isize, buffer: *const u8, len: u32, written: *mut u32, overlapped: *mut core::ffi::c_void) -> i32;
    fn ReadFile(handle: isize, buffer: *mut u8, len: u32, read: *mut u32, overlapped: *mut core::ffi::c_void) -> i32;
    fn CloseHandle(handle: isize) -> i32;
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
            if let Some(adapter) = adapter_from(&cstr_i8(&info.description), &cstr_i8(&info.ip_address_list.ip_address), &cstr_i8(&info.ip_address_list.ip_mask))
            {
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
}

#[cfg(test)]
impl Transport for FakeTransport {
    fn execute(&mut self, command: &Command, address: &str, password: &str, bytes: &[u8]) -> Result<(), InstallError> {
        let line = format!("{command:?} {address} bytes={}", bytes.len());
        if !password.is_empty() && line.contains(password) {
            return Err(InstallError::Password);
        }
        self.script.push_str(&line);
        self.script.push('\n');
        self.commands.push(command.clone());
        Ok(())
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

    fn wide_pair() -> PairInput {
        let protocol = framedesktop_protocol::VERSION;
        PairInput {
            host: BinaryVersion { protocol, build: HOST_BUILD.to_string() },
            client: Some(BinaryVersion { protocol, build: "arm-0123abcd".to_string() }),
            packed_client_build: "arm-0123abcd".to_string(),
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

        let mut transport = FakeTransport { commands: Vec::new(), script: String::new() };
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

        assert!(is_frame_dongle("Remote NDIS based Internet Sharing Device"));
        assert!(is_frame_dongle("RNDIS"));
        assert!(!is_frame_dongle("Intel(R) Wi-Fi 6 AX201"));
        assert!(!is_frame_dongle("Realtek Gaming GbE Family Controller"));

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
        assert!(!KEY_CLIENT_PROTOCOL.contains("password"));
        assert!(!KEY_CLIENT_BUILD.contains("password"));

        let mut password = MemoryPassword::default();
        password.set(SECRET);
        assert_eq!(format!("{password:?}"), "MemoryPassword");
        assert!(!format!("{password:?}").contains(SECRET));

        let mut transport = FakeTransport { commands: Vec::new(), script: String::new() };
        run_and_wipe(Operation::Install, "192.0.2.20", &mut password, b"client-bytes", &pair, &mut transport).unwrap();
        assert!(password.expose().is_none());
        assert!(!transport.script.contains(SECRET));
        assert_eq!(redact(&format!("denied {SECRET}"), SECRET), "denied [redacted]");
        let logged = log_line(Operation::Install, "192.0.2.20", true);
        assert!(!logged.contains(SECRET));
        assert!(!logged.to_ascii_lowercase().contains("password"));

        for command in install_commands().iter().chain(remove_commands().iter()) {
            let argv = plan_argv(command, "192.0.2.20", "client.bin");
            assert!(argv.iter().all(|arg| !arg.contains(SECRET)));
            assert!(argv.iter().all(|arg| !arg.to_ascii_lowercase().contains("askpass")));
        }
        for (_key, value) in askpass_env("FrameDesktop.exe", 42) {
            assert!(!value.contains(SECRET));
        }
        assert!(std::env::var("FD_ASKPASS_FD").is_err());
        assert!(!serve_askpass());
    }

    #[test]
    fn install_commands_copy_to_the_headset_path_and_chmod() {
        let commands = install_commands();
        assert_eq!(
            commands,
            vec![
                Command::Copy { remote_path: REMOTE_PATH.to_string(), mode: 0o755 },
                Command::Chmod { remote_path: REMOTE_PATH.to_string(), mode: 0o755 },
            ]
        );
        let copy = plan_argv(&commands[0], "192.0.2.20", "client.bin");
        assert_eq!(copy[0], "scp");
        assert!(copy.iter().any(|arg| arg == "steamos@192.0.2.20:/home/steamos/framedesktop-client"));
        let chmod = plan_argv(&commands[1], "192.0.2.20", "");
        assert_eq!(chmod[0], "ssh");
        assert!(chmod.iter().any(|arg| arg == "chmod"));
        assert!(chmod.iter().any(|arg| arg == "755"));
        assert!(chmod.iter().any(|arg| arg == REMOTE_PATH));
    }

    #[test]
    fn remove_deletes_the_headset_path() {
        let commands = remove_commands();
        assert_eq!(commands, vec![Command::Remove { remote_path: REMOTE_PATH.to_string() }]);
        let argv = plan_argv(&commands[0], "frame", "");
        assert_eq!(argv[0], "ssh");
        assert!(argv.iter().any(|arg| arg == "rm"));
        assert!(argv.iter().any(|arg| arg == "-f"));
        assert!(argv.iter().any(|arg| arg == REMOTE_PATH));

        let mut bad = accepted_pair();
        bad.client = None;
        let mut transport = FakeTransport { commands: Vec::new(), script: String::new() };
        run_operation(Operation::Remove, "frame", SECRET, b"", &bad, &mut transport).unwrap();
        assert_eq!(transport.commands, remove_commands());

        let mut values = BTreeMap::new();
        values.insert(KEY_CLIENT_BUILD.to_string(), "arm-1".to_string());
        values.insert(KEY_CLIENT_PROTOCOL.to_string(), "3".to_string());
        apply_client_record(&mut values, Operation::Remove, None);
        assert!(values.get(KEY_CLIENT_BUILD).is_none());
        assert!(values.get(KEY_CLIENT_PROTOCOL).is_none());
        assert!(!format!("{values:?}").contains(SECRET));
    }

    #[test]
    fn fake_transport_records_the_install_commands() {
        let pair = accepted_pair();
        let mut password = MemoryPassword::default();
        password.set(SECRET);
        let mut transport = FakeTransport { commands: Vec::new(), script: String::new() };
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
        let notices = ["", NOTICE_ADDRESS, NOTICE_PASSWORD, NOTICE_PAIR, NOTICE_COPY, NOTICE_REMOVE, NOTICE_REMOVED];
        let pairs = [accepted_pair(), wide_pair(), this_pair()];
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
                                for notice in notices {
                                    for pair in &pairs {
                                        let view = step_view(step, operation, presence, candidates, pair, notice, busy);
                                        let layout = layout_modal(scrim_w, scrim_h, &m, &view, &measure);
                                        assert!(layout.card.bottom() <= scrim_h, "card spills at {dpi} dpi: {}", view.title);
                                        assert!(layout.card.right() <= scrim_w);
                                        assert!(layout.card.contains(layout.step_count));
                                        assert!(layout.card.contains(layout.title));
                                        assert!(layout.card.contains(layout.body));
                                        assert!(layout.card.contains(layout.versions));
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
                                        if let (Some(field), Some(edit)) = (layout.field, layout.field_edit) {
                                            assert!(layout.card.contains(field));
                                            assert!(field.contains(edit));
                                            assert!(edit.x >= field.x + m.field_pad);
                                            assert!(edit.right() <= field.right() - m.field_pad);
                                        }
                                        if let (Some(verb), Some(label)) = (layout.verb, layout.verb_label) {
                                            assert!(layout.card.contains(verb));
                                            assert!(verb.contains(label));
                                            assert!(label.x >= verb.x + m.button_pad_x);
                                            assert!(label.right() <= verb.right() - m.button_pad_x);
                                        }
                                        let wrap_w = (layout.title.w - m.slack).max(1);
                                        for line in wrap_lines(view.title, wrap_w, |text| measure(text, m.title_size)) {
                                            assert!(measure(&line, m.title_size) <= layout.title.w, "{line}");
                                        }
                                        for line in wrap_lines(&view.body, (layout.body.w - m.slack).max(1), |text| measure(text, m.body_size)) {
                                            assert!(measure(&line, m.body_size) <= layout.body.w, "{line}");
                                        }
                                        for line in wrap_lines(&view.step_count(), (layout.step_count.w - m.slack).max(1), |text| measure(text, m.label_size))
                                        {
                                            assert!(measure(&line, m.label_size) <= layout.step_count.w, "{line}");
                                        }
                                        assert!(measure(view.button, m.body_size) <= layout.button_label.w, "{}", view.button);
                                        if let Some(verb) = view.verb {
                                            assert!(measure(verb, m.body_size) <= layout.verb_label.unwrap().w, "{verb}");
                                        }
                                        for text in [view.title, view.body.as_str(), view.button, view.step_count().as_str()] {
                                            assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'), "{text}");
                                        }
                                        for line in &view.versions {
                                            assert!(!line.contains('\u{2014}') && !line.contains('\u{2013}'));
                                            for wrapped in wrap_lines(line, (layout.versions.w - m.slack).max(1), |text| measure(text, m.body_size)) {
                                                assert!(measure(&wrapped, m.body_size) <= layout.versions.w, "{wrapped}");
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
