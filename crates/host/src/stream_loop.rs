//! Capture-to-encode loop and frame pacing for standalone streaming.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;

use crate::capture::{self, Capture};
use crate::encode::{self, Encoder};
use crate::framepipe::{self, reopen_encoder, CaptureTally, Delivery, Dump};
use crate::input::MonitorRect;
use crate::rate_policy::apply_preset_caps;
use crate::{cursor, devlog, framebudget, linkstats, overlay, state, synth};

pub(crate) fn capture_loop(
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    geometry: Arc<Mutex<MonitorRect>>,
    want_key: Arc<AtomicBool>,
    video_tx: std::sync::mpsc::SyncSender<encode::EncodedFrame>,
) -> Result<()> {
    devlog::action("capture start");
    let capture = Capture::open()?;
    devlog::action(format!(
        "monitor {}x{} encode {}x{} hdr={} space={}",
        capture.width,
        capture.height,
        capture.enc_width,
        capture.enc_height,
        if capture.hdr { "yes" } else { "no" },
        capture::space_name(capture.hdr_space),
    ));
    *geometry.lock().unwrap() = MonitorRect {
        left: capture.origin_x,
        top: capture.origin_y,
        width: capture.enc_width,
        height: capture.enc_height,
        source_width: capture.width,
        source_height: capture.height,
    };
    push(
        &lines,
        format!(
            "monitor {}x{} encode {}x{}",
            capture.width, capture.height, capture.enc_width, capture.enc_height
        ),
    );
    if capture.hdr {
        push(
            &lines,
            "HDR monitor: sending a tonemapped preview".into(),
        );
    }
    state::MONITOR_HZ.store(capture.refresh_hz, Ordering::Relaxed);
    state::ENCODE_PIXELS.store(capture.enc_width * capture.enc_height, Ordering::Relaxed);
    apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
    let mut encoder = Encoder::open(&capture)?;
    devlog::action(format!(
        "encoder created codec={} bitrate={} fps={} size={}x{} name={}",
        encoder.codec,
        encoder.bitrate,
        encoder.fps,
        capture.enc_width,
        capture.enc_height,
        encoder.name()
    ));
    devlog::action("NV12 path hardware");
    push(&lines, format!("encoder {}", encoder.name()));
    let mut delivery = Delivery {
        frames: 0,
        saved: false,
        dump: Dump::open(),
        lines: &lines,
        want_key: &want_key,
        video_tx: &video_tx,
        sharp: false,
    };
    let mut logged_format = false;
    let mut next = Instant::now();
    let mut last_encode: Option<Instant> = None;
    let mut capture = capture;
    let mut last_shape_sig: u64 = 0;
    let mut last_recovery = Instant::now() - Duration::from_secs(1);
    let mut tally = CaptureTally::default();
    let mut tally_at = Instant::now();
    // Live budget multiplier. The rate stretch is its ceiling; one capture-to-send
    // average per second moves it a single 5% step (framebudget::follow_logged).
    let mut budget_x100 = framebudget::MAX_STRETCH_X100;
    let mut synth_step = synth::step();
    let mut synth: Option<synth::Synth> = None;
    let synth_since = Instant::now();
    let refresh_total = framepipe::idle_refresh_frames();
    let refresh_boost = framepipe::idle_refresh_boost();
    let mut refresh_left = 0u32;
    let warm_interval = framepipe::warm_interval();
    let mut last_real: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        if tally_at.elapsed() >= Duration::from_secs(1) {
            if tally.delivered > 0 {
                devlog::action(format!("capture {}", tally.line()));
            }
            let sent_fps = tally.encoded;
            let capture_to_send_us = linkstats::last_capture_to_send_us();
            let (next_budget, budget_line) = framebudget::follow_logged(
                budget_x100,
                encoder.fps,
                sent_fps,
                capture_to_send_us,
            );
            budget_x100 = next_budget;
            if let Some(budget_line) = budget_line {
                devlog::action(budget_line);
            }
            tally = CaptureTally::default();
            tally_at = Instant::now();
        }
        // SteamVR owns the headset, or the headset proximity sensor reports
        // absence: pause capture and encode. Overlay mode ignores this.
        let overlay_mode = state::OVERLAY_MODE.load(Ordering::Relaxed);
        if overlay::should_pause_capture(
            state::STEAMVR_ACTIVE.load(Ordering::Relaxed),
            overlay_mode,
        ) || (!overlay_mode && !state::USER_PRESENT.load(Ordering::Relaxed))
        {
            next = Instant::now();
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        // Monitor switch (W4): rebuild capture and encoder for the new output.
        let wanted_monitor = state::MONITOR_INDEX.load(Ordering::Relaxed);
        if wanted_monitor != capture.monitor_index {
            match Capture::open_for(wanted_monitor) {
                Ok(new_capture) => {
                    capture = new_capture;
                    *geometry.lock().unwrap() = MonitorRect {
                        left: capture.origin_x,
                        top: capture.origin_y,
                        width: capture.enc_width,
                        height: capture.enc_height,
                        source_width: capture.width,
                        source_height: capture.height,
                    };
                    state::ENCODE_PIXELS
                        .store(capture.enc_width * capture.enc_height, Ordering::Relaxed);
                    apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
                    match Encoder::open(&capture) {
                        Ok(new_encoder) => encoder = new_encoder,
                        Err(err) => {
                            devlog::error(format!("encoder reopen on monitor switch: {err:#}"))
                        }
                    }
                    want_key.store(true, Ordering::Relaxed);
                    devlog::action(format!(
                        "monitor switched to {wanted_monitor} {}x{}",
                        capture.width, capture.height
                    ));
                }
                Err(err) => {
                    devlog::error(format!("monitor switch {wanted_monitor}: {err:#}"));
                    state::MONITOR_INDEX.store(capture.monitor_index, Ordering::Relaxed);
                }
            }
        }
        let wanted_codec = state::CODEC.load(Ordering::Relaxed);
        if wanted_codec != encoder.codec {
            // AV1 decoded in software on the headset runs at a lower rate.
            apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
            match Encoder::open(&capture) {
                Ok(new_encoder) => {
                    devlog::action(format!(
                        "encoder reopened for codec {} {}",
                        new_encoder.codec,
                        new_encoder.name()
                    ));
                    encoder = new_encoder;
                    want_key.store(true, Ordering::Relaxed);
                }
                Err(err) => {
                    devlog::error(format!("encoder reopen for codec {wanted_codec}: {err:#}"));
                    state::CODEC.store(encoder.codec, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }
        // Live bitrate from the adaptive controller (S2), raised while the
        // idle refresh runs.
        let base_bitrate = state::BITRATE_BPS.load(Ordering::Relaxed);
        // follow_logged already moved budget_x100 by at most one 0.05 step
        // toward the rate stretch. Min with this second's ceiling would skip
        // the rest of that walk.
        let frame_bitrate = framebudget::bitrate_for_stretch(base_bitrate, budget_x100);
        state::ENCODE_BPS.store(frame_bitrate, Ordering::Relaxed);
        let refreshing = refresh_left > 0 && refresh_left < refresh_total;
        let refresh_bitrate = framepipe::still_boost_bitrate(base_bitrate, refresh_boost);
        encoder.set_bitrate(if refreshing {
            refresh_bitrate
        } else {
            frame_bitrate
        });
        // A finished frame leaves before the next desktop wait.
        match encoder.collect(false) {
            Ok(Some(encoded)) => delivery.send(encoded, &mut tally),
            Ok(None) => {}
            Err(err) => {
                reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
                continue;
            }
        }
        if std::mem::take(&mut delivery.sharp) {
            refresh_left = 0;
        }
        let wait_ms = if encoder.in_flight() {
            1
        } else if synth.is_some() {
            next.saturating_duration_since(Instant::now())
                .as_millis()
                .min(8) as u32
        } else {
            8
        };
        // While NVENC works, wait on its completion event, which returns the
        // moment the frame is done; a desktop wait only ends on the next
        // present or a timer tick, and a finished frame sat until then.
        let texture = if encoder.in_flight() {
            match capture.acquire_within(0)? {
                Some(texture) => Some(texture),
                None if encoder.wait_output(8).is_some() => None,
                None => capture.acquire_within(wait_ms)?,
            }
        } else {
            capture.acquire_within(wait_ms)?
        };
        // Publish cursor position/shape BEFORE any frame-skip below:
        // pointer-only motion over a static desktop must still move the
        // client's locally rendered cursor, and the shape must exist
        // before the first shape-change check on the control channel.
        {
            let cursor = capture.cursor();
            let scale_x = capture.enc_width as f32 / capture.width.max(1) as f32;
            let scale_y = capture.enc_height as f32 / capture.height.max(1) as f32;
            if let Ok(mut guard) = state::CURSOR.lock() {
                *guard = Some(framedesktop_protocol::CursorPos {
                    x: (cursor.x as f32 * scale_x) as i32,
                    y: (cursor.y as f32 * scale_y) as i32,
                    visible: cursor.visible,
                    hot_x: cursor.hot_x as i16,
                    hot_y: cursor.hot_y as i16,
                });
            }
            let sig = cursor.shape.iter().fold(cursor.shape.len() as u64, |acc, b| {
                acc.wrapping_mul(31).wrapping_add(u64::from(*b))
            });
            if cursor.visible && !cursor.shape.is_empty() && sig != last_shape_sig {
                last_shape_sig = sig;
                if let Some((w, h, bgra)) = cursor::shape_to_bgra(
                    cursor.shape_type,
                    cursor.width,
                    cursor.height,
                    cursor.pitch,
                    &cursor.shape,
                ) {
                    if let Ok(mut guard) = state::CURSOR_SHAPE.lock() {
                        *guard = Some((w, h, cursor.hot_x, cursor.hot_y, bgra));
                    }
                    state::CURSOR_SHAPE_VERSION.fetch_add(1, Ordering::Relaxed);
                    devlog::action(format!("cursor shape published {w}x{h}"));
                }
            }
        }
        let texture = match synth_step {
            Some(step) => {
                if let Some(desktop) = &texture {
                    if synth.is_none() {
                        match synth::Synth::new(&capture.device, &capture.context, desktop, step) {
                            Ok(source) => synth = Some(source),
                            Err(err) => {
                                devlog::error(format!("synthetic motion: {err:#}"));
                                synth_step = None;
                            }
                        }
                    }
                    capture.release();
                } else if synth.is_none() && synth_since.elapsed() >= Duration::from_secs(1) {
                    match synth::Synth::without_desktop(
                        &capture.device,
                        &capture.context,
                        capture.width,
                        capture.height,
                        step,
                    ) {
                        Ok(source) => synth = Some(source),
                        Err(err) => {
                            devlog::error(format!("synthetic motion: {err:#}"));
                            synth_step = None;
                        }
                    }
                }
                match synth.as_mut() {
                    Some(source) if Instant::now() >= next => Some(source.next(&capture.context)),
                    _ => None,
                }
            }
            None => texture,
        };
        // Desktop Duplication only delivers changed frames.
        let repeat = texture.is_none()
            && want_key.load(Ordering::Relaxed)
            && last_encode.is_some_and(|at| at.elapsed() >= Duration::from_millis(100));
        let slot_fps = state::TARGET_FPS.load(Ordering::Relaxed).max(1);
        let slot = Duration::from_micros(1_000_000 / u64::from(slot_fps));
        let link_clear = state::OUTBOX_BYTES.load(Ordering::Relaxed)
            <= u64::from(base_bitrate / 8 / slot_fps) * 3 / 2;
        let refresh = texture.is_none()
            && !repeat
            && link_clear
            && last_encode
                .is_some_and(|at| framepipe::idle_refresh_due(refresh_left, refresh_total, at.elapsed(), slot));
        let warm = texture.is_none()
            && !repeat
            && !refresh
            && refresh_left == 0
            && !encoder.in_flight()
            && last_encode.zip(last_real).is_some_and(|(encoded, real)| {
                framepipe::keep_warm_due(warm_interval, encoded.elapsed(), real.elapsed())
            });
        if texture.is_none() && !repeat && !refresh && !warm {
            continue;
        }
        if let Some(texture) = &texture {
            tally.delivered += 1;
            tally.presents += capture.accumulated;
            // The headset draws the cursor itself, so a frame where only the
            // pointer moved is the same picture. Encoding it held the encoder
            // for a full frame time and delayed the next real one.
            if synth.is_none() && !capture.image_changed && !want_key.load(Ordering::Relaxed) {
                tally.pointer_only += 1;
                capture.release();
                continue;
            }
            if !logged_format {
                logged_format = true;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { texture.GetDesc(&mut desc) };
                devlog::action(format!(
                    "monitor format {}",
                    capture::format_name(desc.Format)
                ));
            }
            if Instant::now() < next {
                tally.early += 1;
                capture.release();
                continue;
            }
            // Backpressure (S1): while more than about 1.5 frame intervals
            // are queued, skip capture/encode instead of dropping a frame.
            let fps = state::TARGET_FPS.load(Ordering::Relaxed).max(1);
            let frame_bytes = (state::BITRATE_BPS.load(Ordering::Relaxed) / 8 / fps) as u64;
            if state::OUTBOX_BYTES.load(Ordering::Relaxed) > frame_bytes * 3 / 2 {
                tally.backpressure += 1;
                capture.release();
                continue;
            }
        }
        // Pace to the headset refresh, capped by the monitor refresh (Q3).
        let target_fps = state::TARGET_FPS
            .load(Ordering::Relaxed)
            .min(capture.refresh_hz.max(1))
            .max(1);
        if (encoder.fps as i32 - target_fps as i32).abs() > 2 {
            if let Ok(new_encoder) = Encoder::open(&capture) {
                encoder = new_encoder;
                devlog::action(format!("encoder reopened at {target_fps} fps"));
            }
        }
        // Next slot stays on the refresh grid. Adding the interval to "now"
        // piled the encode time on top of the frame time, so motion arrived
        // in uneven gaps instead of at the headset rate.
        let interval = Duration::from_micros(1_000_000 / u64::from(target_fps));
        next = next_encode_slot(next, Instant::now(), interval);
        let mut force = want_key.swap(false, Ordering::Relaxed);
        if refresh {
            encoder.set_bitrate(framepipe::still_boost_bitrate(base_bitrate, refresh_boost));
        } else if texture.is_some() {
            // A keyframe's budget scales with the P frame's; keep it at the target rate's.
            encoder.set_bitrate(if force { base_bitrate } else { frame_bitrate });
        }
        // Loss recovery. A gradual intra-refresh wave is far cheaper than the
        // IDR a loss forces (E84 bench: HEVC recovers a single lost frame in
        // 9 KB by invalidation or spreads an intra wave over N frames at about
        // zero extra bytes for N >= 16, against a 182 KB mid-stream IDR that also
        // craters quality under the one-frame VBV). The wave stays behind
        // FRAME_DESKTOP_RECOVERY_FRAMES. Unset, the next picture is still the
        // size-capped IDR and nothing is signalled, so an older client is
        // unchanged. Set, the host arms the client with cmd=recovery and marks
        // the recovery picture; a client that understands the notice keeps
        // decoding instead of asking for an IDR. A connect, resolution change
        // or broken decoder still forces a full IDR through want_key above.
        // One recovery at a time: a loss burst was turning every frame into an
        // IDR and the link never caught up.
        let recovery = state::WANT_RECOVERY.swap(false, Ordering::Relaxed);
        let mut capped_recovery = false;
        if recovery && !force && last_recovery.elapsed() >= Duration::from_millis(250) {
            last_recovery = Instant::now();
            match crate::devknob::dev_knob("FRAME_DESKTOP_RECOVERY_FRAMES") {
                Some(frames) if frames > 0 => {
                    encoder.request_recovery(frames);
                    devlog::action(format!("loss recovery via intra-refresh wave {frames} frames"));
                }
                _ => {
                    force = true;
                    if state::LTR_SUPPORTED.load(Ordering::Relaxed) {
                        devlog::action("recovery frame via long-term reference support");
                    } else {
                        capped_recovery = true;
                        encoder.set_bitrate(state::BITRATE_BPS.load(Ordering::Relaxed) / 2);
                        devlog::action("recovery frame via size-capped IDR (no LTR)");
                    }
                }
            }
        }
        // The cursor is NOT drawn into the video: the client renders it
        // locally from the shape + position stream above, so it stays
        // sharp, leaves no compression trail, and tracks at link rate.
        // The next frame is converted while the previous one encodes. Media
        // Foundation takes one frame at a time; NVENC queues a second.
        if let Some(texture) = &texture {
            let prepared = encoder.prepare(texture);
            capture.release();
            if let Err(err) = prepared {
                reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
                continue;
            }
        }
        if encoder.busy() {
            let waited = Instant::now();
            match encoder.collect(true) {
                Ok(Some(encoded)) => delivery.send(encoded, &mut tally),
                Ok(None) => {}
                Err(err) => {
                    reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
                    continue;
                }
            }
            tally.note_wait(waited.elapsed());
            if std::mem::take(&mut delivery.sharp) {
                refresh_left = 0;
            }
        }
        if texture.is_none() {
            // A repeat has no new capture; time it from now.
            encoder.restamp();
        }
        if let Err(err) = encoder.submit(force) {
            reopen_encoder(err, &capture, &mut encoder, &mut last_encode, &want_key);
            continue;
        }
        tally.encoded += 1;
        if texture.is_some() {
            refresh_left = refresh_total;
            last_real = Some(Instant::now());
        } else if warm {
            tally.warm += 1;
        } else if refresh {
            refresh_left = refresh_left.saturating_sub(1);
            tally.refresh += 1;
        }
        if capped_recovery {
            // Restore on the next loop iteration through the normal poll.
            encoder.bitrate = 0;
        }
        last_encode = Some(Instant::now());
        if repeat {
            devlog::action("idle desktop encoded again for a keyframe request");
        }
    }
    Ok(())
}

pub(crate) fn push(lines: &Mutex<Vec<String>>, line: String) {
    let mut guard = lines.lock().unwrap();
    let key = line.split_whitespace().next().unwrap_or("").to_string();
    guard.retain(|item| item.split_whitespace().next() != Some(key.as_str()));
    guard.push(line);
}

trait EncoderName {
    fn name(&self) -> &str;
}

impl EncoderName for Encoder {
    fn name(&self) -> &str {
        &self.name
    }
}

/// The encode slot after one that was just taken. A late encode does not
/// schedule a burst of catch-up frames; an on-time encode keeps the grid.
pub(crate) fn next_encode_slot(
    slot: Instant,
    now: Instant,
    interval: Duration,
) -> Instant {
    let upcoming = slot + interval;
    if upcoming <= now {
        now
    } else {
        upcoming
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::{next_encode_slot, push};

    #[test]
    fn encode_slots_stay_on_the_refresh_grid() {
        let start = Instant::now();
        let interval = Duration::from_millis(7);
        let on_time = next_encode_slot(start, start + Duration::from_millis(1), interval);
        assert_eq!(on_time, start + interval);
        let late = next_encode_slot(start, start + Duration::from_millis(20), interval);
        assert_eq!(late, start + Duration::from_millis(20));
    }

    #[test]
    fn push_replaces_existing_line_with_matching_leading_key() {
        let lines = Mutex::new(vec!["Frame Desktop".to_string(), "encoder old".to_string()]);
        push(&lines, "encoder NVENC".to_string());
        push(&lines, "monitor 1920x1080".to_string());
        let snapshot = lines.lock().unwrap().clone();
        assert_eq!(
            snapshot,
            vec!["Frame Desktop", "encoder NVENC", "monitor 1920x1080"]
        );
    }
}
