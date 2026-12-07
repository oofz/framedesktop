//! TCP control channel on the same port as the UDP stream (S3), plus the
//! discovery beacon and the pairing endpoint (W3). TCP work stays off the
//! video thread. Messages are `key=value;key=value` text inside sealed
//! control frames; pairing runs before a secret exists and uses plaintext
//! lines carrying the pairing exchange, which protects itself.
//!
//! Contract (Section 3 owns this shape; Section 1 published the packet and
//! framing types): commands are `cmd=caps|set_monitor|set_quality|
//! launch_steamvr|key_text|key_chord|audio_route|stats|show_stats|ping`,
//! replies are `cmd=monitors|stats|cursor_shape|codec|recovery`. The `stats` reply
//! leads with `game=0|1` (fullscreen game in front); clients that do not
//! know the key ignore it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use framedesktop_protocol::{
    control_get, hex_bytes, open_control, pair_host_finish, pair_start_host, unhex_bytes,
    write_control, Packet, SessionKeys, DIR_CLIENT, DIR_HOST,
};

use crate::settings::Settings;

pub struct ControlHub {
    pub long_term: Mutex<[u8; 32]>,
    pub session: Mutex<Option<SessionKeys>>,
    pub want_key: Arc<AtomicBool>,
    pair_code: Mutex<Option<PairWindow>>,
    pub settings: Mutex<Settings>,
    /// SteamVR switching machine (V1); the host is authoritative for it.
    pub vr: Mutex<crate::vr::VrMachine>,
}

struct PairWindow {
    code: String,
    expires: Instant,
    attempts: u32,
    locked_until: Option<Instant>,
}

impl ControlHub {
    pub fn new(long_term: [u8; 32], want_key: Arc<AtomicBool>, settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            long_term: Mutex::new(long_term),
            session: Mutex::new(None),
            want_key,
            pair_code: Mutex::new(None),
            settings: Mutex::new(settings),
            vr: Mutex::new(crate::vr::VrMachine::new()),
        })
    }

    /// Open a two-minute pairing window with a fresh 6-digit code (W3).
    /// Returns `None` if the OS RNG fails: a failed draw must never open a
    /// window with the all-zero code `000000`.
    pub fn open_pairing(&self) -> Option<String> {
        let mut bytes = [0u8; 4];
        if !crate::rng::os_random(&mut bytes) {
            crate::devlog::error("pairing code draw failed; window not opened");
            return None;
        }
        let code = format!("{:06}", u32::from_le_bytes(bytes) % 1_000_000);
        *self.pair_code.lock().unwrap() = Some(PairWindow {
            code: code.clone(),
            expires: Instant::now() + Duration::from_secs(120),
            attempts: 0,
            locked_until: None,
        });
        crate::devlog::action("pairing window opened");
        Some(code)
    }

    /// A fresh client HELLO completes a VR return (no re-pairing, V1).
    pub fn note_client_hello(&self) {
        let mut machine = self.vr.lock().unwrap();
        let before = machine.state;
        machine.on_client_hello();
        if machine.state != before && machine.state == crate::vr::VrState::Desktop {
            crate::state::STEAMVR_ACTIVE.store(false, Ordering::Relaxed);
            crate::devlog::action("vr return complete, desktop active");
        }
    }

    pub fn pairing_code(&self) -> Option<String> {
        let guard = self.pair_code.lock().unwrap();
        let window = guard.as_ref()?;
        if window.expires > Instant::now() {
            Some(window.code.clone())
        } else {
            None
        }
    }
}

