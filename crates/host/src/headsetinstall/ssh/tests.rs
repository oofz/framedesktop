use super::*;
use std::borrow::Cow;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};

use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::PrivateKey;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Response, Server as _, Session};
use russh::{Channel, ChannelId, MethodSet};
use tokio::net::TcpListener;

use crate::headsetinstall::{
    run_and_wipe, BinaryVersion, LiveTransport, MemoryPassword, Operation, PairInput, HOST_BUILD,
    REMOTE_PATH,
};

#[derive(Clone, Copy)]
enum ServerAuthMode {
    Password,
    KeyboardInteractiveOnly,
}

#[derive(Default)]
struct RecordedExec {
    commands: Vec<String>,
    payloads: Vec<Vec<u8>>,
    auth_attempts: AtomicUsize,
}

struct MockServer {
    expected_user: String,
    expected_password: String,
    auth_mode: ServerAuthMode,
    exit_status: u32,
    stderr_reply: String,
    recorded: Arc<Mutex<RecordedExec>>,
}

struct MockConn {
    expected_user: String,
    expected_password: String,
    auth_mode: ServerAuthMode,
    exit_status: u32,
    stderr_reply: String,
    recorded: Arc<Mutex<RecordedExec>>,
    active_cmd: Option<String>,
    stdin_buf: Vec<u8>,
}

impl server::Server for MockServer {
    type Handler = MockConn;

    fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> MockConn {
        MockConn {
            expected_user: self.expected_user.clone(),
            expected_password: self.expected_password.clone(),
            auth_mode: self.auth_mode,
            exit_status: self.exit_status,
            stderr_reply: self.stderr_reply.clone(),
            recorded: Arc::clone(&self.recorded),
            active_cmd: None,
            stdin_buf: Vec::new(),
        }
    }
}

impl server::Handler for MockConn {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.recorded
            .lock()
            .unwrap()
            .auth_attempts
            .fetch_add(1, Ordering::SeqCst);
        match self.auth_mode {
            ServerAuthMode::Password => {
                if user == self.expected_user && password == self.expected_password {
                    Ok(Auth::Accept)
                } else {
                    Ok(Auth::Reject {
                        proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                        partial_success: false,
                    })
                }
            }
            ServerAuthMode::KeyboardInteractiveOnly => Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: false,
            }),
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        self.recorded
            .lock()
            .unwrap()
            .auth_attempts
            .fetch_add(1, Ordering::SeqCst);
        if user != self.expected_user {
            return Ok(Auth::reject());
        }
        match response {
            None => Ok(Auth::Partial {
                name: Cow::Borrowed("SteamOS"),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Borrowed("Password: "), false)]),
            }),
            Some(mut resp) => {
                let answer = resp
                    .next()
                    .and_then(|bytes| String::from_utf8(bytes.to_vec()).ok())
                    .unwrap_or_default();
                if answer == self.expected_password {
                    Ok(Auth::Accept)
                } else {
                    Ok(Auth::reject())
                }
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data).into_owned();
        self.active_cmd = Some(cmd.clone());
        self.stdin_buf.clear();
        session.channel_success(channel)?;
        // Commands that don't read stdin (like `rm -f`) can complete on EOF.
        Ok(())
    }

    async fn data(
        &mut self,
        _channel: ChannelId,
        data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.stdin_buf.extend_from_slice(data);
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = self.active_cmd.take();
        if let Some(cmd) = &cmd {
            let mut rec = self.recorded.lock().unwrap();
            rec.commands.push(cmd.clone());
            rec.payloads.push(std::mem::take(&mut self.stdin_buf));
        }
        if cmd.as_deref().is_some_and(|c| c.contains("addnonsteamgame")) && self.exit_status == 0 {
            session.data(channel, b"shortcut=added-cli\n".to_vec())?;
        }
        if !self.stderr_reply.is_empty() {
            session.extended_data(channel, 1, self.stderr_reply.as_bytes().to_vec())?;
        }
        session.exit_status_request(channel, self.exit_status)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }
}

