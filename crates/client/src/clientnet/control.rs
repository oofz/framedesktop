//! Encrypted TCP control channel loop and host control message dispatch.

use std::io::Read as _;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use framedesktop_protocol::{open_control, write_control, Packet, Session, DIR_CLIENT, DIR_HOST};

use super::shared::Shared;

/// Rates the runtime has listed, millihertz. Empty until the XR session
/// enumerates them, which is after the stream thread has already started.
fn offered_rates(shared: &Shared) -> Vec<u32> {
    shared
        .refresh_rates
        .lock()
        .map(|rates| rates.clone())
        .unwrap_or_default()
}

fn codec_list() -> String {
    crate::decode::capability_codecs()
        .iter()
        .map(|codec| codec.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn control_loop(
    peer: String,
    session: Session,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    rx: Receiver<String>,
) {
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
    let caps = crate::extras::caps_text(
        &codec_list(),
        shared.refresh_millihz.load(Ordering::Relaxed) as u32,
        &sent_rates,
    );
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
                crate::devlog::action(format!(
                    "control caps resent rates {next:?} refresh {refresh}"
                ));
                sent_rates = next;
            }
        }
        if last_state_poll.elapsed() >= Duration::from_secs(5) {
            let _ = write_control(
                &mut stream,
                &session.send,
                DIR_CLIENT,
                &mut send_seq,
                "cmd=vr_state_req",
            );
            let _ = write_control(
                &mut stream,
                &session.send,
                DIR_CLIENT,
                &mut send_seq,
                "cmd=mic_state_req",
            );
            last_state_poll = Instant::now();
        }
        while let Ok(text) = rx.try_recv() {
            if write_control(&mut stream, &session.send, DIR_CLIENT, &mut send_seq, &text).is_ok()
                && text != "cmd=stats"
            {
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
                    if let Ok((_seq, Packet::Control(text))) =
                        open_control(&session.recv, DIR_HOST, &frame)
                    {
                        handle_control(&text, &shared);
                    }
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return,
        }
    }
}

pub(super) fn handle_control(text: &str, shared: &Arc<Shared>) {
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
            if let Some(selected) =
                control_get(text, "selected").and_then(|v| v.parse::<usize>().ok())
            {
                if let Some(list) = control_get(text, "list") {
                    for item in list.split('|') {
                        let mut parts = item.split(':');
                        let index = parts.next().and_then(|v| v.parse::<usize>().ok());
                        let _name = parts.next();
                        let size = parts.next().unwrap_or("");
                        if index == Some(selected) {
                            if let Some(hz) =
                                size.split('@').nth(1).and_then(|v| v.parse::<usize>().ok())
                            {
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
            let parse = |key: &str| {
                control_get(text, key)
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0)
            };
            let data = control_get(text, "data")
                .and_then(framedesktop_protocol::unhex_bytes)
                .unwrap_or_default();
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
            shared
                .show_stats_req
                .store(if on { 2 } else { 1 }, Ordering::Relaxed);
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
                if state == "launching" && !shared.steamvr_active.swap(true, Ordering::Relaxed) {
                    crate::devlog::action("host launching steamvr, client stepping aside");
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vr_ack_only_clears_steamvr_active_on_launch_failure() {
        let shared = Arc::new(Shared::new());
        shared.steamvr_active.store(true, Ordering::Relaxed);
        handle_control("cmd=vr_ack;launch_id=1;accepted=1", &shared);
        assert!(shared.steamvr_active.load(Ordering::Relaxed));
        assert!(!shared.want_local_keyframe.load(Ordering::Relaxed));

        handle_control("cmd=vr_ack;launch_id=2;accepted=0;reason=busy", &shared);
        assert!(
            shared.steamvr_active.load(Ordering::Relaxed),
            "duplicate click must not cancel active launch"
        );

        handle_control(
            "cmd=vr_ack;launch_id=3;accepted=0;reason=launch_failed",
            &shared,
        );
        assert!(
            !shared.steamvr_active.load(Ordering::Relaxed),
            "failed launch resumes standalone desktop"
        );
        assert!(shared.want_local_keyframe.load(Ordering::Relaxed));
    }

    #[test]
    fn vr_state_launching_from_host_steps_client_aside() {
        let shared = Arc::new(Shared::new());
        assert!(!shared.steamvr_active.load(Ordering::Relaxed));
        handle_control("cmd=vr_state;state=desktop;vrserver=0;launch_id=0", &shared);
        assert!(!shared.steamvr_active.load(Ordering::Relaxed));
        handle_control("cmd=vr_state;state=launching;vrserver=0;launch_id=1", &shared);
        assert!(
            shared.steamvr_active.load(Ordering::Relaxed),
            "PC-initiated SteamVR launch makes standalone client step aside"
        );
    }
}
