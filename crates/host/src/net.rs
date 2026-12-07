//! UDP on the Frame dongle, protocol v2 (S1/S2/S3).
//!
//! Per-session keys are derived from HELLO nonces; sequence numbers are
//! 64-bit and never repeat under one key. Video frames carry Reed-Solomon
//! parity shards, the host keeps a 250 ms retransmit ring, and feedback
//! drives adaptive bitrate plus the token-bucket pacer (at most ~160 Mbit/s).

use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use framedesktop_protocol::handshake::{ct_eq, Dh};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{
    frame_hello, hello_payload, hello_transcript_bytes, is_hello_frame, is_version_mismatch,
    parse_hello, seal, AudioPacket, CursorPos, Hello, InputState, Packet, DIR_HOST,
    HELLO_FLAG_DONE_FILTER,
};

use crate::control::ControlHub;
use crate::encode::EncodedFrame;
use crate::input::{self, MonitorRect};
use crate::state;
use crate::stream_loop::push;

mod abr;
mod link;
#[cfg(test)]
mod link_tests;
mod outbox;
mod video;

use abr::{abr_from_retransmits, Abr, BackoffCtl, BACKOFF_DRAIN_FRAMES_X10};
use link::{HelloSeen, Link, Opened};
pub use outbox::PACE_CEILING_BPS;
use outbox::{flush, pacing_rate_bytes, raise_send_buffer, Datagram, Outbox, Stats, XorShift};
use video::{queue_video, resend, RingEntry};

/// Stream and control listen on every local adapter.
pub const DEFAULT_BIND: &str = "0.0.0.0:27500";

/// Builds a fresh host handshake HELLO: a new ephemeral X25519 key pair and
/// nonce, frozen for the session so its exact bytes bind the transcript.
/// Returns (ephemeral secret, HELLO, serialized HELLO payload), or `None` if
/// the OS RNG fails a draw. A failed draw MUST abort the session, never fall
/// back to a zero (and therefore fixed) ephemeral or nonce.
fn new_host_hello(width: u16, height: u16, codec: u8) -> Option<([u8; 32], Hello, Vec<u8>)> {
    let mut secret = [0u8; 32];
    if !crate::rng::os_random(&mut secret) {
        crate::devlog::error("RNG draw failed for host ephemeral; aborting session");
        return None;
    }
    let mut nonce = [0u8; 32];
    if !crate::rng::os_random(&mut nonce) {
        crate::devlog::error("RNG draw failed for host nonce; aborting session");
        return None;
    }
    let mut hello = Hello::new(DIR_HOST, width, height, nonce);
    hello.codecs = vec![codec];
    hello.ephemeral_public = X25519::public_from_secret(&secret);
    let bytes = hello_payload(&hello);
    Some((secret, hello, bytes))
}

/// Applies what a confirmed client's HELLO advertises: parity support,
/// software AV1 speed, codecs and refresh.
fn apply_client_hello(hello: &Hello, want_key: &AtomicBool, fresh: bool) {
    if hello.resume {
        want_key.store(true, Ordering::Relaxed);
        crate::devlog::action("client resumed after PC VR, keyframe armed");
    }
    let fec_safe = hello.flags & HELLO_FLAG_DONE_FILTER != 0;
    if state::CLIENT_FEC_SAFE.swap(fec_safe, Ordering::Relaxed) != fec_safe || fresh {
        crate::devlog::action(format!(
            "client parity {}",
            if fec_safe { "on" } else { "off" }
        ));
    }
    let soft_av1 = u32::from(hello.soft_av1_mpix);
    if state::HEADSET_AV1_SOFT_MPIX.swap(soft_av1, Ordering::Relaxed) != soft_av1 {
        crate::devlog::action(format!(
            "client AV1 software decode {soft_av1} Mpixel/s, cap {:?} fps",
            state::soft_av1_fps()
        ));
        crate::apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
    }
    if !hello.codecs.is_empty() {
        // Saved encoder when the headset listed it.
        // Otherwise H.264, then HEVC. AV1 only when chosen.
        let saved = state::CODEC.load(Ordering::Relaxed);
        let mut chosen = crate::control::negotiate_codec(saved, &hello.codecs);
        // `--dev` measurement only: the saved encoder stays the user's choice.
        if let Some(forced) = dev_codec().filter(|codec| hello.codecs.contains(codec)) {
            chosen = forced;
        }
        if chosen != state::CODEC.load(Ordering::Relaxed) {
            state::CODEC.store(chosen, Ordering::Relaxed);
            crate::devlog::action(format!("codec negotiated {chosen}"));
        }
    }
    if hello.refresh_millihz > 0 {
        crate::note_headset_hz(hello.refresh_millihz);
    }
}

