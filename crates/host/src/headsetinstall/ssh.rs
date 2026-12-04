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

mod commands;
mod hostkey;
mod target;
#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind};
use tokio::net::TcpStream;

use super::{Command, InstallError, InstallOutcome};
use commands::{append_capped, command_spec, parse_shortcut_in_steam, sanitize_output};
pub use hostkey::{default_known_hosts_path, short_fingerprint, HostKeyPolicy};
use hostkey::{verify_or_store_host_key, HostKeyDecision};
pub use target::parse_target;
use target::{sort_socket_addrs, SshTarget, DEFAULT_USER};
#[cfg(test)]
pub use commands::{
    build_install_command, build_register_shortcut_command, build_remove_command, percent_encode_path,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const EXEC_TIMEOUT: Duration = Duration::from_secs(90);
const UPLOAD_CHUNK_BYTES: usize = 32 * 1024;
const OUTPUT_CAP_BYTES: usize = 4096;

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
                if let InstallError::HostKeyChanged {
                    host,
                    expected,
                    actual,
                } = &err
                {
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
        crate::devlog::error(format!(
            "ssh dns lookup returned no addresses for {}",
            target.display
        ));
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

async fn authenticate_in_memory(
    session: &mut client::Handle<ClientHandler>,
    target: &SshTarget,
    user: &str,
    password: &str,
) -> Result<(), InstallError> {
    crate::devlog::action(format!(
        "ssh auth: trying password for {user}@{}",
        target.display
    ));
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
        AuthResult::Failure {
            remaining_methods,
            partial_success,
        } => {
            let methods: Vec<&'static str> = remaining_methods.iter().map(<&str>::from).collect();
            crate::devlog::action(format!(
                "ssh auth: password rejected (partial={partial_success}, remaining=[{}])",
                methods.join(", ")
            ));
            if !remaining_methods.contains(&MethodKind::KeyboardInteractive) {
                crate::devlog::error(format!(
                    "ssh auth: authentication failed for {user}@{}",
                    target.display
                ));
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
            KeyboardInteractiveAuthResponse::Failure {
                remaining_methods, ..
            } => {
                let methods: Vec<&'static str> =
                    remaining_methods.iter().map(<&str>::from).collect();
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
                    crate::devlog::error(
                        "ssh auth: keyboard-interactive re-prompted after password",
                    );
                    return Err(InstallError::AuthFailed);
                };
                response = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    session.authenticate_keyboard_interactive_respond(answers),
                )
                .await
                .map_err(|_| InstallError::Transport)?
                .map_err(|err| {
                    crate::devlog::error(format!(
                        "ssh auth: keyboard-interactive respond error: {err}"
                    ));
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
                return Err(format!(
                    "write failed at {sent}/{} bytes: {err}",
                    payload.len()
                ));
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
                ChannelMsg::ExitSignal {
                    signal_name,
                    error_message,
                    ..
                } => {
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
        match tokio::time::timeout(EXEC_TIMEOUT, async { tokio::join!(write_fut, read_fut) }).await
        {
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