/// Poll the VR server process and drive the switching machine (V1).
/// The client HELLO remains the authoritative return signal; the process
/// state only moves Launching/InVr/Returning.
pub fn spawn_vr_monitor(hub: Arc<ControlHub>) {
    std::thread::Builder::new()
        .name("vr-monitor".into())
        .spawn(move || {
            let mut last = crate::vr::VrState::Desktop;
            loop {
                let running = crate::hostsys::steamvr_session_live();
                let state = {
                    let mut machine = hub.vr.lock().unwrap();
                    machine.tick(running, Instant::now());
                    machine.state
                };
                if state != last {
                    crate::devlog::action(format!("vr state {} (vrserver={})", state.name(), running));
                    last = state;
                }
                crate::state::STEAMVR_ACTIVE.store(state.pauses_desktop(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .ok();
}

pub fn spawn_control(hub: Arc<ControlHub>, bind_ip: &str) {
    let addr = format!("{bind_ip}:{}", framedesktop_protocol::PORT);
    std::thread::Builder::new()
        .name("control".into())
        .spawn(move || {
            let listener = match TcpListener::bind(&addr) {
                Ok(listener) => listener,
                Err(err) => {
                    crate::devlog::error(format!("control bind {addr}: {err}"));
                    return;
                }
            };
            crate::devlog::action(format!("control listen {addr}"));
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let hub = hub.clone();
                        std::thread::Builder::new()
                            .name("control-client".into())
                            .spawn(move || handle(stream, hub))
                            .ok();
                    }
                    Err(err) => crate::devlog::error(format!("control accept: {err}")),
                }
            }
        })
        .ok();
}

fn handle(stream: TcpStream, hub: Arc<ControlHub>) {
    let _ = stream.set_nodelay(true);
    // Pairing arrives as a plaintext line; sealed control starts with a
    // 4-byte length whose first byte can never be 'P'.
    let mut peek = [0u8; 5];
    let peeked = stream.peek(&mut peek).unwrap_or(0);
    if peeked >= 5 && &peek[..5] == b"PAIR1" {
        handle_pairing(stream, hub);
        return;
    }
    handle_sealed(stream, hub);
}

fn handle_pairing(stream: TcpStream, hub: Arc<ControlHub>) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    });
    let mut writer = stream;
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let Some(client_msg) = control_get(line.trim(), "msg").and_then(unhex_bytes) else {
        let _ = writer.write_all(b"PAIRFAIL\n");
        return;
    };
    // Validate the window before running the exchange.
    let code = {
        let mut guard = hub.pair_code.lock().unwrap();
        let Some(window) = guard.as_mut() else {
            let _ = writer.write_all(b"PAIRFAIL\n");
            return;
        };
        if window.expires <= Instant::now() {
            let _ = writer.write_all(b"PAIRFAIL\n");
            return;
        }
        if let Some(until) = window.locked_until {
            if until > Instant::now() {
                let _ = writer.write_all(b"PAIRFAIL\n");
                return;
            }
        }
        if window.attempts >= 3 {
            window.locked_until = Some(Instant::now() + Duration::from_secs(60));
            let _ = writer.write_all(b"PAIRFAIL\n");
            return;
        }
        window.attempts += 1;
        window.code.clone()
    };
    // Use the exact code validated under the lock above; re-reading it here
    // could race the window's expiry and silently become the empty string.
    let mut seed = [0u8; 64];
    if !crate::rng::os_random(&mut seed) {
        crate::devlog::action("pairing aborted: RNG unavailable");
        let _ = writer.write_all(b"PAIRFAIL\n");
        return;
    }
    let (pair, host_msg) = pair_start_host(&code, &seed);
    // (secret, cB to send, cA we expect from the client).
    let Some((secret, our_confirm, expected_client)) = pair_host_finish(pair, &client_msg) else {
        let _ = writer.write_all(b"PAIRFAIL\n");
        return;
    };
    let reply = format!("PAIR2;msg={};confirm={}\n", hex_bytes(&host_msg), hex_bytes(&our_confirm));
    if writer.write_all(reply.as_bytes()).is_err() {
        return;
    }
    let mut confirm_line = String::new();
    if reader.read_line(&mut confirm_line).is_err() {
        return;
    }
    let client_confirm = control_get(confirm_line.trim(), "confirm").and_then(unhex_bytes);
    // Constant-time compare so a wrong confirmation cannot be narrowed by
    // timing the first differing byte.
    let confirm_ok = client_confirm
        .as_deref()
        .map(|c| framedesktop_protocol::handshake::ct_eq(c, &expected_client))
        .unwrap_or(false);
    if !confirm_ok {
        crate::devlog::action("pairing confirmation mismatch");
        let _ = writer.write_all(b"PAIRFAIL\n");
        return;
    }
    {
        let mut settings = hub.settings.lock().unwrap();
        settings.store_trusted_secret(&secret);
    }
    *hub.long_term.lock().unwrap() = secret;
    *hub.pair_code.lock().unwrap() = None;
    crate::state::PAIRING_REQUIRED.store(false, Ordering::Relaxed);
    let _ = writer.write_all(b"PAIRED\n");
    crate::devlog::action("pairing complete, trusted device stored");
}

/// The current TCP control keys `(recv = client->host, send = host->client)`,
/// or `None` while no session exists.
fn current_session_keys(hub: &ControlHub) -> Option<([u8; 32], [u8; 32])> {
    hub.session
        .lock()
        .unwrap()
        .map(|keys| (keys.client_to_host, keys.host_to_client))
}

/// Block until the UDP handshake publishes session keys, up to ~10 s.
fn wait_for_session(hub: &ControlHub) -> Option<([u8; 32], [u8; 32])> {
    let mut waited = Duration::ZERO;
    loop {
        if let Some(keys) = current_session_keys(hub) {
            return Some(keys);
        }
        if waited >= Duration::from_secs(10) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
        waited += Duration::from_millis(50);
    }
}

