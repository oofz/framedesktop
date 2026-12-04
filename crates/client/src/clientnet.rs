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
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, Sender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use framedesktop_protocol::handshake::{
    self, confirmation_tag, ct_eq, directional_keys, Channel, Dh, Material, Role,
};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{
    frame_hello, hello_payload, hello_transcript_bytes, is_hello_frame, is_version_mismatch, open,
    parse_hello, seal, Feedback, Hello, Lost, Nack, Packet, ReplayWindow, Session, CODEC_HEVC,
    DIR_CLIENT, DIR_HOST, HELLO_FLAG_DONE_FILTER,
};

mod control;
mod decode_worker;
mod discovery;
mod donefilter;
mod reassembly;
mod shared;

use control::control_loop;
use decode_worker::decode_loop;
pub use discovery::{discover_host, watch_beacons, HostSight};
use reassembly::{assemble, missing_data_shards, nack_ready, Complete, Partial};
pub use shared::{Out, Shared};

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
        crate::devlog::error(format!(
            "RNG health check failed ({fault:?}); refusing to connect"
        ));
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
    let mut session = Session {
        send: [0u8; 32],
        recv: [0u8; 32],
    };
    // The TCP control channel's own per-session keys, handed to the control
    // thread once the handshake completes. Never the long-term secret.
    let mut tcp_session = Session {
        send: [0u8; 32],
        recv: [0u8; 32],
    };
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
            if next != peer && socket.connect(&next).is_ok() {
                peer = next;
                crate::devlog::action(format!("socket connect {peer}"));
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
            && crate::frameseq::key_request_due(
                needs_key,
                key_request_in_flight,
                last_key_request.elapsed().as_millis(),
            )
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
                decoder_queue: shared
                    .decoder_depth
                    .swap(0, Ordering::Relaxed)
                    .min(u16::MAX as usize) as u16,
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
                        *shared.picture.lock().unwrap() =
                            (u32::from(hello.width), u32::from(hello.height));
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
                        let (send_key, recv_key) =
                            directional_keys(&secrets, Role::Client, Channel::Udp);
                        session = Session {
                            send: send_key,
                            recv: recv_key,
                        };
                        let (tcp_send, tcp_recv) =
                            directional_keys(&secrets, Role::Client, Channel::Tcp);
                        tcp_session = Session {
                            send: tcp_send,
                            recv: tcp_recv,
                        };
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
                let Some((pkt_seq, packet)) = open(&session.recv, DIR_HOST, &buf[..size_n]).ok()
                else {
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
                        if let Some(frame) =
                            assemble(&mut partials, chunk, &mut iv_repaired, &mut iv_lost)
                        {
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
                                    crate::devlog::action(format!(
                                        "first complete keyframe id={id} bytes={}",
                                        frame.data.len()
                                    ));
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
                            release_ready(
                                &mut sequencer,
                                &mut pending,
                                &frame_tx,
                                ready,
                                &mut stats.3,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) => crate::devlog::error(format!("recv: {err}")),
        }
        // Repair deadlines (`nack_ready`). A frame still incomplete at
        // 200 ms is loss.
        let now = Instant::now();
        let mut expired: Vec<u32> = Vec::new();
        for (frame_id, partial) in partials.iter_mut() {
            let age = now.duration_since(partial.started);
            if !partial.nacked
                && nack_ready(
                    age.as_millis(),
                    partial.last_shard.elapsed().as_millis(),
                    partial.nacked,
                )
            {
                let missing = missing_data_shards(partial);
                if !missing.is_empty() {
                    let nack = Packet::Nack(Nack {
                        frame_id: *frame_id,
                        missing,
                    });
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
                        crate::devlog::action(format!(
                            "lost frame {frame_id} during recovery, keyframe requested"
                        ));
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
            if sequencer.poll_recovery(
                now_ms,
                frame_interval_ms(shared.refresh_millihz.load(Ordering::Relaxed)),
            ) {
                pending.clear();
                crate::devlog::action("loss recovery failed, keyframe requested");
            }
            pump_recovery_target(&mut sequencer, &mut pending, &frame_tx, now_ms, &mut stats.3);
            // Fold sequencer drops into the shared counter (the decode
            // thread adds its own latest-wins drops to the same total).
            let total = sequencer.stale_drops();
            if total > stale_synced {
                shared
                    .stale_drops
                    .fetch_add(total - stale_synced, Ordering::Relaxed);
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

fn apply_recovery_note(
    shared: &Shared,
    sequencer: &mut crate::frameseq::Sequencer,
    seen: &mut u64,
) {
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
    let mhz = if refresh_millihz == 0 {
        144_000
    } else {
        refresh_millihz as u64
    };
    (1_000_000 / mhz.max(1)).max(1)
}

fn send_lost(
    socket: &UdpSocket,
    session: &Session,
    seq: &mut u64,
    frame_id: u32,
    last_decoded: u32,
) {
    let lost = Packet::Lost(Lost {
        frame_id,
        last_decoded,
    });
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
        let Some(frame) = pending.remove(&release_id) else {
            continue;
        };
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
    let Some(id) = sequencer.recovery_target() else {
        return;
    };
    let Some(frame) = pending.get(&id) else {
        return;
    };
    let capture_us = frame.capture_us;
    let keyframe = frame.keyframe;
    let ids = sequencer.offer(id, keyframe, capture_us, now_ms);
    release_ready(sequencer, pending, frame_tx, ids, skipped);
}

fn release_if_quiet(shared: &Shared, saw_host: bool, last_host_packet: Instant) -> bool {
    let quiet_for = if saw_host {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(3)
    };
    if last_host_packet.elapsed() < quiet_for {
        return false;
    }
    shared.link.store(2, Ordering::Relaxed);
    crate::devlog::action("pc link quiet, stream released");
    true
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