struct TestServerHandle {
    addr: String,
    fingerprint: String,
    recorded: Arc<Mutex<RecordedExec>>,
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for TestServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn test_host_key(seed_byte: u8) -> PrivateKey {
    let kp = Ed25519Keypair::from_seed(&[seed_byte; 32]);
    PrivateKey::from(kp)
}

fn spawn_mock_ssh_server(
    seed_byte: u8,
    password: &str,
    auth_mode: ServerAuthMode,
    exit_status: u32,
    stderr_reply: &str,
) -> TestServerHandle {
    let key = test_host_key(seed_byte);
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let recorded = Arc::new(Mutex::new(RecordedExec::default()));
    let rec_clone = Arc::clone(&recorded);
    let password = password.to_string();
    let stderr_reply = stderr_reply.to_string();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<SocketAddr>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let local_addr = listener.local_addr().unwrap();
            let _ = ready_tx.send(local_addr);

            let mut config = server::Config::default();
            config.keys.push(key);
            config.auth_rejection_time = Duration::from_millis(5);
            config.auth_rejection_time_initial = Some(Duration::from_millis(5));
            config.methods = match auth_mode {
                ServerAuthMode::Password => MethodSet::from(&[MethodKind::Password][..]),
                ServerAuthMode::KeyboardInteractiveOnly => {
                    MethodSet::from(&[MethodKind::KeyboardInteractive][..])
                }
            };

            let mut server = MockServer {
                expected_user: DEFAULT_USER.to_string(),
                expected_password: password,
                auth_mode,
                exit_status,
                stderr_reply,
                recorded: rec_clone,
            };
            let running = server.run_on_socket(Arc::new(config), &listener);
            let handle = running.handle();
            tokio::spawn(async move {
                let _ = stop_rx.await;
                handle.shutdown("test done".into());
            });
            let _ = running.await;
        });
    });

    let local_addr = ready_rx.recv().unwrap();
    TestServerHandle {
        addr: local_addr.to_string(),
        fingerprint,
        recorded,
        stop_tx: Some(stop_tx),
        thread: Some(thread),
    }
}

fn temp_known_hosts(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fd-ssh-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("known_hosts")
}

fn test_pair() -> PairInput {
    let protocol = framedesktop_protocol::VERSION;
    PairInput {
        host: BinaryVersion {
            protocol,
            build: HOST_BUILD.to_string(),
        },
        client: Some(BinaryVersion {
            protocol,
            build: "arm-test".to_string(),
        }),
        packed_client_build: "arm-test".to_string(),
    }
}

#[test]
fn parse_target_accepts_hosts_ips_and_ports_and_rejects_bad_input() {
    let t = parse_target("frame").unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.key_host.as_str()),
        ("frame", 22, "frame")
    );

    let t = parse_target("10.35.78.1").unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.key_host.as_str()),
        ("10.35.78.1", 22, "10.35.78.1")
    );

    let t = parse_target("127.0.0.1:2222").unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.key_host.as_str()),
        ("127.0.0.1", 2222, "[127.0.0.1]:2222")
    );

    let t = parse_target("[::1]:2222").unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.key_host.as_str()),
        ("::1", 2222, "[::1]:2222")
    );

    let t = parse_target("::1").unwrap();
    assert_eq!(
        (t.host.as_str(), t.port, t.key_host.as_str()),
        ("::1", 22, "::1")
    );

    for bad in [
        "",
        "   ",
        "-oProxyCommand=x",
        "frame-",
        "frame.",
        "a..b",
        "frame:0",
        "frame:99999",
        "frame;rm -rf /",
        "[::1",
    ] {
        assert!(parse_target(bad).is_none(), "expected rejection for {bad:?}");
    }
}

#[test]
fn sort_socket_addrs_puts_ipv4_ahead_of_link_local_ipv6() {
    let addrs = vec![
        SocketAddr::new(IpAddr::V6("fe80::1".parse().unwrap()), 22),
        SocketAddr::new(IpAddr::V6("fd00::1".parse().unwrap()), 22),
        SocketAddr::new(IpAddr::V4("10.35.78.1".parse().unwrap()), 22),
    ];
    let sorted = sort_socket_addrs(addrs);
    assert_eq!(sorted[0].ip().to_string(), "10.35.78.1");
    assert_eq!(sorted[1].ip().to_string(), "fd00::1");
    assert_eq!(sorted[2].ip().to_string(), "fe80::1");
}