fn handle_sealed(mut stream: TcpStream, hub: Arc<ControlHub>) {
    // Control frames are sealed only under the per-session TCP keys. The
    // long-term secret is never an AEAD key, so before the UDP handshake has
    // published a session there is nothing to seal with: wait for it, and
    // close the connection if it never arrives.
    let Some((_, mut send_key)) = wait_for_session(&hub) else {
        crate::devlog::action("control: no session established; closing");
        return;
    };
    let mut recv_key;
    // Send the monitor list up front so the menu can populate (W4).
    let mut send_seq = 1u64;
    let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &monitors_message());
    // A notice from a previous connection must not name a frame in this one.
    crate::state::clear_recovery_signal();
    let mut recovery_sent = 0u64;
    // Cursor shape is tracked per connection: a client that connects
    // before the first shape exists, or reconnects, must still get the
    // current shape and every later change (checked each loop turn; the
    // client polls state every few seconds, so this wakes regularly).
    let mut shape_sent = 0u64;
    send_cursor_shape_if_new(&mut stream, &send_key, &mut send_seq, &mut shape_sent);
    loop {
        send_cursor_shape_if_new(&mut stream, &send_key, &mut send_seq, &mut shape_sent);
        flush_recovery(&mut stream, &send_key, &mut send_seq, &mut recovery_sent);
        if let Some(text) = crate::state::take_headset_stats_push() {
            let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &text);
        }
        if crate::state::take_client_vr_yield() {
            let machine = hub.vr.lock().unwrap();
            let msg = format!(
                "cmd=vr_state;state=launching;vrserver={};launch_id={}",
                u8::from(machine.vrserver_running),
                machine.launch_id
            );
            let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &msg);
            crate::devlog::action("control vr launching notice sent to headset");
        }
        // Re-read keys each frame: a session may be (re)derived mid-connection.
        // If the session was torn down, stop rather than seal with no session.
        match current_session_keys(&hub) {
            Some((recv, send)) => {
                recv_key = recv;
                send_key = send;
            }
            None => return,
        }
        let text = match read_control_wait(&mut stream, &recv_key, Duration::from_millis(25)) {
            Ok(Some((_seq, text))) => text,
            Ok(None) => continue,
            Err(_) => return,
        };
        if text != "cmd=stats" {
            crate::devlog::action(format!("control {}", summarize(&text)));
        }
        match control_get(&text, "cmd") {
            Some("caps") => {
                if let Some(list) = control_get(&text, "codecs") {
                    let codecs: Vec<u8> = list.split(',').filter_map(|v| v.parse().ok()).collect();
                    crate::state::set_client_codecs(codecs.clone());
                    let saved = crate::state::CODEC.load(Ordering::Relaxed);
                    let chosen = pick_supported(negotiate_codec(saved, &codecs), &codecs);
                    if chosen != saved {
                        crate::state::CODEC.store(chosen, Ordering::Relaxed);
                        hub.want_key.store(true, Ordering::Relaxed);
                    }
                    crate::devlog::action(format!("codec negotiated {chosen} from client list"));
                    let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &format!("cmd=codec;codec={chosen}"));
                }
                if let Some(list) = control_get(&text, "rates") {
                    let rates: Vec<u32> = list.split(',').filter_map(|v| v.parse().ok()).filter(|&v| v > 0).collect();
                    crate::devlog::action(format!("headset offers refresh rates {rates:?} millihertz"));
                    crate::state::set_headset_rates(rates);
                }
                if let Some(refresh) = control_get(&text, "refresh").and_then(|v| v.parse::<u32>().ok()) {
                    crate::note_headset_hz(refresh);
                }
                let client_ver = control_get(&text, "ver").unwrap_or("0.0.0");
                crate::state::set_client_version(client_ver);
                crate::state::USER_PRESENT.store(true, Ordering::Relaxed);
                if crate::updater::is_newer(client_ver, crate::updater::current_version()) {
                    crate::devlog::action(format!(
                        "headset client v{client_ver} is behind host v{}",
                        crate::updater::current_version()
                    ));
                }
                let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &monitors_message());
                // Arm a client that can ride a no-IDR recovery. Unset knob:
                // say nothing, and the client keeps today's IDR path.
                if let Some(frames) = crate::devknob::dev_knob("FRAME_DESKTOP_RECOVERY_FRAMES") {
                    if frames > 0 {
                        let _ = write_control(
                            &mut stream,
                            &send_key,
                            DIR_HOST,
                            &mut send_seq,
                            &crate::state::recovery_notice(frames, None),
                        );
                        crate::devlog::action(format!("loss recovery armed wave {frames} frames"));
                    }
                }
            }
            Some("set_codec") => {
                let current = crate::state::CODEC.load(Ordering::Relaxed);
                let requested = control_get(&text, "codec").and_then(|v| v.parse::<u8>().ok());
                let client = crate::state::client_codecs();
                let chosen = requested
                    .map(|codec| pick_supported(codec, &client))
                    .filter(|codec| client.is_empty() || client.contains(codec));
                if let Some(codec) = chosen {
                    if codec != current {
                        crate::state::CODEC.store(codec, Ordering::Relaxed);
                        hub.want_key.store(true, Ordering::Relaxed);
                        if let Ok(mut settings) = hub.settings.lock() {
                            settings.set("encoder", codec_key(codec));
                        }
                    }
                    crate::devlog::action(format!("codec selected {}", codec_key(codec)));
                    let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &format!("cmd=codec;codec={codec}"));
                } else {
                    crate::devlog::action(format!(
                        "codec refused {} headset list {}",
                        requested.map(codec_key).unwrap_or("?"),
                        client.iter().map(|id| codec_key(*id)).collect::<Vec<_>>().join(",")
                    ));
                    let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &format!("cmd=codec;codec={current}"));
                }
            }
            Some("set_monitor") => {
                if let Some(index) = control_get(&text, "index").and_then(|v| v.parse::<usize>().ok()) {
                    crate::state::MONITOR_INDEX.store(index, Ordering::Relaxed);
                    hub.want_key.store(true, Ordering::Relaxed);
                    if let Ok(mut settings) = hub.settings.lock() {
                        settings.set("monitor", &index.to_string());
                    }
                    crate::devlog::action(format!("monitor select {index}"));
                    let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &monitors_message());
                }
            }
            Some("set_quality") => {
                if let Some(preset) = control_get(&text, "preset") {
                    crate::apply_preset_caps(preset);
                    if let Ok(mut settings) = hub.settings.lock() {
                        settings.set("quality_preset", preset);
                    }
                }
                crate::devlog::action("quality settings applied");
            }
            Some("launch_steamvr") => {
                let launch_id = control_get(&text, "launch_id").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let accepted = {
                    let mut machine = hub.vr.lock().unwrap();
                    machine.request_launch(launch_id, Instant::now())
                };
                let mut launched = false;
                let reason = if accepted {
                    if crate::hostsys::launch_steamvr() {
                        launched = true;
                        ""
                    } else {
                        hub.vr.lock().unwrap().on_launch_failed();
                        ";reason=launch_failed"
                    }
                } else {
                    ";reason=busy"
                };
                let _ = write_control(
                    &mut stream,
                    &send_key,
                    DIR_HOST,
                    &mut send_seq,
                    &format!("cmd=vr_ack;launch_id={launch_id};accepted={}{reason}", u8::from(launched)),
                );
                if launched {
                    crate::devlog::action("steamvr requested from headset, switching host to scene");
                    crate::state::request_scene();
                    crate::signal_window_shutdown();
                }
            }
            Some("vr_yield") => {
                hub.vr.lock().unwrap().on_yield(Instant::now());
                crate::state::STEAMVR_ACTIVE.store(true, Ordering::Relaxed);
                if crate::state::scene_on_vr_yield(crate::state::scene_resume_armed()) {
                    if !crate::hostsys::steamvr_session_live() {
                        let _ = crate::hostsys::launch_steamvr();
                    }
                    crate::devlog::action("client returned to SteamVR, switching host to scene");
                    crate::state::request_scene();
                    crate::signal_window_shutdown();
                } else {
                    crate::devlog::action("client yielded for PC VR game");
                }
            }
            Some("leave_steamvr") => {
                let accepted = hub.vr.lock().unwrap().request_return(Instant::now());
                if accepted {
                    crate::state::STEAMVR_ACTIVE.store(true, Ordering::Relaxed);
                    crate::hostsys::leave_steamvr();
                }
                crate::devlog::action(format!("leave steamvr accepted={accepted}"));
            }
            Some("presence") => {
                if let Some(present) = control_get(&text, "present").and_then(|v| match v {
                    "1" => Some(true),
                    "0" => Some(false),
                    _ => None,
                }) {
                    let prev = crate::state::USER_PRESENT.swap(present, Ordering::Relaxed);
                    if present && !prev {
                        hub.want_key.store(true, Ordering::Relaxed);
                        crate::devlog::action("headset presence returned, resuming stream");
                    } else if !present && prev {
                        crate::devlog::action("headset presence absent, pausing stream");
                    }
                }
            }
            Some("vr_state_req") => {
                let machine = hub.vr.lock().unwrap();
                let _ = write_control(
                    &mut stream,
                    &send_key,
                    DIR_HOST,
                    &mut send_seq,
                    &format!(
                        "cmd=vr_state;state={};vrserver={};launch_id={}",
                        machine.state.name(),
                        u8::from(machine.vrserver_running),
                        machine.launch_id
                    ),
                );
            }
            Some("mic_state_req") => {
                let (routed, label) = crate::micrender::route_state();
                let _ = write_control(
                    &mut stream,
                    &send_key,
                    DIR_HOST,
                    &mut send_seq,
                    &format!("cmd=mic_route;routed={};label={}", u8::from(routed), label.replace([';', '='], " ")),
                );
            }
            Some("key_text") => {
                if let Some(text_value) = control_get(&text, "text") {
                    let decoded = percent_decode(text_value);
                    if let Err(err) = crate::input::send_text(&decoded) {
                        crate::devlog::error(format!("key text: {err:#}"));
                    } else {
                        crate::devlog::action("keyboard text sent");
                    }
                }
            }
            Some("key_chord") => {
                if let Some(list) = control_get(&text, "vks") {
                    let vks: Vec<u8> = list.split(',').filter_map(|v| v.parse().ok()).collect();
                    let _ = crate::input::send_chord(&vks);
                    crate::devlog::action("keyboard chord sent");
                }
            }
            Some("audio_route") => {
                if let Some(route) = control_get(&text, "route") {
                    if let Ok(mut guard) = crate::state::AUDIO_ROUTE.lock() {
                        *guard = route.to_string();
                    }
                    if let Ok(mut settings) = hub.settings.lock() {
                        settings.set("audio_route", route);
                    }
                    crate::devlog::action(format!("audio route {route}"));
                }
            }
            Some("pair_open") => {
                if let Some(code) = hub.open_pairing() {
                    let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, &format!("cmd=pair_code;code={code}"));
                }
            }
            Some("stats") => {
                let game = u8::from(crate::gamescope::game_in_front());
                let startup = u8::from(crate::hostui::STARTUP_ON.load(Ordering::Relaxed));
                let show_fps = u8::from(crate::state::SHOW_FPS.load(Ordering::Relaxed));
                let light_mode = u8::from(crate::state::LIGHT_MODE.load(Ordering::Relaxed));
                let _ = write_control(
                    &mut stream,
                    &send_key,
                    DIR_HOST,
                    &mut send_seq,
                    &format!("cmd=stats;game={game};{};startup={startup};show_fps={show_fps};light_mode={light_mode}", crate::state::stats()),
                );
            }
            Some("set_light_mode") => {
                let on = control_get(&text, "on").is_some_and(|value| value == "1" || value == "true");
                crate::state::LIGHT_MODE.store(on, Ordering::Relaxed);
                if let Ok(mut settings) = hub.settings.lock() {
                    settings.set("light_mode", if on { "1" } else { "0" });
                }
                crate::devlog::action(format!("light mode {on}"));
            }
            Some("set_startup") => {
                let on = control_get(&text, "on").is_some_and(|value| value == "1");
                if let Ok(mut settings) = hub.settings.lock() {
                    settings.set("start_with_windows", if on { "1" } else { "0" });
                }
                crate::hostui::STARTUP_ON.store(on, Ordering::Relaxed);
                std::thread::spawn(move || crate::hostsys::set_start_with_windows(on));
                crate::devlog::action(format!("start with windows {on}"));
            }
            Some("set_show_fps") => {
                let on = control_get(&text, "on").is_some_and(|value| value == "1");
                crate::state::SHOW_FPS.store(on, Ordering::Relaxed);
                if let Ok(mut settings) = hub.settings.lock() {
                    settings.set("show_fps", if on { "1" } else { "0" });
                }
                crate::devlog::action(format!("show frame rate {on}"));
            }
            Some("show_stats") => {
                let on = control_get(&text, "on").is_some_and(|v| v == "1" || v == "true");
                crate::state::note_headset_stats(on);
            }
            Some("ping") => {
                let _ = write_control(&mut stream, &send_key, DIR_HOST, &mut send_seq, "cmd=pong");
            }
            _ => {}
        }
    }
}

