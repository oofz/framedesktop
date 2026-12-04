//! Client transport, protocol v2 (Section 4: decode & transport receive).
//!
//! Session keys derive from HELLO nonces exchanged under the long-term
//! secret. Frames are reassembled from data + parity shards; a frame still
//! short after a few milliseconds is repaired by retransmit, then by a
//! reference-recovery request, and only as a last resort by an IDR request.
//! Feedback leaves every ~50 ms for the host's adaptive bitrate controller.
//! The TCP control channel carries capabilities, the monitor list, cursor
//! shapes, settings, and the SteamVR launch command.

use std::collections::HashMap;
use std::net::{TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, Sender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use framedesktop_protocol::handshake::{
    self, confirmation_tag, ct_eq, directional_keys, Channel, Dh, Material, Role,
};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{
    fec_recover, frame_hello, hello_payload, hello_transcript_bytes, is_hello_frame,
    is_version_mismatch, open, open_control, parse_hello, seal, write_control, Feedback, Hello,
    InputState, Lost, Nack, Packet, ReplayWindow, Session, VideoChunk, CODEC_HEVC, DIR_CLIENT,
    DIR_HOST, FLAG_KEYFRAME, FLAG_RECOVERY, HELLO_FLAG_DONE_FILTER,
};

use crate::decode::{Decoder, Nv12};

mod donefilter;

#[derive(Clone, Default)]
pub struct NetStats {
    pub decoded_fps: u32,
    pub bitrate_bps: u32,
    pub loss_permille: u32,
    pub frames_repaired: u32,
    pub frames_lost: u32,
    pub decode_ms_x10: u32,
    pub rtt_ms: u32,
    pub codec: u8,
    pub width: u32,
    pub height: u32,
}

/// State shared between the render loop and the network/decode threads.
/// Contract (Section 4 owns this shape; Section 6 renders from it):
/// `cursor` is in encoded-frame pixels; `monitors` holds display strings;
/// `net_stats` is the performance-overlay source.
pub struct Shared {
    pub latest: Arc<Mutex<Option<Nv12>>>,
    pub aspect: Arc<Mutex<f32>>,
    pub picture: Arc<Mutex<(u32, u32)>>,
    pub decoded: Arc<AtomicU64>,
    /// Pictures the decoder handed back, counting ones a newer picture
    /// from the same poll replaced before they were shown.
    pub pictures_out: Arc<AtomicU64>,
    pub submitted: Arc<AtomicU64>,
    pub refresh_millihz: Arc<AtomicUsize>,
    /// Refresh rates the headset runtime offers, millihertz, sent in caps.
    pub refresh_rates: Arc<Mutex<Vec<u32>>>,
    /// PC monitor refresh, hertz, from the host monitor list. 0 until it arrives.
    pub monitor_hz: Arc<AtomicUsize>,
    pub cursor: Arc<Mutex<Option<framedesktop_protocol::CursorPos>>>,
    pub cursor_shape: Arc<Mutex<Option<(u32, u32, i32, i32, Vec<u8>)>>>,
    pub monitors: Arc<Mutex<Vec<String>>>,
    pub host_stats: Arc<Mutex<String>>,
    /// 0 none, 1 hide the stream strip, 2 show it. The render thread applies this.
    pub show_stats_req: Arc<AtomicU8>,
    pub codec: Arc<AtomicU8>,
    pub net_stats: Arc<Mutex<NetStats>>,
    pub decode_ms_x10: Arc<AtomicUsize>,
    /// Most access units inside the hardware decoder since the last feedback.
    pub decoder_depth: Arc<AtomicUsize>,
    pub steamvr_active: Arc<AtomicBool>,
    pub want_local_keyframe: Arc<AtomicBool>,
    /// Frames dropped as stale by ordering/latest-wins rules (A1).
    pub stale_drops: Arc<AtomicU64>,
    /// Host-reported VR state string for the menu label (V1).
    pub vr_state: Arc<Mutex<String>>,
    /// Host-reported "a VR server process is running" flag (V1).
    pub vr_server: Arc<AtomicBool>,
    /// Host-reported microphone routing state for honest UI copy (W9).
    pub mic_route: Arc<Mutex<String>>,
    /// 0 while a stream is starting, 1 while the PC is answering, 2 when it goes quiet.
    pub link: Arc<AtomicU8>,
    /// `decodefault::DECODER_*`: why the last decoder open failed, 0 once one opens.
    pub decoder_fault: Arc<AtomicU8>,
    /// Set when the PC answered with an incompatible protocol version, so the
    /// UI can tell the user to update both sides to match.
    pub incompatible: Arc<AtomicBool>,
    /// Host no-IDR recovery notice (`cmd=recovery`). Empty until the host
    /// sends one, which an older host and an unset recovery knob never do.
    pub recovery_note: Arc<Mutex<RecoveryNote>>,
    /// Host "Start with Windows", from the stats reply. Meaningful after `host_flags_known`.
    pub host_startup: Arc<AtomicBool>,
    /// Host "Show frame rate", from the stats reply.
    pub host_show_fps: Arc<AtomicBool>,
    /// Host "Light mode", from the stats reply.
    pub host_light_mode: Arc<AtomicBool>,
    pub host_light_known: Arc<AtomicBool>,
    pub host_flags_known: Arc<AtomicBool>,
}

/// Latest `cmd=recovery` from the host. `frame_gen` bumps when a picture id
/// is named, so the video thread notices a new recovery without missing one
/// that reuses a frame id.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecoveryNote {
    pub mode: Option<crate::frameseq::HostRecovery>,
    pub frame_id: Option<u32>,
    pub frame_gen: u64,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            latest: Arc::new(Mutex::new(None)),
            aspect: Arc::new(Mutex::new(16.0 / 9.0)),
            picture: Arc::new(Mutex::new((0, 0))),
            decoded: Arc::new(AtomicU64::new(0)),
            pictures_out: Arc::new(AtomicU64::new(0)),
            submitted: Arc::new(AtomicU64::new(0)),
            refresh_millihz: Arc::new(AtomicUsize::new(0)),
            refresh_rates: Arc::new(Mutex::new(Vec::new())),
            monitor_hz: Arc::new(AtomicUsize::new(0)),
            cursor: Arc::new(Mutex::new(None)),
            cursor_shape: Arc::new(Mutex::new(None)),
            monitors: Arc::new(Mutex::new(Vec::new())),
            host_stats: Arc::new(Mutex::new(String::new())),
            show_stats_req: Arc::new(AtomicU8::new(0)),
            codec: Arc::new(AtomicU8::new(CODEC_HEVC)),
            net_stats: Arc::new(Mutex::new(NetStats::default())),
            decode_ms_x10: Arc::new(AtomicUsize::new(0)),
            decoder_depth: Arc::new(AtomicUsize::new(0)),
            steamvr_active: Arc::new(AtomicBool::new(false)),
            want_local_keyframe: Arc::new(AtomicBool::new(false)),
            stale_drops: Arc::new(AtomicU64::new(0)),
            vr_state: Arc::new(Mutex::new("desktop".to_string())),
            vr_server: Arc::new(AtomicBool::new(false)),
            mic_route: Arc::new(Mutex::new("microphone not routed".to_string())),
            link: Arc::new(AtomicU8::new(0)),
            decoder_fault: Arc::new(AtomicU8::new(0)),
            incompatible: Arc::new(AtomicBool::new(false)),
            recovery_note: Arc::new(Mutex::new(RecoveryNote::default())),
            host_startup: Arc::new(AtomicBool::new(false)),
            host_show_fps: Arc::new(AtomicBool::new(false)),
            host_light_mode: Arc::new(AtomicBool::new(false)),
            host_light_known: Arc::new(AtomicBool::new(false)),
            host_flags_known: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Start the video feed. The returned sender replaces the previous one.
/// The feed exits on its own when the PC stops answering, and the app stays up.
pub fn spawn_stream(
    host: Option<String>,
    key: [u8; 32],
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) -> Sender<Out> {
    let (tx, rx) = std::sync::mpsc::channel();
    shared.link.store(0, Ordering::Relaxed);
    std::thread::spawn(move || run(host, key, shared, stop, rx));
    tx
}

/// Outbound messages from the render/input side to the network thread.
pub enum Out {
    /// Full pointer/key state (H3/H4).
    Input(InputState),
    /// A `cmd=...` control message for the TCP channel.
    Control(String),
}

pub struct Complete {
    frame_id: u32,
    /// Host capture timestamp (microseconds, host clock), carried
    /// end-to-end from the video chunk for ordering checks.
    capture_us: u64,
    width: u32,
    height: u32,
    keyframe: bool,
    /// Host marked this picture as the start of a no-IDR recovery.
    recovery: bool,
    codec: u8,
    data: Vec<u8>,
}

struct Partial {
    meta: VideoChunk,
    shards: HashMap<u16, Vec<u8>>,
    started: Instant,
    last_shard: Instant,
    nacked: bool,
}

/// A frame is resent only after it has gone quiet. The late shards once
/// blamed on the air were trailing shards of frames already finished,
/// which `DoneFrames` now drops. Shards of one frame arrive well under
/// 1 ms apart, so 10 ms of silence means the PC has sent all it will.
/// The resend has to land inside the sequencer's reorder window, or the
/// frames after it are dropped and a keyframe is requested anyway.
/// A frame still incomplete at 200 ms is loss.
pub fn nack_ready(age_ms: u128, quiet_ms: u128, already: bool) -> bool {
    !already && quiet_ms >= 10 && age_ms >= 15
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    host: Option<String>,
    long_term: [u8; 32],
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    input_rx: Receiver<Out>,
) {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => socket,
        Err(err) => {
            crate::devlog::error(format!("udp bind: {err}"));
            shared.link.store(2, Ordering::Relaxed);
            return;
        }
    };
    crate::devlog::action(format!("socket rcvbuf {}", raise_receive_buffer(&socket)));
    let explicit = host.is_some();
    let mut peer = discover_host(host.as_deref());
    while peer.is_empty() && !stop.load(Ordering::Relaxed) {
        crate::devlog::action("discover waiting for a PC");
        std::thread::sleep(Duration::from_millis(500));
        peer = discover_host(host.as_deref());
    }
    if peer.is_empty() {
        shared.link.store(2, Ordering::Relaxed);
        return;
    }
    if let Err(err) = socket.connect(&peer) {
        crate::devlog::error(format!("socket connect {peer}: {err}"));
        shared.link.store(2, Ordering::Relaxed);
        return;
    }
    crate::devlog::action(format!("socket connect {peer}"));
    let _ = socket.set_read_timeout(Some(Duration::from_millis(5)));

    let need_key = Arc::new(AtomicBool::new(false));
    let (frame_tx, frame_rx) = sync_channel::<Complete>(16);
    {
        let shared = shared.clone();
        let need_key = need_key.clone();
        let stop = stop.clone();
        std::thread::spawn(move || decode_loop(frame_rx, shared, need_key, stop));
    }
    // Audio playback thread (W5).
    let (audio_tx, audio_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    crate::clientaudio::spawn(audio_rx);
    // Microphone capture thread: first_frame (u32 LE) plus 10 ms of mono PCM.
    // The mic stays open. The game's talk button decides who hears it.
    let (mic_tx, mic_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    crate::clientaudio::spawn_microphone(mic_tx);
    let mut mic_started = false;
    // Control channel sender, wired once the session exists.
    let (control_tx, control_rx) = std::sync::mpsc::channel::<String>();
    let mut control_rx = Some(control_rx);
    let mut control_started = false;

    // The OS CSPRNG must be healthy before the session secret is drawn; a weak
    // or stuck RNG would make the ephemeral public guessable.
    if let Err(fault) = crate::rng::startup_health_check() {
        crate::devlog::error(format!("RNG health check failed ({fault:?}); refusing to connect"));
        shared.link.store(2, Ordering::Relaxed);
        return;
    }
    // Fresh HELLO nonce and ephemeral X25519 key for this connection, drawn
    // straight from the OS CSPRNG. A failed draw aborts the session; there is
    // no clock or other fallback, which would make the secret predictable.
    let mut my_nonce = [0u8; 32];
    let mut client_eph_secret = [0u8; 32];
    if !crate::rng::os_random(&mut my_nonce) || !crate::rng::os_random(&mut client_eph_secret) {
        crate::devlog::error("RNG draw failed; refusing to start a session");
        shared.link.store(2, Ordering::Relaxed);
        return;
    }
    // The HELLO is frozen for the session so its exact bytes bind the handshake
    // transcript. The long-term secret is only a PSK mixed into the schedule.
    let my_hello = {
        let mut hello = Hello::new(DIR_CLIENT, 0, 0, my_nonce);
        hello.flags = HELLO_FLAG_DONE_FILTER;
        hello.codecs = crate::decode::capability_codecs();
        hello.soft_av1_mpix = crate::decode::soft_av1_megapixels();
        hello.refresh_millihz = shared.refresh_millihz.load(Ordering::Relaxed) as u32;
        hello.max_width = 8192;
        hello.max_height = 4352;
        hello.ephemeral_public = X25519::public_from_secret(&client_eph_secret);
        hello
    };
    let my_hello_bytes = hello_payload(&my_hello);
    let mut session = Session { send: [0u8; 32], recv: [0u8; 32] };
    // The TCP control channel's own per-session keys, handed to the control
    // thread once the handshake completes. Never the long-term secret.
    let mut tcp_session = Session { send: [0u8; 32], recv: [0u8; 32] };
    let mut session_ready = false;
    let mut confirm_tag: Option<[u8; 32]> = None;
    let mut peer_confirmed = false;
    let mut peer_nonce: Option<[u8; 32]> = None;
    let mut replay = ReplayWindow::new();
    let mut seq = 1u64;
    let mut partials: HashMap<u32, Partial> = HashMap::new();
    let mut done = donefilter::DoneFrames::default();
    // Frame ordering (A1): assembled frames are released to the decoder
    // strictly in frame-id order by the sequencer; completed frames wait
    // in `pending` for their release.
    let mut sequencer = crate::frameseq::Sequencer::new();
    let mut recovery_seen = 0u64;
    let mut stale_synced = 0u64;
    let mut pending: HashMap<u32, Complete> = HashMap::new();
    let run_start = Instant::now();
    let mut last_hello = Instant::now() - Duration::from_secs(2);
    let mut last_feedback = Instant::now();
    let mut last_ping = Instant::now();
    let mut ping_sent_at: Option<Instant> = None;
    let mut last_key_request = Instant::now() - Duration::from_secs(2);
    let mut key_request_in_flight = false;
    let mut last_discover = Instant::now();
    let mut last_summary = Instant::now();
    let mut decrypt_ok = 0u64;
    let mut decrypt_fail = 0u64;
    let mut last_host_packet = Instant::now();
    let mut saw_host = false;
    // Feedback interval counters.
    let mut iv_bytes = 0u64;
    let mut iv_shards = 0u32;
    let mut iv_lost = 0u32;
    let mut iv_repaired = 0u32;
    let mut iv_lost_frames = 0u32;
    let mut iv_decoded_start = 0u64;
    let mut last_arrival: Option<Instant> = None;
    let mut delay_baseline_us: Option<i64> = None;
    let mut stats = (0u64, 0u64, 0u64, 0u64); // complete, incomplete, keyframes, skipped
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        while let Ok(outgoing) = input_rx.try_recv() {
            match outgoing {
                Out::Input(input) => {
                    // No input to the PC until the host's confirmation is verified.
                    if peer_confirmed {
                        let bytes = seal(&session.send, DIR_CLIENT, seq, &Packet::Input(input));
                        seq = seq.wrapping_add(1);
                        let _ = socket.send(&bytes);
                    }
                }
                Out::Control(text) => {
                    let _ = control_tx.send(text);
                }
            }
        }
        if !control_started && peer_confirmed {
            control_started = true;
            let keys_session = tcp_session;
            let peer_clone = peer.clone();
            let shared_clone = shared.clone();
            let stop_clone = stop.clone();
            let control_rx = control_rx.take().expect("control receiver");
            std::thread::spawn(move || {
                control_loop(peer_clone, keys_session, shared_clone, stop_clone, control_rx)
            });
        }
        if !explicit && decrypt_ok == 0 && last_discover.elapsed() > Duration::from_secs(2) {
            let next = discover_host(None);
            if next != peer {
                if socket.connect(&next).is_ok() {
                    peer = next;
                    crate::devlog::action(format!("socket connect {peer}"));
                }
            }
            last_discover = Instant::now();
        }
        // Microphone uplink: 10 ms mono packets, once the session is confirmed.
        while let Ok(message) = mic_rx.try_recv() {
            if message.len() < 4 || !peer_confirmed {
                continue;
            }
            let first_frame = u32::from_le_bytes(message[0..4].try_into().unwrap_or([0; 4]));
            let packet = Packet::Audio(framedesktop_protocol::AudioPacket {
                stream_id: framedesktop_protocol::AUDIO_STREAM_MIC,
                codec: 0,
                flags: framedesktop_protocol::AUDIO_FLAG_TRANSMIT,
                channels: 1,
                first_frame,
                capture_us: 0,
                data: message[4..].to_vec(),
            });
            let bytes = seal(&session.send, DIR_CLIENT, seq, &packet);
            seq = seq.wrapping_add(1);
            let _ = socket.send(&bytes);
        }
        if shared.steamvr_active.load(Ordering::Relaxed) {
            mic_started = true;
        } else if mic_started {
            // Returning from a VR episode on the same session: reset the
            // sequencer and request a fresh keyframe (no re-pairing).
            mic_started = false;
            sequencer.reset();
            pending.clear();
            shared.want_local_keyframe.store(true, Ordering::Relaxed);
        }
        if last_hello.elapsed() > Duration::from_secs(1) {
            // Plaintext HELLO carrying our frozen ephemeral public. The exact
            // bytes bind the transcript, so the frozen `my_hello` is resent
            // verbatim. Resend our confirmation too until the host answers.
            let _ = socket.send(&frame_hello(&my_hello));
            if session_ready && !peer_confirmed {
                if let Some(tag) = confirm_tag {
                    let bytes = seal(&session.send, DIR_CLIENT, seq, &Packet::Confirm(tag));
                    seq = seq.wrapping_add(1);
                    let _ = socket.send(&bytes);
                }
            }
            crate::devlog::action(format!("hello sent {peer}"));
            last_hello = Instant::now();
        }
        if session_ready && last_ping.elapsed() > Duration::from_secs(1) {
            let value = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros() as u64)
                .unwrap_or(0);
            let bytes = seal(&session.send, DIR_CLIENT, seq, &Packet::Ping(value));
            seq = seq.wrapping_add(1);
            let _ = socket.send(&bytes);
            ping_sent_at = Some(Instant::now());
            last_ping = Instant::now();
        }
        let now_ms = run_start.elapsed().as_millis() as u64;
        sequencer.note_pictures(shared.decoded.load(Ordering::Relaxed));
        apply_recovery_note(&shared, &mut sequencer, &mut recovery_seen);
        if need_key.swap(false, Ordering::Relaxed) {
            sequencer.reset();
            pending.clear();
        }
        if shared.want_local_keyframe.swap(false, Ordering::Relaxed) {
            sequencer.reset();
            pending.clear();
        }
        pump_recovery_target(&mut sequencer, &mut pending, &frame_tx, now_ms, &mut stats.3);
        let needs_key = sequencer.needs_keyframe();
        if session_ready
            && !shared.steamvr_active.load(Ordering::Relaxed)
            && crate::frameseq::key_request_due(needs_key, key_request_in_flight, last_key_request.elapsed().as_millis())
        {
            // Last resort only: FEC, retransmit, and recovery run first. One
            // request stays in flight until a keyframe arrives or a second
            // passes, so a stall does not start a request storm (E81).
            let bytes = seal(&session.send, DIR_CLIENT, seq, &Packet::KeyRequest);
            seq = seq.wrapping_add(1);
            let _ = socket.send(&bytes);
            crate::devlog::action("keyframe request sent (last resort)");
            last_key_request = Instant::now();
            key_request_in_flight = true;
        }
        if !needs_key {
            key_request_in_flight = false;
        }
        // Feedback every ~50 ms (S2), once a session exists.
        if session_ready && last_feedback.elapsed() >= Duration::from_millis(50) {
            let decoded_now = shared.decoded.load(Ordering::Relaxed);
            let gradient = delay_baseline_us.unwrap_or(0);
            let feedback = Feedback {
                bytes_received: iv_bytes,
                shards_received: iv_shards,
                shards_lost: iv_lost,
                frames_repaired: iv_repaired,
                frames_lost: iv_lost_frames,
                delay_gradient_us: gradient as i32,
                decode_ms_x10: shared.decode_ms_x10.load(Ordering::Relaxed) as u16,
                decoder_queue: shared.decoder_depth.swap(0, Ordering::Relaxed).min(u16::MAX as usize) as u16,
                refresh_millihz: shared.refresh_millihz.load(Ordering::Relaxed) as u32,
                frames_decoded: (decoded_now - iv_decoded_start) as u32,
            };
            {
                let mut guard = shared.net_stats.lock().unwrap();
                let total = iv_shards + iv_lost;
                guard.loss_permille = if total > 0 { iv_lost * 1000 / total } else { 0 };
                guard.frames_repaired = iv_repaired;
                guard.frames_lost = iv_lost_frames;
                guard.decode_ms_x10 = feedback.decode_ms_x10 as u32;
                guard.bitrate_bps = (iv_bytes * 8 * 20) as u32;
                guard.decoded_fps = feedback.frames_decoded * 20;
            }
            iv_bytes = 0;
            iv_shards = 0;
            iv_lost = 0;
            iv_repaired = 0;
            iv_lost_frames = 0;
            iv_decoded_start = decoded_now;
            let bytes = seal(&session.send, DIR_CLIENT, seq, &Packet::Feedback(feedback));
            seq = seq.wrapping_add(1);
            let _ = socket.send(&bytes);
            last_feedback = Instant::now();
        }
        match socket.recv(&mut buf) {
            Ok(size_n) => {
                // A PC on a different protocol version: surface a clear message
                // instead of a silent decrypt failure.
                if is_version_mismatch(&buf[..size_n]) {
                    shared.incompatible.store(true, Ordering::Relaxed);
                    crate::devlog::action("host speaks an incompatible app version");
                    if release_if_quiet(&shared, saw_host, last_host_packet) {
                        return;
                    }
                    continue;
                }
                // HELLO is plaintext and carries the host ephemeral public.
                if is_hello_frame(&buf[..size_n]) {
                    let host_hello_bytes = hello_transcript_bytes(&buf[..size_n]).to_vec();
                    let hello = match parse_hello(&buf[..size_n]) {
                        Ok(hello) => hello,
                        Err(_) => continue,
                    };
                    shared.incompatible.store(false, Ordering::Relaxed);
                    if hello.height > 0 {
                        *shared.aspect.lock().unwrap() = hello.width as f32 / hello.height as f32;
                        *shared.picture.lock().unwrap() = (u32::from(hello.width), u32::from(hello.height));
                    }
                    if peer_nonce != Some(hello.nonce) {
                        let mut eph = client_eph_secret;
                        let secrets = match handshake::derive::<X25519>(
                            &Material {
                                role: Role::Client,
                                peer_public: hello.ephemeral_public,
                                host_nonce: &hello.nonce,
                                client_nonce: &my_nonce,
                                host_hello: &host_hello_bytes,
                                client_hello: &my_hello_bytes,
                                psk: &long_term,
                            },
                            &mut eph,
                        ) {
                            Some(secrets) => secrets,
                            None => {
                                // All-zero shared secret: a low-order or absent
                                // host ephemeral. Reject and wait for a valid HELLO.
                                crate::devlog::action("handshake rejected: invalid host ephemeral");
                                continue;
                            }
                        };
                        peer_nonce = Some(hello.nonce);
                        let (send_key, recv_key) = directional_keys(&secrets, Role::Client, Channel::Udp);
                        session = Session { send: send_key, recv: recv_key };
                        let (tcp_send, tcp_recv) = directional_keys(&secrets, Role::Client, Channel::Tcp);
                        tcp_session = Session { send: tcp_send, recv: tcp_recv };
                        session_ready = true;
                        confirm_tag = Some(confirmation_tag(&secrets.confirm_key));
                        peer_confirmed = false;
                        replay = ReplayWindow::new();
                        done.clear();
                        crate::devlog::action("forward-secret session derived");
                        if let Some(tag) = confirm_tag {
                            let bytes = seal(&session.send, DIR_CLIENT, seq, &Packet::Confirm(tag));
                            seq = seq.wrapping_add(1);
                            let _ = socket.send(&bytes);
                        }
                    }
                    if let Some(codec) = hello.codecs.first() {
                        shared.codec.store(*codec, Ordering::Relaxed);
                    }
                    last_host_packet = Instant::now();
                    saw_host = true;
                    continue;
                }
                if !session_ready {
                    if release_if_quiet(&shared, saw_host, last_host_packet) {
                        return;
                    }
                    continue;
                }
                let Some((pkt_seq, packet)) = open(&session.recv, DIR_HOST, &buf[..size_n]).ok() else {
                    decrypt_fail += 1;
                    if decrypt_fail <= 8 {
                        crate::devlog::action("decrypt fail");
                    }
                    if release_if_quiet(&shared, saw_host, last_host_packet) {
                        return;
                    }
                    continue;
                };
                if !replay.check_and_mark(pkt_seq) {
                    if release_if_quiet(&shared, saw_host, last_host_packet) {
                        return;
                    }
                    continue;
                }
                decrypt_ok += 1;
                last_host_packet = Instant::now();
                saw_host = true;
                shared.link.store(1, Ordering::Relaxed);
                if decrypt_ok == 1 {
                    crate::devlog::action("decrypt ok");
                }
                iv_bytes += size_n as u64;
                // One-way delay trend from inter-arrival spacing (no clock sync needed).
                let now = Instant::now();
                if let Some(prev) = last_arrival {
                    let delta = now.duration_since(prev).as_micros() as i64;
                    match delay_baseline_us {
                        None => delay_baseline_us = Some(0),
                        Some(base) => {
                            let drift = (delta - 5_000).clamp(-5_000, 20_000);
                            // Clamp the integrator: bursts arrive well under
                            // 5 ms apart, and an unbounded sum ran away to
                            // tens of seconds of phantom "delay gradient".
                            delay_baseline_us = Some((base + drift / 16).clamp(-5_000, 20_000));
                        }
                    }
                }
                last_arrival = Some(now);
                match packet {
                    Packet::Confirm(tag) => {
                        if let Some(mine) = confirm_tag {
                            if ct_eq(&tag, &mine) {
                                if !peer_confirmed {
                                    peer_confirmed = true;
                                    crate::devlog::action("host confirmed, input unblocked");
                                }
                            } else {
                                crate::devlog::action("confirmation mismatch from host");
                            }
                        }
                    }
                    Packet::Hello(hello) => {
                        // v3 HELLO is plaintext; a sealed one should not occur,
                        // but keep the codec hint harmless if it ever does.
                        if let Some(codec) = hello.codecs.first() {
                            shared.codec.store(*codec, Ordering::Relaxed);
                        }
                    }
                    Packet::Pong(_) => {
                        if let Some(sent) = ping_sent_at.take() {
                            let rtt = sent.elapsed().as_millis() as u32;
                            shared.net_stats.lock().unwrap().rtt_ms = rtt;
                        }
                    }
                    // Media is rendered to the headset, so it waits for the
                    // host's confirmation to be verified like input does.
                    Packet::CursorPos(cursor) if peer_confirmed => {
                        *shared.cursor.lock().unwrap() = Some(cursor);
                    }
                    Packet::Audio(audio) if peer_confirmed => {
                        if audio.stream_id == framedesktop_protocol::AUDIO_STREAM_PLAYBACK {
                            // Playback contract with the audio section:
                            // first_frame (u32 LE) followed by the payload
                            // (previous 5 ms repeated, then current 5 ms).
                            let mut message = audio.first_frame.to_le_bytes().to_vec();
                            message.extend_from_slice(&audio.data);
                            let _ = audio_tx.send(message);
                        }
                    }
                    Packet::Video(chunk) if peer_confirmed => {
                        iv_shards += 1;
                        if shared.steamvr_active.load(Ordering::Relaxed) {
                            continue;
                        }
                        let codec = shared.codec.load(Ordering::Relaxed);
                        if chunk.codec != codec && chunk.codec != CODEC_HEVC {
                            // Host announces the negotiated codec in HELLO;
                            // accept the frame codec when it changes.
                            shared.codec.store(chunk.codec, Ordering::Relaxed);
                        }
                        if done.contains(chunk.frame_id) {
                            continue;
                        }
                        if let Some(frame) = assemble(&mut partials, chunk, &mut iv_repaired, &mut iv_lost) {
                            done.finish(frame.frame_id);
                            stats.0 += 1;
                            if frame.width >= 2 && frame.height >= 2 {
                                *shared.picture.lock().unwrap() = (frame.width, frame.height);
                            }
                            let id = frame.frame_id;
                            let is_key = frame.keyframe;
                            let capture_us = frame.capture_us;
                            let recovery = frame.recovery;
                            if is_key {
                                stats.2 += 1;
                                if stats.2 == 1 {
                                    crate::devlog::action(format!("first complete keyframe id={id} bytes={}", frame.data.len()));
                                }
                            }
                            // Release strictly in frame-id order: the
                            // sequencer holds out-of-order completions
                            // for the reorder window and drops stale
                            // duplicates without breaking the stream.
                            // A recovery flag is the host's picture for a
                            // no-IDR loss: it is released across the gap.
                            pending.insert(id, frame);
                            let now_ms = run_start.elapsed().as_millis() as u64;
                            if recovery {
                                sequencer.note_recovery_start(id);
                            }
                            let ready = sequencer.offer(id, is_key, capture_us, now_ms);
                            release_ready(&mut sequencer, &mut pending, &frame_tx, ready, &mut stats.3);
                        }
                    }
                    _ => {}
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock || err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => crate::devlog::error(format!("recv: {err}")),
        }
        // Repair deadlines (`nack_ready`). A frame still incomplete at
        // 200 ms is loss.
        let now = Instant::now();
        let mut expired: Vec<u32> = Vec::new();
        for (frame_id, partial) in partials.iter_mut() {
            let age = now.duration_since(partial.started);
            if !partial.nacked && nack_ready(age.as_millis(), partial.last_shard.elapsed().as_millis(), partial.nacked) {
                let missing = missing_data_shards(partial);
                if !missing.is_empty() {
                    let nack = Packet::Nack(Nack { frame_id: *frame_id, missing });
                    let bytes = seal(&session.send, DIR_CLIENT, seq, &nack);
                    seq = seq.wrapping_add(1);
                    let _ = socket.send(&bytes);
                    partial.nacked = true;
                    crate::devlog::action(format!("nack frame {frame_id}"));
                }
            }
            if age >= Duration::from_millis(200) {
                expired.push(*frame_id);
            }
        }
        for frame_id in expired {
            done.finish(frame_id);
            if let Some(partial) = partials.remove(&frame_id) {
                stats.1 += 1;
                iv_lost_frames += 1;
                // True loss, counted once: shards that never arrived.
                iv_lost += missing_data_shards(&partial).len() as u32;
                let last_decoded = sequencer.last_presented().unwrap_or(0);
                send_lost(&socket, &session, &mut seq, frame_id, last_decoded);
                // Keep showing the last good picture; never reset the
                // decoder on a lost frame (its references must survive).
                // A host no-IDR notice keeps the following pictures
                // flowing. No notice still holds them for an IDR.
                let now_ms = run_start.elapsed().as_millis() as u64;
                match sequencer.on_loss(frame_id, now_ms) {
                    crate::frameseq::Loss::Ride => {
                        crate::devlog::action(format!("lost frame {frame_id}, riding recovery"));
                    }
                    crate::frameseq::Loss::BreakDuringWave => {
                        pending.clear();
                        crate::devlog::action(format!("lost frame {frame_id} during recovery, keyframe requested"));
                    }
                    crate::frameseq::Loss::Break => {
                        pending.clear();
                        crate::devlog::action(format!("lost frame {frame_id}, recovery requested"));
                    }
                }
                let _ = partial;
            }
        }
        // Reorder-window expiry: held frames whose reference never
        // completed are dropped stale (counted by the sequencer).
        // While a host recovery is armed, that gap is reported as a loss
        // and the held pictures wait for the recovery frame instead.
        {
            let now_ms = run_start.elapsed().as_millis() as u64;
            for dropped_id in sequencer.expire(now_ms) {
                pending.remove(&dropped_id);
                stats.3 += 1;
            }
            if let Some(frame_id) = sequencer.take_pending_loss() {
                let last_decoded = sequencer.last_presented().unwrap_or(0);
                send_lost(&socket, &session, &mut seq, frame_id, last_decoded);
                crate::devlog::action(format!("lost frame {frame_id}, riding recovery"));
            }
            if sequencer.poll_recovery(now_ms, frame_interval_ms(shared.refresh_millihz.load(Ordering::Relaxed))) {
                pending.clear();
                crate::devlog::action("loss recovery failed, keyframe requested");
            }
            pump_recovery_target(&mut sequencer, &mut pending, &frame_tx, now_ms, &mut stats.3);
            // Fold sequencer drops into the shared counter (the decode
            // thread adds its own latest-wins drops to the same total).
            let total = sequencer.stale_drops();
            if total > stale_synced {
                shared.stale_drops.fetch_add(total - stale_synced, Ordering::Relaxed);
                stale_synced = total;
            }
        }
        if last_summary.elapsed() >= Duration::from_secs(1) {
            crate::devlog::action(format!(
                "summary decoded={} pictures_out={} submitted={} decrypt_ok={decrypt_ok} decrypt_fail={decrypt_fail} complete={} incomplete={} keyframes={} skipped={} stale_drops={}",
                shared.decoded.load(Ordering::Relaxed),
                shared.pictures_out.load(Ordering::Relaxed),
                shared.submitted.load(Ordering::Relaxed),
                stats.0, stats.1, stats.2, stats.3,
                shared.stale_drops.load(Ordering::Relaxed)
            ));
            last_summary = Instant::now();
        }
        if release_if_quiet(&shared, saw_host, last_host_packet) {
            return;
        }
    }
}

fn apply_recovery_note(shared: &Shared, sequencer: &mut crate::frameseq::Sequencer, seen: &mut u64) {
    let note = match shared.recovery_note.lock() {
        Ok(guard) => *guard,
        Err(_) => return,
    };
    sequencer.set_host_recovery(note.mode);
    if note.frame_gen != *seen {
        *seen = note.frame_gen;
        if let Some(id) = note.frame_id {
            sequencer.note_recovery_start(id);
        }
    }
}

fn frame_interval_ms(refresh_millihz: usize) -> u64 {
    let mhz = if refresh_millihz == 0 { 144_000 } else { refresh_millihz as u64 };
    (1_000_000 / mhz.max(1)).max(1)
}

fn send_lost(socket: &UdpSocket, session: &Session, seq: &mut u64, frame_id: u32, last_decoded: u32) {
    let lost = Packet::Lost(Lost { frame_id, last_decoded });
    let bytes = seal(&session.send, DIR_CLIENT, *seq, &lost);
    *seq = seq.wrapping_add(1);
    let _ = socket.send(&bytes);
}

fn release_ready(
    sequencer: &mut crate::frameseq::Sequencer,
    pending: &mut HashMap<u32, Complete>,
    frame_tx: &std::sync::mpsc::SyncSender<Complete>,
    ids: Vec<u32>,
    skipped: &mut u64,
) {
    for release_id in ids {
        let Some(frame) = pending.remove(&release_id) else { continue };
        match frame_tx.try_send(frame) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                *skipped += 1;
                sequencer.reset();
                pending.clear();
                crate::devlog::action(format!("decode queue full, frame {release_id} dropped"));
                return;
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
    for id in sequencer.take_discarded() {
        if pending.remove(&id).is_some() {
            *skipped += 1;
        }
    }
}

fn pump_recovery_target(
    sequencer: &mut crate::frameseq::Sequencer,
    pending: &mut HashMap<u32, Complete>,
    frame_tx: &std::sync::mpsc::SyncSender<Complete>,
    now_ms: u64,
    skipped: &mut u64,
) {
    let Some(id) = sequencer.recovery_target() else { return };
    let Some(frame) = pending.get(&id) else { return };
    let capture_us = frame.capture_us;
    let keyframe = frame.keyframe;
    let ids = sequencer.offer(id, keyframe, capture_us, now_ms);
    release_ready(sequencer, pending, frame_tx, ids, skipped);
}

fn release_if_quiet(shared: &Shared, saw_host: bool, last_host_packet: Instant) -> bool {
    let quiet_for = if saw_host { Duration::from_secs(2) } else { Duration::from_secs(3) };
    if last_host_packet.elapsed() < quiet_for {
        return false;
    }
    shared.link.store(2, Ordering::Relaxed);
    crate::devlog::action("pc link quiet, stream released");
    true
}

fn missing_data_shards(partial: &Partial) -> Vec<u16> {
    let k = partial.meta.chunk_count;
    (0..k).filter(|index| !partial.shards.contains_key(index)).collect()
}

/// Assemble with parity recovery. Returns the frame once enough shards are
/// present; counts a repair when parity had to rebuild missing data.
fn assemble(
    partials: &mut HashMap<u32, Partial>,
    chunk: VideoChunk,
    repaired: &mut u32,
    _lost: &mut u32,
) -> Option<Complete> {
    let frame_id = chunk.frame_id;
    let total_shards = chunk.chunk_count + chunk.parity_count;
    if chunk.chunk_index >= total_shards || chunk.chunk_count == 0 {
        return None;
    }
    let entry = partials.entry(frame_id).or_insert_with(|| {
        // Drop stale partials far from the new frame.
        Partial {
            meta: chunk.clone(),
            shards: HashMap::new(),
            started: Instant::now(),
            last_shard: Instant::now(),
            nacked: false,
        }
    });
    if entry.meta.chunk_count != chunk.chunk_count {
        return None;
    }
    entry.last_shard = Instant::now();
    entry.shards.entry(chunk.chunk_index).or_insert_with(|| chunk.data.clone());
    let k = entry.meta.chunk_count as usize;
    let have_data = (0..chunk.chunk_count).filter(|i| entry.shards.contains_key(i)).count();
    let have_total = entry.shards.len();
    let meta = entry.meta.clone();
    if have_data < k && have_total < k {
        return None;
    }
    // Pad shards to a common even size for the parity decoder.
    let size = entry.shards.values().map(|v| v.len()).max().unwrap_or(0);
    let shards: Vec<(u16, Vec<u8>)> = entry
        .shards
        .iter()
        .map(|(index, bytes)| {
            let mut padded = bytes.clone();
            if !padded.is_empty() {
                padded.resize(size.max(2) & !1, 0);
            }
            (*index, padded)
        })
        .collect();
    let was_repaired = have_data < k;
    let data = fec_recover(&meta, &shards)?;
    partials.remove(&frame_id);
    if was_repaired {
        *repaired += 1;
        crate::devlog::action(format!("fec repaired frame {frame_id}"));
    }
    Some(Complete {
        frame_id,
        capture_us: meta.capture_us,
        width: u32::from(meta.width),
        height: u32::from(meta.height),
        keyframe: meta.flags & FLAG_KEYFRAME != 0,
        recovery: meta.flags & FLAG_RECOVERY != 0,
        codec: meta.codec,
        data,
    })
}

/// Rates the runtime has listed, millihertz. Empty until the XR session
/// enumerates them, which is after the stream thread has already started.
fn offered_rates(shared: &Shared) -> Vec<u32> {
    shared.refresh_rates.lock().map(|rates| rates.clone()).unwrap_or_default()
}

fn codec_list() -> String {
    crate::decode::capability_codecs().iter().map(|codec| codec.to_string()).collect::<Vec<_>>().join(",")
}

fn control_loop(peer: String, session: Session, shared: Arc<Shared>, stop: Arc<AtomicBool>, rx: Receiver<String>) {
    let addr = peer.clone();
    let mut stream = match TcpStream::connect(&addr) {
        Ok(stream) => stream,
        Err(err) => {
            crate::devlog::error(format!("control connect {addr}: {err}"));
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    crate::devlog::action(format!("control connected {addr}"));
    // `rates` lets the host follow any rate the runtime offers. Hosts that
    // predate it ignore the key. The stream starts before the XR session
    // lists those rates, so the first caps often has an empty list. The
    // host then ignores a report that is not a common panel rate (93 Hz).
    // A later caps with the real list is the same command the host already
    // handles.
    let mut sent_rates = offered_rates(&shared);
    let caps = crate::extras::caps_text(&codec_list(), shared.refresh_millihz.load(Ordering::Relaxed) as u32, &sent_rates);
    let mut send_seq = 1u64;
    if write_control(&mut stream, &session.send, DIR_CLIENT, &mut send_seq, &caps).is_err() {
        return;
    }
    crate::devlog::action("control caps sent");
    let mut read_buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut last_state_poll = Instant::now() - Duration::from_secs(5);
    while !stop.load(Ordering::Relaxed) {
        let offered = offered_rates(&shared);
        if let Some(next) = crate::extras::rates_to_resend(&sent_rates, &offered) {
            let refresh = shared.refresh_millihz.load(Ordering::Relaxed) as u32;
            let caps = crate::extras::caps_text(&codec_list(), refresh, &next);
            if write_control(&mut stream, &session.send, DIR_CLIENT, &mut send_seq, &caps).is_ok() {
                crate::devlog::action(format!("control caps resent rates {next:?} refresh {refresh}"));
                sent_rates = next;
            }
        }
        if last_state_poll.elapsed() >= Duration::from_secs(5) {
            let _ = write_control(&mut stream, &session.send, DIR_CLIENT, &mut send_seq, "cmd=vr_state_req");
            let _ = write_control(&mut stream, &session.send, DIR_CLIENT, &mut send_seq, "cmd=mic_state_req");
            last_state_poll = Instant::now();
        }
        while let Ok(text) = rx.try_recv() {
            if write_control(&mut stream, &session.send, DIR_CLIENT, &mut send_seq, &text).is_ok() && text != "cmd=stats" {
                crate::devlog::action("control command sent");
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                read_buf.extend_from_slice(&chunk[..n]);
                // Parse length-prefixed frames out of the buffer.
                loop {
                    if read_buf.len() < 4 {
                        break;
                    }
                    let len = u32::from_le_bytes(read_buf[0..4].try_into().unwrap()) as usize;
                    if len == 0 || len > 1_048_576 || read_buf.len() < 4 + len {
                        break;
                    }
                    let frame: Vec<u8> = read_buf.drain(..4 + len).skip(4).collect();
                    // Control frames live on the TCP channel. Opening them with
                    // the bare UDP `open` fails the AEAD on the channel byte and
                    // silently drops every host->client control message (monitor
                    // list, codec, cursor shape), which is how the cursor shape
                    // never reached the renderer.
                    if let Ok((_seq, Packet::Control(text))) = open_control(&session.recv, DIR_HOST, &frame) {
                        handle_control(&text, &shared);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock || err.kind() == std::io::ErrorKind::TimedOut => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return,
        }
    }
    use std::io::Read as _;
}

fn handle_control(text: &str, shared: &Arc<Shared>) {
    use framedesktop_protocol::control_get;
    match control_get(text, "cmd") {
        Some("monitors") => {
            let mut names = Vec::new();
            if let Some(list) = control_get(text, "list") {
                for item in list.split('|') {
                    let mut parts = item.split(':');
                    let _index = parts.next();
                    if let Some(name) = parts.next() {
                        let size = parts.next().unwrap_or("");
                        names.push(format!("{name} {size}"));
                    }
                }
            }
            *shared.monitors.lock().unwrap() = names;
            if let Some(selected) = control_get(text, "selected").and_then(|v| v.parse::<usize>().ok()) {
                if let Some(list) = control_get(text, "list") {
                    for item in list.split('|') {
                        let mut parts = item.split(':');
                        let index = parts.next().and_then(|v| v.parse::<usize>().ok());
                        let _name = parts.next();
                        let size = parts.next().unwrap_or("");
                        if index == Some(selected) {
                            if let Some(hz) = size.split('@').nth(1).and_then(|v| v.parse::<usize>().ok()) {
                                shared.monitor_hz.store(hz, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
            crate::devlog::action("control monitors received");
        }
        Some("codec") => {
            if let Some(codec) = control_get(text, "codec").and_then(|v| v.parse::<u8>().ok()) {
                shared.codec.store(codec, Ordering::Relaxed);
                shared.net_stats.lock().unwrap().codec = codec;
                crate::devlog::action(format!("control codec {codec}"));
            }
        }
        Some("cursor_shape") => {
            let parse = |key: &str| control_get(text, key).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
            let data = control_get(text, "data").and_then(framedesktop_protocol::unhex_bytes).unwrap_or_default();
            *shared.cursor_shape.lock().unwrap() = Some((
                parse("w") as u32,
                parse("h") as u32,
                parse("hotx") as i32,
                parse("hoty") as i32,
                data,
            ));
            crate::devlog::action("control cursor shape received");
        }
        Some("stats") => {
            *shared.host_stats.lock().unwrap() = text.to_string();
            if let Some(on) = framedesktop_protocol::control_get(text, "startup") {
                shared.host_startup.store(on == "1", Ordering::Relaxed);
                shared.host_flags_known.store(true, Ordering::Relaxed);
            }
            if let Some(on) = framedesktop_protocol::control_get(text, "show_fps") {
                shared.host_show_fps.store(on == "1", Ordering::Relaxed);
                shared.host_flags_known.store(true, Ordering::Relaxed);
            }
            if let Some(on) = framedesktop_protocol::control_get(text, "light_mode") {
                shared.host_light_mode.store(on == "1", Ordering::Relaxed);
                shared.host_light_known.store(true, Ordering::Relaxed);
            }
        }
        Some("show_stats") => {
            let on = control_get(text, "on").is_some_and(|v| v == "1" || v == "true");
            shared.show_stats_req.store(if on { 2 } else { 1 }, Ordering::Relaxed);
        }
        Some("vr_ack") => {
            let accepted = control_get(text, "accepted") == Some("1");
            let failed = control_get(text, "reason") == Some("launch_failed");
            if !accepted && failed && shared.steamvr_active.swap(false, Ordering::Relaxed) {
                shared.want_local_keyframe.store(true, Ordering::Relaxed);
                crate::devlog::action("steamvr launch failed, desktop resumed");
            }
        }
        Some("vr_state") => {
            if let Some(state) = control_get(text, "state") {
                *shared.vr_state.lock().unwrap() = state.to_string();
            }
            if let Some(running) = control_get(text, "vrserver") {
                shared.vr_server.store(running == "1", Ordering::Relaxed);
            }
            crate::devlog::action("control vr state received");
        }
        Some("recovery") => {
            if let Some((mode, frame)) = crate::frameseq::parse_recovery(text) {
                let mut note = shared.recovery_note.lock().unwrap();
                note.mode = Some(mode);
                if let Some(id) = frame {
                    note.frame_id = Some(id);
                    note.frame_gen = note.frame_gen.wrapping_add(1);
                }
                match mode {
                    crate::frameseq::HostRecovery::Invalidate => {
                        crate::devlog::action("host recovery invalidate");
                    }
                    crate::frameseq::HostRecovery::Wave(frames) => {
                        crate::devlog::action(format!("host recovery wave {frames}"));
                    }
                }
            }
        }
        Some("mic_route") => {
            let routed = control_get(text, "routed") == Some("1");
            let label = control_get(text, "label").unwrap_or("");
            *shared.mic_route.lock().unwrap() = if routed {
                format!("microphone routed to {label}")
            } else {
                "microphone not routed".to_string()
            };
            crate::devlog::action("control mic route received");
        }
        _ => {}
    }
}

fn decode_loop(rx: Receiver<Complete>, shared: Arc<Shared>, need_key: Arc<AtomicBool>, stop: Arc<AtomicBool>) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut decoder: Option<Decoder> = None;
    let mut size = (0u32, 0u32);
    let mut codec = CODEC_HEVC;
    let mut count = 0u64;
    while !stop.load(Ordering::Relaxed) {
        if shared.steamvr_active.load(Ordering::Relaxed) {
            // Step aside for PC VR (V1): close the iris decoder session.
            if decoder.is_some() {
                decoder = None;
                size = (0, 0);
                crate::devlog::action("decoder closed for PC VR handoff");
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        let started = Instant::now();
        // Latest-wins after a stall: if frames queued up while the
        // decoder was busy, everything before the newest keyframe in
        // the burst is stale — drop it and resynchronise there instead
        // of decoding a backlog of old video. Without a keyframe the
        // burst is a reference chain and must decode in full, in order.
        // The decoder is polled between frames as well. At 4 ms, two HEVC
        // pictures finishing in one wait at 144 fps left only the newer
        // shown and counted (E79).
        let first_frame = match rx.recv_timeout(Duration::from_millis(1)) {
            Ok(frame) => Some(frame),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Some(first) = first_frame {
            let mut burst = vec![first];
            while let Ok(extra) = rx.try_recv() {
                burst.push(extra);
            }
            let start = if burst.iter().any(|f| f.keyframe) {
                burst.iter().rposition(|f| f.keyframe).unwrap_or(0)
            } else {
                0
            };
            if start > 0 {
                shared.stale_drops.fetch_add(start as u64, Ordering::Relaxed);
                crate::devlog::action(format!("decode burst: dropped {start} stale frames to newest keyframe"));
            }
            for frame in burst.into_iter().skip(start) {
                codec = frame.codec;
                if frame.keyframe && (decoder.is_none() || size != (frame.width, frame.height) || decoder.as_ref().is_some_and(|d| d.codec() != codec)) {
                    decoder = None;
                    match Decoder::open_codec(frame.width, frame.height, codec) {
                        Ok(opened) => {
                            decoder = Some(opened);
                            size = (frame.width, frame.height);
                            shared.decoder_fault.store(crate::decodefault::DECODER_OK, Ordering::Relaxed);
                        }
                        Err(err) => {
                            shared.decoder_fault.store(crate::decodefault::fault_of(&err), Ordering::Relaxed);
                            crate::devlog::error(format!("decode open: {err}"));
                            need_key.store(true, Ordering::Relaxed);
                            continue;
                        }
                    }
                }
                let result = match decoder.as_mut() {
                    Some(decoder) => {
                        let before = decoder.frames_out();
                        let result = decoder.push(&frame.data, frame.keyframe);
                        shared.pictures_out.fetch_add(decoder.frames_out().saturating_sub(before), Ordering::Relaxed);
                        shared.decoder_depth.fetch_max(decoder.in_flight() as usize, Ordering::Relaxed);
                        result
                    }
                    None => continue,
                };
                store_decoded(&shared, &mut count, started, result, &mut decoder, &mut size, &need_key);
            }
        } else {
            // No new frame: service the decoder for pending output.
            let result = match decoder.as_mut() {
                Some(decoder) => {
                    let before = decoder.frames_out();
                    let result = decoder.service();
                    shared.pictures_out.fetch_add(decoder.frames_out().saturating_sub(before), Ordering::Relaxed);
                    result
                }
                None => continue,
            };
            store_decoded(&shared, &mut count, started, result, &mut decoder, &mut size, &need_key);
        }
    }
}

/// Handle one decoder output: publish it as the latest presented frame
/// (latest-wins at present: this slot only ever holds the newest), or
/// reset the decoder on error and ask for a keyframe.
fn store_decoded(
    shared: &Arc<Shared>,
    count: &mut u64,
    started: Instant,
    result: std::io::Result<Option<crate::decode::Nv12>>,
    decoder: &mut Option<Decoder>,
    size: &mut (u32, u32),
    need_key: &AtomicBool,
) {
    match result {
        Ok(Some(mut frame)) => {
            shared.decode_ms_x10.store((started.elapsed().as_micros() / 100) as usize, Ordering::Relaxed);
            *count += 1;
            frame.seq = *count;
            shared.decoded.store(*count, Ordering::Relaxed);
            if *count == 1 {
                let (min, max, mean) = frame.luma_stats();
                crate::devlog::action(format!(
                    "first decoded frame {}x{} stride={} luma min={min} max={max} mean={mean}",
                    frame.width, frame.height, frame.stride
                ));
            }
            *shared.picture.lock().unwrap() = (frame.width, frame.height);
            shared.net_stats.lock().unwrap().width = frame.width;
            shared.net_stats.lock().unwrap().height = frame.height;
            *shared.latest.lock().unwrap() = Some(frame);
        }
        Ok(None) => {}
        Err(err) => {
            crate::devlog::error(format!("decode: {err}"));
            crate::devlog::action("decoder reset, waiting for a keyframe");
            *decoder = None;
            *size = (0, 0);
            need_key.store(true, Ordering::Relaxed);
        }
    }
}

/// Asks for 4 MB. Linux caps the request at `rmem_max` and doubles it.
fn raise_receive_buffer(socket: &UdpSocket) -> i32 {
    use std::os::fd::AsRawFd;
    let fd = socket.as_raw_fd();
    let want: libc::c_int = 4 * 1024 * 1024;
    let mut got: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&want as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&mut got as *mut libc::c_int).cast(),
            &mut len,
        );
    }
    got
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
    crate::devlog::action(format!("discover peers {}", peers.join(",")));
    if let Some(ip) = peers.first() {
        return format!("{ip}:{}", framedesktop_protocol::PORT);
    }
    String::new()
}

#[derive(Clone, Debug)]
pub struct HostSight {
    pub id: String,
    pub name: String,
    pub addr: String,
}

/// Collect beaconing PCs. Does not dial. The list drops a PC that has
/// been quiet for a few seconds.
pub fn watch_beacons(stop: Arc<AtomicBool>, out: Arc<Mutex<Vec<HostSight>>>) {
    let listen = format!("0.0.0.0:{}", framedesktop_protocol::PORT);
    let socket = match UdpSocket::bind(&listen) {
        Ok(socket) => socket,
        Err(err) => {
            crate::devlog::error(format!("beacon listen {listen}: {err}"));
            return;
        }
    };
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
                    crate::devlog::action(format!("beacon saw {name} {addr}"));
                    seen.push((HostSight { id, name, addr }, Instant::now()));
                }
            } else {
                let ip = from.ip().to_string();
                if ip != ignored_from {
                    crate::devlog::action(format!("beacon ignored {size} bytes from {ip}"));
                    ignored_from = ip;
                }
            }
        }
        let now = Instant::now();
        let before = seen.len();
        seen.retain(|(_, at)| now.duration_since(*at) < Duration::from_secs(4));
        if seen.len() != before {
            let left = seen.iter().map(|(sight, _)| sight.addr.as_str()).collect::<Vec<_>>().join(",");
            crate::devlog::action(format!("beacon expired, list [{left}]"));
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
    fn keyframe_requests_are_coalesced_to_one_in_flight() {
        // First need: send. Then suppressed until a keyframe arrives or 1 s.
        assert!(crate::frameseq::key_request_due(true, false, 0));
        assert!(!crate::frameseq::key_request_due(true, true, 500), "one request stays in flight");
        assert!(crate::frameseq::key_request_due(true, true, 1000), "unless a second passes with no keyframe");
        assert!(!crate::frameseq::key_request_due(false, false, 5000), "no request when a keyframe is present");
        // A 3 s stall needing a keyframe throughout asks about once a second.
        let mut sends = 0;
        let mut in_flight = false;
        let mut since = 0u128;
        for _ in 0..600 {
            if crate::frameseq::key_request_due(true, in_flight, since) {
                sends += 1;
                in_flight = true;
                since = 0;
            } else {
                since += 5;
            }
        }
        assert!((3..=4).contains(&sends), "about one request a second, not a storm: {sends}");
    }

    #[test]
    fn a_frame_still_receiving_shards_is_not_resent() {
        assert!(!nack_ready(50, 5, false));
        assert!(!nack_ready(10, 10, false));
        assert!(nack_ready(15, 10, false));
        assert!(!nack_ready(100, 90, true));
    }

    #[test]
    fn arp_fallback_accepts_a_private_host_and_skips_the_access_point() {
        assert!(dongle_peer("192.168.0.20"));
        assert!(dongle_peer("10.1.2.20"));
        assert!(!dongle_peer("192.168.0.1"));
        assert!(!dongle_peer("192.0.2.10"));
        assert!(!dongle_peer("255.255.255.255"));
    }

    #[test]
    fn a_resend_can_land_before_the_reorder_window_drops_later_frames() {
        let round_trip_ms = 10;
        assert!(nack_ready(15, 10, false));
        assert!(15 + round_trip_ms < crate::frameseq::REORDER_WINDOW_MS as u128);
    }

    #[test]
    fn vr_ack_only_clears_steamvr_active_on_launch_failure() {
        let shared = Arc::new(Shared::new());
        shared.steamvr_active.store(true, Ordering::Relaxed);
        handle_control("cmd=vr_ack;launch_id=1;accepted=1", &shared);
        assert!(shared.steamvr_active.load(Ordering::Relaxed));
        assert!(!shared.want_local_keyframe.load(Ordering::Relaxed));

        handle_control("cmd=vr_ack;launch_id=2;accepted=0;reason=busy", &shared);
        assert!(shared.steamvr_active.load(Ordering::Relaxed), "duplicate click must not cancel active launch");

        handle_control("cmd=vr_ack;launch_id=3;accepted=0;reason=launch_failed", &shared);
        assert!(!shared.steamvr_active.load(Ordering::Relaxed), "failed launch resumes standalone desktop");
        assert!(shared.want_local_keyframe.load(Ordering::Relaxed));
    }
}