#[test]
fn install_command_is_atomic_verified_and_executable() {
    let cmd = build_install_command(REMOTE_PATH, 0o755, 4_007_664);
    assert!(cmd.contains("mkdir -p '/home/steamos'"));
    assert!(cmd.contains("trap 'rm -f \"$tmp\"' EXIT"));
    assert!(cmd.contains("cat > \"$tmp\""));
    assert!(cmd.contains("-eq 4007664"));
    assert!(cmd.contains("chmod 755 \"$tmp\""));
    assert!(cmd.contains("mv -f \"$tmp\" '/home/steamos/framedesktop-client'"));

    assert_eq!(
        percent_encode_path("/home/steamos/.local/share/applications/framedesktop.desktop"),
        "%2Fhome%2Fsteamos%2F.local%2Fshare%2Fapplications%2Fframedesktop.desktop"
    );
    let reg = build_register_shortcut_command(
        crate::headsetinstall::REMOTE_DESKTOP_PATH,
        crate::headsetinstall::REMOTE_LAUNCHER_PATH,
    );
    assert!(reg.contains(
        "steam://addnonsteamgame/%2Fhome%2Fsteamos%2F.local%2Fshare%2Fapplications%2Fframedesktop.desktop"
    ));
    assert!(reg.contains("/tmp/addnonsteamgamefile"));
    assert!(reg.contains("steam -ifrunning"));
    assert!(parse_shortcut_in_steam("shortcut=exists\n"));
    assert!(parse_shortcut_in_steam("shortcut=added-cli"));
    assert!(parse_shortcut_in_steam("shortcut=added-pipe"));
    assert!(!parse_shortcut_in_steam("shortcut=steam-not-running"));
    assert!(!parse_shortcut_in_steam("shortcut=unconfirmed"));
}

#[test]
fn pure_rust_ssh_tofu_install_uploads_exact_bytes_and_saves_known_host() {
    let kh = temp_known_hosts("tofu");
    let secret = "frame-test-pass-99";
    let server = spawn_mock_ssh_server(1, secret, ServerAuthMode::Password, 0, "");
    // Payload larger than multiple 32 KiB chunks to exercise SSH windowing/streaming.
    let payload: Vec<u8> = (0..180_000usize)
        .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
        .collect();

    let mut password = MemoryPassword::default();
    password.set(secret);
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    let outcome = run_and_wipe(
        Operation::Install,
        &server.addr,
        &mut password,
        &payload,
        &test_pair(),
        &mut transport,
    )
    .unwrap();
    assert!(
        outcome.shortcut_in_steam,
        "mock server reported shortcut=added-cli"
    );

    assert!(
        password.expose().is_none(),
        "password must be wiped after operation"
    );
    {
        let rec = server.recorded.lock().unwrap();
        // All 5 install steps run over a SINGLE SSH session (1 password auth).
        assert_eq!(rec.auth_attempts.load(Ordering::SeqCst), 1);
        assert_eq!(rec.commands.len(), 5);
        assert!(rec.commands[0].contains(REMOTE_PATH));
        assert!(rec.commands[0].contains(&payload.len().to_string()));
        assert_eq!(rec.payloads[0], payload);
        assert!(rec.commands[1].contains(crate::headsetinstall::REMOTE_LAUNCHER_PATH));
        assert_eq!(rec.payloads[1], crate::headsetinstall::LAUNCHER_SCRIPT);
        assert!(rec.commands[2].contains(crate::headsetinstall::REMOTE_ICON_PATH));
        assert_eq!(rec.payloads[2], crate::brand::ICON_PNG);
        assert!(rec.commands[3].contains(crate::headsetinstall::REMOTE_DESKTOP_PATH));
        assert_eq!(rec.payloads[3], crate::headsetinstall::DESKTOP_ENTRY);
        assert!(rec.commands[4].contains("addnonsteamgame"));
    }

    let kh_text = std::fs::read_to_string(&kh).unwrap();
    assert!(kh_text.contains(&format!("[{}]:", "127.0.0.1")));
    assert!(
        !kh_text.contains(secret),
        "known_hosts must never contain password"
    );

    // Second connection with matching key must succeed without rewriting mismatch.
    let mut password2 = MemoryPassword::default();
    password2.set(secret);
    let mut transport2 = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    run_and_wipe(
        Operation::Update,
        &server.addr,
        &mut password2,
        b"v2-client",
        &test_pair(),
        &mut transport2,
    )
    .unwrap();
    assert_eq!(server.recorded.lock().unwrap().payloads[5], b"v2-client");

    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}

