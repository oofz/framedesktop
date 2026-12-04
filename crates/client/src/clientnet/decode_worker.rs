//! Hardware/software video decoder worker thread and latest-wins frame publication.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::decode::{Decoder, Nv12};

use super::reassembly::Complete;
use super::shared::Shared;

pub(super) fn decode_loop(
    rx: Receiver<Complete>,
    shared: Arc<Shared>,
    need_key: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let mut decoder: Option<Decoder> = None;
    let mut size = (0u32, 0u32);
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
                shared
                    .stale_drops
                    .fetch_add(start as u64, Ordering::Relaxed);
                crate::devlog::action(format!(
                    "decode burst: dropped {start} stale frames to newest keyframe"
                ));
            }
            for frame in burst.into_iter().skip(start) {
                let codec = frame.codec;
                if frame.keyframe
                    && (decoder.is_none()
                        || size != (frame.width, frame.height)
                        || decoder.as_ref().is_some_and(|d| d.codec() != codec))
                {
                    decoder = None;
                    match Decoder::open_codec(frame.width, frame.height, codec) {
                        Ok(opened) => {
                            decoder = Some(opened);
                            size = (frame.width, frame.height);
                            shared
                                .decoder_fault
                                .store(crate::decodefault::DECODER_OK, Ordering::Relaxed);
                        }
                        Err(err) => {
                            shared
                                .decoder_fault
                                .store(crate::decodefault::fault_of(&err), Ordering::Relaxed);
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
                        shared.pictures_out.fetch_add(
                            decoder.frames_out().saturating_sub(before),
                            Ordering::Relaxed,
                        );
                        shared
                            .decoder_depth
                            .fetch_max(decoder.in_flight() as usize, Ordering::Relaxed);
                        result
                    }
                    None => continue,
                };
                store_decoded(
                    &shared,
                    &mut count,
                    started,
                    result,
                    &mut decoder,
                    &mut size,
                    &need_key,
                );
            }
        } else {
            // No new frame: service the decoder for pending output.
            let result = match decoder.as_mut() {
                Some(decoder) => {
                    let before = decoder.frames_out();
                    let result = decoder.service();
                    shared.pictures_out.fetch_add(
                        decoder.frames_out().saturating_sub(before),
                        Ordering::Relaxed,
                    );
                    result
                }
                None => continue,
            };
            store_decoded(
                &shared,
                &mut count,
                started,
                result,
                &mut decoder,
                &mut size,
                &need_key,
            );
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
    result: std::io::Result<Option<Nv12>>,
    decoder: &mut Option<Decoder>,
    size: &mut (u32, u32),
    need_key: &AtomicBool,
) {
    match result {
        Ok(Some(mut frame)) => {
            shared.decode_ms_x10.store(
                (started.elapsed().as_micros() / 100) as usize,
                Ordering::Relaxed,
            );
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