pub fn codec_key(codec: u8) -> &'static str {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264};
    if codec == CODEC_H264 {
        "h264"
    } else if codec == CODEC_AV1 {
        "av1"
    } else {
        "hevc"
    }
}

pub fn codec_from_key(key: &str) -> Option<u8> {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
    match key {
        "hevc" => Some(CODEC_HEVC),
        "h264" => Some(CODEC_H264),
        "av1" => Some(CODEC_AV1),
        _ => None,
    }
}

/// Saved encoder when the client listed it and it is not too slow at this
/// size. Otherwise H.264, then HEVC.
pub fn negotiate_codec(saved: u8, client_codecs: &[u8]) -> u8 {
    negotiate_codec_with(saved, client_codecs, blocked_slow(saved))
}

/// Too slow at this size, and not `--dev`, which may still measure it.
fn blocked_slow(codec: u8) -> bool {
    crate::state::codec_too_slow(codec) && !crate::devlog::requested()
}

fn negotiate_codec_with(saved: u8, client_codecs: &[u8], saved_too_slow: bool) -> u8 {
    if client_codecs.contains(&saved) && !saved_too_slow {
        saved
    } else {
        choose_codec(client_codecs)
    }
}

/// Best listed codec when the user has not picked one the decoder can play.
/// H.264, then HEVC: NVENC H.264 holds 144 fps at 3440x1440 with 5 ms
/// output, where HEVC tops out near 127 (E58, E60). AV1 may be a slower
/// software decode on the headset, so it is only picked when the user picks
/// it or nothing else is listed.
fn choose_codec(client_codecs: &[u8]) -> u8 {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
    if client_codecs.contains(&CODEC_H264) {
        CODEC_H264
    } else if client_codecs.contains(&CODEC_HEVC) {
        CODEC_HEVC
    } else if client_codecs.contains(&CODEC_AV1) {
        CODEC_AV1
    } else {
        CODEC_H264
    }
}