#[test]
fn host_key_mismatch_aborts_before_sending_password_and_trust_new_replaces_safely() {
    let kh = temp_known_hosts("mismatch");
    let secret = "never-send-on-mismatch";
    let server_new = spawn_mock_ssh_server(2, secret, ServerAuthMode::Password, 0, "");

    // Pre-seed known_hosts with a DIFFERENT key (seed 1) for this exact host:port.
    let target = parse_target(&server_new.addr).unwrap();
    let old_pub = test_host_key(1).public_key().clone();
    let old_fp = old_pub.fingerprint(HashAlg::Sha256).to_string();
    verify_or_store_host_key(&kh, &target.key_host, &old_pub, &HostKeyPolicy::AcceptNew).unwrap();

    // Attempt 1: AcceptNew must reject with HostKeyChanged BEFORE auth_password is ever called!
    let mut pw = MemoryPassword::default();
    pw.set(secret);
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    let err = run_and_wipe(
        Operation::Install,
        &server_new.addr,
        &mut pw,
        b"abc",
        &test_pair(),
        &mut transport,
    )
    .unwrap_err();
    assert_eq!(
        err,
        InstallError::HostKeyChanged {
            host: target.key_host.clone(),
            expected: old_fp,
            actual: server_new.fingerprint.clone(),
        }
    );
    assert_eq!(
        server_new
            .recorded
            .lock()
            .unwrap()
            .auth_attempts
            .load(Ordering::SeqCst),
        0,
        "password must NEVER be sent to a host whose key changed"
    );

    // Attempt 2: TrustNewKey with a WRONG expected fingerprint must ALSO reject (TOCTOU guard).
    let mut pw_toctou = MemoryPassword::default();
    pw_toctou.set(secret);
    let mut transport_toctou = LiveTransport::with_known_hosts(
        kh.clone(),
        HostKeyPolicy::TrustNewKey {
            expected_fingerprint: "SHA256:wrongfingerprint".to_string(),
        },
    );
    let err_toctou = run_and_wipe(
        Operation::Install,
        &server_new.addr,
        &mut pw_toctou,
        b"abc",
        &test_pair(),
        &mut transport_toctou,
    )
    .unwrap_err();
    assert!(matches!(err_toctou, InstallError::HostKeyChanged { .. }));
    assert_eq!(
        server_new
            .recorded
            .lock()
            .unwrap()
            .auth_attempts
            .load(Ordering::SeqCst),
        0
    );

    // Attempt 3: TrustNewKey with the exact presented fingerprint replaces known_hosts and succeeds!
    let mut pw_ok = MemoryPassword::default();
    pw_ok.set(secret);
    let mut transport_ok = LiveTransport::with_known_hosts(
        kh.clone(),
        HostKeyPolicy::TrustNewKey {
            expected_fingerprint: server_new.fingerprint.clone(),
        },
    );
    run_and_wipe(
        Operation::Install,
        &server_new.addr,
        &mut pw_ok,
        b"new-headset-ok",
        &test_pair(),
        &mut transport_ok,
    )
    .unwrap();
    assert_eq!(
        server_new.recorded.lock().unwrap().payloads[0],
        b"new-headset-ok"
    );

    // Attempt 4: Subsequent AcceptNew succeeds against the updated known_hosts.
    let mut pw_after = MemoryPassword::default();
    pw_after.set(secret);
    let mut transport_after = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    run_and_wipe(
        Operation::Install,
        &server_new.addr,
        &mut pw_after,
        b"after",
        &test_pair(),
        &mut transport_after,
    )
    .unwrap();

    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}

#[test]
fn wrong_password_returns_auth_failed() {
    let kh = temp_known_hosts("badpw");
    let server = spawn_mock_ssh_server(3, "right-password", ServerAuthMode::Password, 0, "");
    let mut pw = MemoryPassword::default();
    pw.set("wrong-password");
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    let err = run_and_wipe(
        Operation::Install,
        &server.addr,
        &mut pw,
        b"data",
        &test_pair(),
        &mut transport,
    )
    .unwrap_err();
    assert_eq!(err, InstallError::AuthFailed);
    assert!(pw.expose().is_none());
    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}