/// Starts streaming to a newly attached client from a clean outbox and a keyframe.
fn attach_client(
    from: SocketAddr,
    outbox: &mut Outbox,
    skip_until_key: &mut bool,
    want_key: &AtomicBool,
    audio_started: &mut bool,
    audio_tx: &Sender<Vec<u8>>,
) {
    outbox.clear();
    *skip_until_key = true;
    want_key.store(true, Ordering::Relaxed);
    state::CLIENT_CONNECTED.store(true, Ordering::Relaxed);
    state::USER_PRESENT.store(true, Ordering::Relaxed);
    if let Ok(mut addr) = state::CLIENT_ADDR.lock() {
        *addr = from.to_string();
    }
    crate::hostsys::keep_awake(true);
    if !*audio_started {
        *audio_started = true;
        crate::audio::spawn(audio_tx.clone());
    }
    crate::devlog::action(format!("client hello {from}, keyframe forced"));
}

#[allow(clippy::too_many_arguments)]
pub fn serve(
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    geometry: Arc<Mutex<MonitorRect>>,
    want_key: Arc<AtomicBool>,
    bind: &str,
    video_rx: Receiver<EncodedFrame>,
    hub: Arc<ControlHub>,
) -> Result<()> {
    let socket = match UdpSocket::bind(bind) {
        Ok(socket) => socket,
        Err(err) => {
            crate::devlog::error(format!("bind {bind} failed: {err}"));
            return Err(err.into());
        }
    };
    socket.set_nonblocking(true)?;
    crate::devlog::action(format!("bind {bind}"));
    crate::devlog::action(format!("socket sndbuf {}", raise_send_buffer(&socket)));

    // Audio packets arrive from the WASAPI capture thread once connected.
    let (audio_tx, audio_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut audio_started = false;
    // Microphone uplink render (W9): renders into a user-chosen endpoint.
    let (mic_tx, mic_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    crate::micrender::spawn(mic_rx);
    let mut audio_index = 0u32;
    let mut audio_prev: Vec<u8> = Vec::new();

    // The OS CSPRNG must be healthy before any ephemeral key is drawn; a weak
    // or stuck RNG would undermine every session, so refuse to serve.
    if let Err(fault) = crate::rng::startup_health_check() {
        crate::devlog::error(format!(
            "RNG health check failed ({fault:?}); refusing to serve"
        ));
        return Err(anyhow::anyhow!("OS RNG unhealthy"));
    }
    let mut long_term = *hub.long_term.lock().unwrap();
    // Forward-secret handshake state. The ephemeral key, nonce and HELLO are
    // regenerated per client session; the long-term secret is only a PSK mixed
    // into the key schedule, never an AEAD key.
    let mut link = Link::default();
    let mut client: Option<SocketAddr> = None;
    let mut outbox = Outbox::new();
    let mut skip_until_key = true;
    let mut seq = 1u64;
    let mut frame_id = 1u32;
    let mut last_hello = Instant::now() - Duration::from_secs(3);
    let mut last_seen = Instant::now();
    let mut last_summary = Instant::now();
    let mut decrypt_log = Instant::now() - Duration::from_secs(3);
    let mut decrypt_since = 0u32;
    let mut stats = Stats::default();
    let mut abr = Abr::new();
    let loop_start = Instant::now();
    let mut backoff = BackoffCtl::new(0);
    let mut cong_wb_prev = 0u64;
    let mut cong_nack_prev = 0u64;
    let mut cong_retrans_prev = 0u64;
    let mut paced_frames = 0u64;
    let mut paced_retried = 0u64;
    let mut ring: VecDeque<RingEntry> = VecDeque::new();
    let mut prev_input = InputState::default();
    let mut last_cursor: Option<CursorPos> = None;
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    let drop_permille: u32 = if crate::devlog::requested() {
        std::env::var("FRAME_DESKTOP_DROP_PERMILLE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    } else {
        0
    };
    if drop_permille > 0 {
        crate::devlog::action(format!("dev drop injection {drop_permille} permille"));
    }
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        loop {
            match socket.recv_from(&mut buf) {
                Ok((size, from)) => {
                    // Windows loops the beacon's subnet broadcast back to this socket.
                    if is_own_beacon(&buf[..size]) {
                        continue;
                    }
                    let current = *hub.long_term.lock().unwrap();
                    if current != long_term {
                        long_term = current;
                        link = Link::default();
                        client = None;
                        crate::devlog::action("long-term secret replaced");
                    }
                    // A peer speaking a different protocol version: reject with a
                    // clear message rather than a silent decrypt failure.
                    if is_version_mismatch(&buf[..size]) {
                        state::PROTOCOL_MISMATCH.store(true, Ordering::Relaxed);
                        if decrypt_log.elapsed() >= Duration::from_secs(2) {
                            crate::devlog::action(format!(
                                "rejected {from}: incompatible app version"
                            ));
                            decrypt_log = Instant::now();
                        }
                        continue;
                    }
                    // HELLO is plaintext (no session key exists yet); it carries
                    // the peer's ephemeral public and bootstraps the handshake.
                    if is_hello_frame(&buf[..size]) {
                        let client_hello_bytes = hello_transcript_bytes(&buf[..size]).to_vec();
                        let hello = match parse_hello(&buf[..size]) {
                            Ok(hello) => hello,
                            Err(_) => {
                                stats.errors += 1;
                                continue;
                            }
                        };
                        hub.note_client_hello();
                        state::PROTOCOL_MISMATCH.store(false, Ordering::Relaxed);
                        let seen = link.on_hello(&hello, &client_hello_bytes, &long_term, || {
                            let monitor = *geometry.lock().unwrap();
                            new_host_hello(
                                monitor.width as u16,
                                monitor.height as u16,
                                state::CODEC.load(Ordering::Relaxed),
                            )
                        });
                        match seen {
                            HelloSeen::Keepalive => {
                                // Only a timed-out session re-attaches on a
                                // HELLO; an unauthenticated copy from another
                                // address must not redirect a live stream.
                                let fresh = client.is_none();
                                if client.is_some_and(|addr| addr != from) {
                                    continue;
                                }
                                client = Some(from);
                                apply_client_hello(&hello, &want_key, fresh);
                                push(&lines, format!("client {from}"));
                                if fresh {
                                    attach_client(
                                        from,
                                        &mut outbox,
                                        &mut skip_until_key,
                                        &want_key,
                                        &mut audio_started,
                                        &audio_tx,
                                    );
                                }
                            }
                            HelloSeen::Answer(host_hello) => {
                                // Our own confirmation waits for the client's, so
                                // the client opens its control channel only after
                                // the TCP keys below have been published.
                                let _ = socket.send_to(&frame_hello(&host_hello), from);
                                crate::devlog::action(format!(
                                    "client hello {from}, candidate session awaiting confirmation"
                                ));
                            }
                            HelloSeen::Rejected(reason) => {
                                crate::devlog::action(format!(
                                    "handshake rejected from {from}: {reason}"
                                ));
                            }
                        }
                        continue;
                    }
                    // Everything else is sealed. Only the confirmed session's
                    // packets are honored; a candidate's only promote it.
                    let packet = match link.open(&buf[..size]) {
                        Opened::Packet(packet) => packet,
                        Opened::Promoted => {
                            let Some(active) = link.active.as_ref() else {
                                continue;
                            };
                            // The control channel gets its own per-session TCP
                            // keys; the long-term secret is never an AEAD key.
                            *hub.session.lock().unwrap() = Some(active.tcp);
                            let bytes = seal(
                                &active.udp.send,
                                DIR_HOST,
                                seq,
                                &Packet::Confirm(active.tag),
                            );
                            seq = seq.wrapping_add(1);
                            let _ = socket.send_to(&bytes, from);
                            crate::devlog::action(format!(
                                "client confirmed {from}, forward-secret session installed"
                            ));
                            client = Some(from);
                            last_seen = Instant::now();
                            apply_client_hello(&active.client, &want_key, true);
                            push(&lines, format!("client {from}"));
                            // The outbox holds datagrams sealed under the
                            // replaced keys, so the new session starts clean.
                            attach_client(
                                from,
                                &mut outbox,
                                &mut skip_until_key,
                                &want_key,
                                &mut audio_started,
                                &audio_tx,
                            );
                            continue;
                        }
                        Opened::Pending => continue,
                        Opened::Replay(pkt_seq) => {
                            crate::devlog::action(format!("replay dropped seq={pkt_seq}"));
                            continue;
                        }
                        Opened::ConfirmMismatch => {
                            crate::devlog::action("confirmation mismatch from client");
                            continue;
                        }
                        Opened::Undecryptable => {
                            stats.errors += 1;
                            decrypt_since = decrypt_since.saturating_add(1);
                            if decrypt_log.elapsed() >= Duration::from_secs(2) {
                                crate::devlog::action(format!(
                                    "decrypt failure from {from} x{decrypt_since}"
                                ));
                                decrypt_since = 0;
                                decrypt_log = Instant::now();
                            }
                            continue;
                        }
                    };
                    let Some((session, mine)) =
                        link.active.as_ref().map(|active| (active.udp, active.tag))
                    else {
                        continue;
                    };
                    last_seen = Instant::now();
                    match packet {
                        Packet::Confirm(tag) => {
                            if ct_eq(&tag, &mine) {
                                // Echo our confirmation so a client that lost
                                // the first one (and is therefore resending
                                // its own) still receives ours.
                                let bytes =
                                    seal(&session.send, DIR_HOST, seq, &Packet::Confirm(mine));
                                seq = seq.wrapping_add(1);
                                let _ = socket.send_to(&bytes, from);
                            } else {
                                crate::devlog::action("confirmation mismatch from client");
                            }
                        }
                        Packet::KeyRequest => {
                            stats.key_requests += 1;
                            want_key.store(true, Ordering::Relaxed);
                            crate::devlog::action(format!(
                                "keyframe request (last resort) from {from}"
                            ));
                        }
                        Packet::Feedback(feedback) => {
                            abr.on_feedback(&feedback);
                            crate::linkstats::note_feedback(&feedback);
                            stats.fec_repairs += feedback.frames_repaired as u64;
                            stats.client_decoded += u64::from(feedback.frames_decoded);
                            stats.client_lost += u64::from(feedback.frames_lost);
                            stats.decode_ms_x10_max =
                                stats.decode_ms_x10_max.max(feedback.decode_ms_x10);
                            stats.decoder_queue_max =
                                stats.decoder_queue_max.max(feedback.decoder_queue);
                        }
                        Packet::Nack(nack) => {
                            stats.nacks += 1;
                            let resent = resend(&mut outbox, &ring, &nack, &session, &mut seq);
                            stats.retransmits += resent as u64;
                            if resent > 0 {
                                crate::devlog::action(format!(
                                    "retransmit frame {} shards={}",
                                    nack.frame_id, resent
                                ));
                            }
                        }
                        Packet::Lost(lost) => {
                            state::WANT_RECOVERY.store(true, Ordering::Relaxed);
                            crate::devlog::action(format!(
                                "lost frame {} last_decoded={} recovery requested",
                                lost.frame_id, lost.last_decoded
                            ));
                        }
                        // Microphone audio is routed to a real output device, so
                        // it waits for the peer's confirmation like other media.
                        Packet::Audio(audio) => {
                            if audio.stream_id == framedesktop_protocol::AUDIO_STREAM_MIC {
                                let mut message = audio.first_frame.to_le_bytes().to_vec();
                                message.extend_from_slice(&audio.data);
                                let _ = mic_tx.send(message);
                            }
                        }
                        Packet::Ping(value) => {
                            let bytes = seal(&session.send, DIR_HOST, seq, &Packet::Pong(value));
                            seq = seq.wrapping_add(1);
                            let _ = socket.send_to(&bytes, from);
                        }
                        // Input is injected into the real desktop, so it is
                        // refused until the peer's confirmation has been verified.
                        Packet::Input(input) => {
                            let monitor = *geometry.lock().unwrap();
                            if let Err(err) = input::apply_input(monitor, &input, &mut prev_input) {
                                stats.errors += 1;
                                crate::devlog::error(format!("input state: {err:#}"));
                            }
                        }
                        Packet::Mouse(mouse) => {
                            let monitor = *geometry.lock().unwrap();
                            match input::apply_mouse(monitor, &mouse) {
                                Ok(()) => crate::devlog::action(format!(
                                    "input injected mouse {},{}",
                                    mouse.x, mouse.y
                                )),
                                Err(err) => {
                                    stats.errors += 1;
                                    crate::devlog::error(format!("input mouse: {err:#}"));
                                }
                            }
                        }
                        Packet::Button(button) => match input::apply_button(&button) {
                            Ok(()) => crate::devlog::action(format!(
                                "input injected button {} down={}",
                                button.button, button.down
                            )),
                            Err(err) => {
                                stats.errors += 1;
                                crate::devlog::error(format!("input button: {err:#}"));
                            }
                        },
                        Packet::Wheel(wheel) => match input::apply_wheel(&wheel) {
                            Ok(()) => crate::devlog::action(format!(
                                "input injected wheel {} h={}",
                                wheel.delta, wheel.h_delta
                            )),
                            Err(err) => {
                                stats.errors += 1;
                                crate::devlog::error(format!("input wheel: {err:#}"));
                            }
                        },
                        _ => {}
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => {
                    stats.errors += 1;
                    crate::devlog::error(format!("recv: {err}"));
                    break;
                }
            }
        }
        // Disconnect housekeeping: restore PC state after 5 s of silence.
        if state::CLIENT_CONNECTED.load(Ordering::Relaxed)
            && last_seen.elapsed() > Duration::from_secs(5)
        {
            state::CLIENT_CONNECTED.store(false, Ordering::Relaxed);
            state::USER_PRESENT.store(true, Ordering::Relaxed);
            if let Ok(mut addr) = state::CLIENT_ADDR.lock() {
                addr.clear();
            }
            client = None;
            crate::hostsys::keep_awake(false);
            if hub
                .settings
                .lock()
                .map(|s| s.flag("lock_on_disconnect"))
                .unwrap_or(false)
            {
                crate::hostsys::lock_workstation();
            }
            crate::devlog::action("client timeout, pc state restored");
        }
        // Media only ever goes out under the confirmed session; a client
        // address is only set once one exists.
        let session = link.session().filter(|_| client.is_some());
        if let (Some(addr), Some(session), Some(active)) = (client, session, link.active.as_ref()) {
            if last_hello.elapsed() >= Duration::from_secs(1) {
                // Plaintext HELLO carrying our frozen ephemeral public. It must
                // be the exact bytes used in the transcript, so we resend the
                // frozen HELLO rather than rebuilding it.
                let _ = socket.send_to(&frame_hello(&active.host_hello), addr);
                last_hello = Instant::now();
            }
            // Cursor position packets (Q4 step 2), sent on change.
            let current_cursor = state::CURSOR.lock().ok().and_then(|g| g.clone());
            if current_cursor != last_cursor {
                if let Some(cursor) = &current_cursor {
                    let bytes = seal(
                        &session.send,
                        DIR_HOST,
                        seq,
                        &Packet::CursorPos(cursor.clone()),
                    );
                    seq = seq.wrapping_add(1);
                    outbox.push_front(Datagram {
                        bytes,
                        end: None,
                        video: None,
                    });
                }
                last_cursor = current_cursor;
            }
        }
        // Audio goes out promptly, ahead of queued video.
        if let (Some(addr), Some(session)) = (client, session) {
            while let Ok(pcm) = audio_rx.try_recv() {
                let mut payload = audio_prev.clone();
                payload.extend_from_slice(&pcm);
                audio_prev = pcm;
                let packet = Packet::Audio(AudioPacket {
                    stream_id: framedesktop_protocol::AUDIO_STREAM_PLAYBACK,
                    codec: 0,
                    flags: framedesktop_protocol::AUDIO_FLAG_REDUNDANCY,
                    channels: 2,
                    first_frame: audio_index.wrapping_mul(240),
                    capture_us: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_micros() as u64)
                        .unwrap_or(0),
                    data: payload,
                });
                audio_index = audio_index.wrapping_add(1);
                let bytes = seal(&session.send, DIR_HOST, seq, &packet);
                seq = seq.wrapping_add(1);
                let _ = socket.send_to(&bytes, addr);
            }
        }
        while let Ok(frame) = video_rx.try_recv() {
            // No video until a client is connected and its confirmation has
            // been verified (media before confirmation would leak the desktop
            // to an unauthenticated peer).
            let Some(session) = session else {
                if frame.keyframe {
                    crate::devlog::action(format!(
                        "keyframe skipped bytes={} not confirmed",
                        frame.data.len()
                    ));
                }
                continue;
            };
            // Backpressure is applied on the capture side (it skips encode
            // while the outbox is deep). Here an encoded frame is never
            // discarded: dropping a P-frame would force a keyframe (S1).
            if skip_until_key && !frame.keyframe {
                continue;
            }
            skip_until_key = false;
            let ring_frame = queue_video(&mut outbox, &session, &mut seq, &mut frame_id, &frame);
            ring.push_back(RingEntry {
                at: Instant::now(),
                chunks: ring_frame,
            });
            while ring
                .front()
                .is_some_and(|entry| entry.at.elapsed() > Duration::from_millis(250))
            {
                ring.pop_front();
            }
        }
        let blocked = if let Some(addr) = client {
            flush(&socket, addr, &mut outbox, &mut stats, &mut rng, drop_permille)
        } else {
            false
        };
        // Fast congestion response (E83), between the 1 Hz retransmit controller
        // and the 50 ms feedback one. The backlog is measured as drain time at
        // the real pacing rate, so a stretched or keyframe-sized frame draining
        // through does not look like congestion; only a backlog that stays deep
        // with a corroborating link signal (a blocked socket, would_block, a
        // NACK, loss) backs the rate off, and then only once per cooldown.
        if client.is_some() {
            let now_ms = loop_start.elapsed().as_millis() as u64;
            let fps = state::TARGET_FPS.load(Ordering::Relaxed).max(1);
            let interval_ms = u64::from(1000 / fps.max(1));
            let cap = state::BITRATE_CAP_BPS.load(Ordering::Relaxed).max(1);
            let current = state::BITRATE_BPS.load(Ordering::Relaxed);
            let rate = pacing_rate_bytes().max(1.0);
            let drain_ms = (outbox.queued_bytes as f64 * 1000.0 / rate) as u64;
            let wb_delta = stats.would_block.saturating_sub(cong_wb_prev);
            let nack_delta = stats.nacks.saturating_sub(cong_nack_prev);
            let retrans_delta = stats.retransmits.saturating_sub(cong_retrans_prev);
            cong_wb_prev = stats.would_block;
            cong_nack_prev = stats.nacks;
            cong_retrans_prev = stats.retransmits;
            let corroborated = blocked
                || wb_delta > 0
                || nack_delta > 0
                || retrans_delta > 0
                || state::LOSS_PERMILLE.load(Ordering::Relaxed) > 0;
            let step = backoff.step(now_ms, current, cap, drain_ms, interval_ms, corroborated);
            state::PACE_FLOOR_BPS.store(step.pace_floor, Ordering::Relaxed);
            if step.bitrate != current {
                state::BITRATE_BPS.store(step.bitrate, Ordering::Relaxed);
                abr.bitrate = step.bitrate;
            }
            if step.backed_off {
                crate::devlog::action(format!(
                    "congestion backoff bitrate={} drain_ms={drain_ms} backlog={} blocked={blocked}",
                    step.bitrate, outbox.queued_bytes
                ));
            }
            // Latest-frame-wins: on a real stall (socket blocked) with the queue
            // staying deep, shed whole un-started older frames so latency does not
            // pile up, then force a recovery the next picture can reference (the
            // shed frame never reaches the client's decoder).
            if blocked && drain_ms > interval_ms * BACKOFF_DRAIN_FRAMES_X10 / 10 {
                let dropped = outbox.drop_stale_frames(frame_id.wrapping_sub(1));
                if !dropped.is_empty() {
                    state::WANT_RECOVERY.store(true, Ordering::Relaxed);
                    crate::devlog::action(format!(
                        "stale frames dropped {} recovery requested",
                        dropped.len()
                    ));
                }
            }
        }
        if last_summary.elapsed() >= Duration::from_secs(1) {
            let text = format!(
                "frames_sent={} bytes={} errors={} retransmits={} fec_repaired={} bitrate={} backlog={} would_block={} client_decoded={} client_lost={} key_requests={} decode_ms_max={:.1} decoder_queue_max={} shards_sent={} nacks={}",
                stats.frames_sent,
                stats.bytes,
                stats.errors,
                stats.retransmits,
                stats.fec_repairs,
                state::BITRATE_BPS.load(Ordering::Relaxed),
                outbox.queued_bytes,
                stats.would_block,
                stats.client_decoded,
                stats.client_lost,
                stats.key_requests,
                f32::from(stats.decode_ms_x10_max) / 10.0,
                stats.decoder_queue_max,
                stats.shards_sent,
                stats.nacks
            );
            stats.decode_ms_x10_max = 0;
            stats.decoder_queue_max = 0;
            let frames_now = stats.frames_sent;
            let retried_now = stats.retransmits;
            let cap = state::BITRATE_CAP_BPS.load(Ordering::Relaxed).max(1);
            let current = state::BITRATE_BPS.load(Ordering::Relaxed);
            let next = abr_from_retransmits(
                current,
                cap,
                frames_now.saturating_sub(paced_frames),
                retried_now.saturating_sub(paced_retried),
            );
            if next != current {
                let frames = frames_now.saturating_sub(paced_frames).max(1);
                let per = retried_now.saturating_sub(paced_retried) / frames;
                state::BITRATE_BPS.store(next, Ordering::Relaxed);
                abr.bitrate = next;
                crate::devlog::action(format!("abr link bitrate={next} retried_per_frame={per}"));
            }
            paced_frames = frames_now;
            paced_retried = retried_now;
            crate::linkstats::record_second(crate::linkstats::Totals {
                frames_sent: stats.frames_sent,
                bytes: stats.bytes,
                shards_sent: Some(stats.shards_sent),
                nacks: Some(stats.nacks),
                resent: stats.retransmits,
                fec_repairs: stats.fec_repairs,
                would_block: stats.would_block,
                errors: stats.errors,
                backlog_bytes: outbox.queued_bytes as u64,
            });
            let capture_us = crate::linkstats::snapshot()
                .last
                .and_then(|second| second.capture_to_send)
                .map(|timing| timing.avg_us);
            let text = state::with_headset_fields(
                &text,
                state::BITRATE_CAP_BPS.load(Ordering::Relaxed),
                capture_us,
            );
            crate::devlog::action(format!("summary {text}"));
            state::set_stats(text);
            if let Some(Some(sent)) = crate::linkstats::snapshot()
                .last
                .map(|second| second.capture_to_send)
            {
                crate::devlog::action(format!(
                    "capture_to_send us avg={} max={}",
                    sent.avg_us, sent.max_us
                ));
            }
            push(&lines, format!("frames {}", stats.frames_sent));
            last_summary = Instant::now();
        }
        // Safety IDR only when no feedback has arrived for 30 s (S1 part 5).
        if client.is_some() && abr.last_feedback.elapsed() > Duration::from_secs(30) {
            want_key.store(true, Ordering::Relaxed);
            abr.last_feedback = Instant::now();
            crate::devlog::action("safety keyframe after 30s without feedback");
        }
        let nap = if outbox.queue.is_empty() {
            1000
        } else if blocked {
            // The dongle has not taken the last datagram. Waiting here keeps
            // the rest in the paced queue instead of spinning on WouldBlock.
            500
        } else {
            0
        };
        if nap == 0 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_micros(nap));
        }
    }
    crate::hostsys::keep_awake(false);
    Ok(())
}

fn dev_codec() -> Option<u8> {
    crate::devknob::dev_knob("FRAME_DESKTOP_CODEC").and_then(|v| u8::try_from(v).ok())
}

/// A plaintext host beacon, which no client sends.
fn is_own_beacon(datagram: &[u8]) -> bool {
    framedesktop_protocol::parse_beacon(datagram).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use framedesktop_protocol::DIR_CLIENT;

    #[test]
    fn the_looped_back_beacon_is_not_a_decrypt_failure() {
        assert!(is_own_beacon(&framedesktop_protocol::beacon(
            "0123456789abcdef",
            "ROOT"
        )));
        let key = [7u8; 32];
        let sealed = seal(&key, DIR_CLIENT, 1, &Packet::KeyRequest);
        assert!(!is_own_beacon(&sealed));
    }
}