/// `requested` when this PC can encode it and the headset listed it.
/// An empty headset list means the client has not reported yet.
fn pick_supported(requested: u8, client_codecs: &[u8]) -> u8 {
    let have = crate::encode::available_hardware_codecs();
    let hardware_ok = have.is_empty() || have.contains(&requested);
    let client_ok = client_codecs.is_empty() || client_codecs.contains(&requested);
    if hardware_ok && client_ok && !blocked_slow(requested) {
        requested
    } else {
        let saved = crate::state::CODEC.load(Ordering::Relaxed);
        negotiate_codec(saved, client_codecs)
    }
}

fn monitors_message() -> String {
    let monitors = crate::capture::enumerate_monitors();
    let selected = crate::state::MONITOR_INDEX.load(Ordering::Relaxed);
    let list: Vec<String> = monitors
        .iter()
        .map(|m| {
            let name = m.name.replace([';', '|', '='], " ");
            format!("{}:{}:{}x{}@{}:{}", m.index, name, m.width, m.height, m.refresh_hz, u8::from(m.primary))
        })
        .collect();
    format!("cmd=monitors;selected={selected};list={}", list.join("|"))
}

fn flush_recovery(stream: &mut TcpStream, send_key: &[u8; 32], send_seq: &mut u64, sent: &mut u64) {
    let Some((frames, frame_id, seq)) = crate::state::recovery_signal() else {
        return;
    };
    if seq == *sent {
        return;
    }
    let text = crate::state::recovery_notice(frames, Some(frame_id));
    if write_control(stream, send_key, DIR_HOST, send_seq, &text).is_ok() {
        *sent = seq;
        let kind = if frames == 0 {
            "invalidate".to_string()
        } else {
            format!("wave {frames}")
        };
        crate::devlog::action(format!("loss recovery signal {kind} frame {frame_id}"));
    }
}