#[test]
fn keyboard_interactive_fallback_and_remove_work() {
    let kh = temp_known_hosts("kbdi");
    let secret = "kbdi-pass-42";
    let server = spawn_mock_ssh_server(4, secret, ServerAuthMode::KeyboardInteractiveOnly, 0, "");

    let mut pw = MemoryPassword::default();
    pw.set(secret);
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    run_and_wipe(
        Operation::Remove,
        &server.addr,
        &mut pw,
        b"",
        &test_pair(),
        &mut transport,
    )
    .unwrap();

    let rec = server.recorded.lock().unwrap();
    assert_eq!(rec.commands.len(), 4);
    assert_eq!(rec.commands[0], build_remove_command(REMOTE_PATH));
    assert_eq!(
        rec.commands[1],
        build_remove_command(crate::headsetinstall::REMOTE_LAUNCHER_PATH)
    );
    assert_eq!(
        rec.commands[2],
        build_remove_command(crate::headsetinstall::REMOTE_DESKTOP_PATH)
    );
    assert_eq!(
        rec.commands[3],
        build_remove_command(crate::headsetinstall::REMOTE_ICON_PATH)
    );
    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}

#[test]
fn remote_nonzero_exit_returns_remote_failed_and_redacts_secret() {
    let kh = temp_known_hosts("remoteerr");
    let secret = "super-secret-token";
    let server = spawn_mock_ssh_server(
        5,
        secret,
        ServerAuthMode::Password,
        1,
        &format!("no space left on device ({secret})"),
    );

    assert!(!sanitize_output(format!("err {secret}").as_bytes(), secret).contains(secret));

    let mut pw = MemoryPassword::default();
    pw.set(secret);
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    let err = run_and_wipe(
        Operation::Install,
        &server.addr,
        &mut pw,
        b"bytes",
        &test_pair(),
        &mut transport,
    )
    .unwrap_err();
    assert_eq!(err, InstallError::RemoteFailed);
    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}

#[test]
fn refused_port_returns_refused() {
    let kh = temp_known_hosts("refused");
    // Bind and immediately drop a loopback TCP listener to get an unused port that actively refuses.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_addr = listener.local_addr().unwrap().to_string();
    drop(listener);

    let mut pw = MemoryPassword::default();
    pw.set("pass");
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    let err = run_and_wipe(
        Operation::Install,
        &closed_addr,
        &mut pw,
        b"bytes",
        &test_pair(),
        &mut transport,
    )
    .unwrap_err();
    assert_eq!(err, InstallError::Refused);
    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}

#[test]
fn debug_log_records_ssh_trace_without_leaking_password() {
    let kh = temp_known_hosts("debuglog");
    let log_path = kh.parent().unwrap().join("debug.log");
    let secret = "UltraSecretSshPass_987654";
    let server = spawn_mock_ssh_server(6, secret, ServerAuthMode::Password, 0, "");

    crate::devlog::init(&log_path);
    let mut pw = MemoryPassword::default();
    pw.set(secret);
    let mut transport = LiveTransport::with_known_hosts(kh.clone(), HostKeyPolicy::AcceptNew);
    run_and_wipe(
        Operation::Install,
        &server.addr,
        &mut pw,
        b"debug-log-test",
        &test_pair(),
        &mut transport,
    )
    .unwrap();
    crate::devlog::close_for_test();

    let log_text = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        log_text.contains("ssh install:"),
        "missing install start line:\n{log_text}"
    );
    assert!(
        log_text.contains("ssh connect:"),
        "missing connect line:\n{log_text}"
    );
    assert!(
        log_text.contains("ssh hostkey:"),
        "missing hostkey line:\n{log_text}"
    );
    assert!(
        log_text.contains("ssh auth: password accepted"),
        "missing auth line:\n{log_text}"
    );
    assert!(
        log_text.contains("ssh exec: install finished"),
        "missing exec finish line:\n{log_text}"
    );
    assert!(!log_text.contains(secret), "debug log leaked password!");

    let _ = std::fs::remove_dir_all(kh.parent().unwrap());
}