/// One control frame, or `Ok(None)` when `wait` passes with nothing to read.
/// A timeout before any byte must not drop the connection.
fn read_control_wait(stream: &mut TcpStream, key: &[u8; 32], wait: Duration) -> std::io::Result<Option<(u64, String)>> {
    stream.set_read_timeout(Some(wait))?;
    let mut len_buf = [0u8; 4];
    let mut filled = 0usize;
    let mut extended = false;
    while filled < 4 {
        match stream.read(&mut len_buf[filled..]) {
            Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "control closed")),
            Ok(n) => filled += n,
            Err(err) if idle_read(&err) && filled == 0 => return Ok(None),
            Err(err) if idle_read(&err) && !extended => {
                extended = true;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            }
            Err(err) => return Err(err),
        }
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > 1_048_576 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "control frame size"));
    }
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut bytes = vec![0u8; len];
    stream.read_exact(&mut bytes)?;
    match open_control(key, DIR_CLIENT, &bytes) {
        Ok((seq, Packet::Control(text))) => Ok(Some((seq, text))),
        Ok(_) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "control frame kind")),
        Err(err) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("control frame {err}"))),
    }
}

fn idle_read(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::TimedOut || err.kind() == std::io::ErrorKind::WouldBlock
}

fn send_cursor_shape_if_new(stream: &mut TcpStream, send_key: &[u8; 32], send_seq: &mut u64, sent: &mut u64) {
    let version = crate::state::CURSOR_SHAPE_VERSION.load(Ordering::Relaxed);
    if *sent == version {
        return;
    }
    if let Some(message) = cursor_shape_message() {
        if write_control(stream, send_key, DIR_HOST, send_seq, &message).is_ok() {
            *sent = version;
        }
    }
}

fn cursor_shape_message() -> Option<String> {
    let guard = crate::state::CURSOR_SHAPE.lock().ok()?;
    let shape = guard.as_ref()?;
    Some(format!(
        "cmd=cursor_shape;w={};h={};hotx={};hoty={};data={}",
        shape.0, shape.1, shape.2, shape.3,
        hex_bytes(&shape.4)
    ))
}

fn summarize(text: &str) -> String {
    let mut out: String = text.chars().take(80).collect();
    if let Some(pos) = out.find("data=") {
        out.truncate(pos + 5);
        out.push_str("...");
    }
    if let Some(pos) = out.find("text=") {
        out.truncate(pos + 5);
        out.push_str("...");
    }
    out
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() + 0 {
            if i + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    out.push(value);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Unencrypted discovery beacon once a second (W3). Carries no secret.
/// Sends the subnet broadcast and a unicast to the `.1` address. The headset
/// is the access point, and a station broadcast does not come back to the
/// headset's own socket. Listen-all (`0.0.0.0`) does this for each local
/// IPv4 subnet, and also sends the limited broadcast.
pub fn spawn_beacon(bind_ip: &str, host_id: String, name: String) {
    let bind_ip = bind_ip.to_string();
    std::thread::Builder::new()
        .name("beacon".into())
        .spawn(move || {
            let mut dests = beacon_destinations(&bind_ip);
            if bind_ip == "0.0.0.0" || bind_ip.is_empty() {
                for extra in interface_beacon_targets() {
                    if !dests.contains(&extra) {
                        dests.push(extra);
                    }
                }
            }
            let Ok(socket) = UdpSocket::bind(format!("{bind_ip}:0")) else {
                crate::devlog::error(format!("beacon socket bind {bind_ip} failed"));
                return;
            };
            let _ = socket.set_broadcast(true);
            crate::devlog::action(format!("beacon start name={name} id={host_id} dests={}", dests.join(",")));
            let payload = framedesktop_protocol::beacon(&host_id, &name);
            let mut announced = 0usize;
            let mut last_err = String::new();
            loop {
                for dest in &dests {
                    let addr = format!("{dest}:{}", framedesktop_protocol::PORT);
                    match socket.send_to(&payload, &addr) {
                        Ok(n) if announced < dests.len() => {
                            crate::devlog::action(format!("beacon sent {n} bytes to {addr}"));
                            announced += 1;
                        }
                        Ok(_) => {}
                        Err(err) => {
                            let text = format!("{addr}: {err}");
                            if text != last_err {
                                crate::devlog::error(format!("beacon send {text}"));
                                last_err = text;
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .ok();
}

fn beacon_destinations(bind_ip: &str) -> Vec<String> {
    if bind_ip.is_empty() || bind_ip == "0.0.0.0" {
        return vec!["255.255.255.255".to_string()];
    }
    let mut dests = vec![broadcast_of(bind_ip)];
    if let Some((prefix, _)) = bind_ip.rsplit_once('.') {
        let ap = format!("{prefix}.1");
        if ap != bind_ip && ap != dests[0] {
            dests.push(ap);
        }
    }
    dests
}

fn dotted(octets: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3])
}

/// Broadcast and `.1` for one interface. Loopback and an empty mask are skipped.
fn targets_for(addr: [u8; 4], mask: [u8; 4]) -> Vec<String> {
    if addr[0] == 127 || addr == [0, 0, 0, 0] || mask == [0, 0, 0, 0] {
        return Vec::new();
    }
    let bcast = [
        addr[0] | !mask[0],
        addr[1] | !mask[1],
        addr[2] | !mask[2],
        addr[3] | !mask[3],
    ];
    let mut out = vec![dotted(bcast)];
    if mask[3] == 0 {
        let ap = [addr[0] & mask[0], addr[1] & mask[1], addr[2] & mask[2], 1];
        if ap != addr && ap != bcast {
            out.push(dotted(ap));
        }
    }
    out
}

#[repr(C)]
struct IpAddrRow {
    addr: u32,
    index: u32,
    mask: u32,
    bcast_addr: u32,
    reasm_size: u32,
    unused1: u16,
    w_type: u16,
}

#[link(name = "iphlpapi")]
extern "system" {
    fn GetIpAddrTable(table: *mut u8, size: *mut u32, order: i32) -> u32;
}

fn interface_beacon_targets() -> Vec<String> {
    const TOO_SMALL: u32 = 122;
    let mut size = 4096u32;
    let mut buf = vec![0u8; size as usize];
    let mut err = unsafe { GetIpAddrTable(buf.as_mut_ptr(), &mut size, 0) };
    if err == TOO_SMALL {
        if size < 4 || size > 65_536 {
            return Vec::new();
        }
        buf.resize(size as usize, 0);
        err = unsafe { GetIpAddrTable(buf.as_mut_ptr(), &mut size, 0) };
    }
    if err != 0 || buf.len() < 4 {
        return Vec::new();
    }
    let count = u32::from_ne_bytes(buf[0..4].try_into().unwrap()) as usize;
    let row_len = std::mem::size_of::<IpAddrRow>();
    let mut out = Vec::new();
    for index in 0..count {
        let start = 4 + index * row_len;
        if start + row_len > buf.len() {
            break;
        }
        let row: IpAddrRow = unsafe { std::ptr::read_unaligned(buf[start..].as_ptr().cast()) };
        for dest in targets_for(row.addr.to_ne_bytes(), row.mask.to_ne_bytes()) {
            if !out.contains(&dest) {
                out.push(dest);
            }
        }
    }
    out
}

fn broadcast_of(ip: &str) -> String {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() == 4 {
        format!("{}.{}.{}.255", parts[0], parts[1], parts[2])
    } else {
        "255.255.255.255".into()
    }
}

// Keep `Read` referenced for the framed reader bound used by read_control.
#[allow(dead_code)]
fn _read_marker(_: &dyn Read) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_reaches_the_subnet_and_the_access_point() {
        assert_eq!(beacon_destinations("192.0.2.10"), vec!["192.0.2.255".to_string(), "192.0.2.1".to_string()]);
        assert_eq!(beacon_destinations("0.0.0.0"), vec!["255.255.255.255".to_string()]);
        assert_eq!(
            targets_for([192, 0, 2, 10], [255, 255, 255, 0]),
            vec!["192.0.2.255".to_string(), "192.0.2.1".to_string()]
        );
        assert!(targets_for([127, 0, 0, 1], [255, 0, 0, 0]).is_empty());
    }

    #[test]
    fn codec_prefers_h264_then_hevc_never_unlisted_av1() {
        use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
        assert_eq!(choose_codec(&[CODEC_HEVC, CODEC_H264]), CODEC_H264);
        assert_eq!(choose_codec(&[CODEC_H264, CODEC_HEVC]), CODEC_H264);
        assert_eq!(choose_codec(&[CODEC_HEVC]), CODEC_HEVC);
        assert_eq!(choose_codec(&[CODEC_AV1, CODEC_HEVC, CODEC_H264]), CODEC_H264);
        assert_eq!(choose_codec(&[CODEC_AV1, CODEC_HEVC]), CODEC_HEVC);
        assert_eq!(choose_codec(&[CODEC_AV1]), CODEC_AV1);
        assert_eq!(choose_codec(&[CODEC_VP9_ONLY]), CODEC_H264);
        assert_eq!(negotiate_codec(CODEC_AV1, &[CODEC_HEVC, CODEC_H264, CODEC_AV1]), CODEC_AV1);
        assert_eq!(crate::state::DEFAULT_CODEC, CODEC_H264);
    }

    #[test]
    fn saved_encoder_is_kept_only_when_the_client_listed_it() {
        use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
        assert_eq!(negotiate_codec(CODEC_H264, &[CODEC_HEVC, CODEC_H264]), CODEC_H264);
        assert_eq!(negotiate_codec(CODEC_HEVC, &[CODEC_HEVC, CODEC_H264]), CODEC_HEVC);
        assert_eq!(negotiate_codec(CODEC_H264, &[CODEC_HEVC]), CODEC_HEVC);
        assert_eq!(negotiate_codec(CODEC_AV1, &[CODEC_HEVC, CODEC_H264]), CODEC_H264);
        assert_eq!(negotiate_codec_with(CODEC_AV1, &[CODEC_HEVC, CODEC_H264, CODEC_AV1], true), CODEC_H264, "a saved AV1 too slow at this size is not used");
        assert_eq!(negotiate_codec_with(CODEC_AV1, &[CODEC_AV1], true), CODEC_AV1, "the only listed codec still plays");
        assert_eq!(negotiate_codec_with(CODEC_HEVC, &[CODEC_HEVC, CODEC_H264], true), CODEC_H264);
        assert_eq!(codec_from_key("h264"), Some(CODEC_H264));
        assert_eq!(codec_from_key("nope"), None);
        assert_eq!(codec_key(CODEC_HEVC), "hevc");
    }

    const CODEC_VP9_ONLY: u8 = framedesktop_protocol::CODEC_VP9;
}
