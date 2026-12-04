//! Video frame reassembly, FEC parity recovery, and NACK readiness timing.

use std::collections::HashMap;
use std::time::Instant;

use framedesktop_protocol::{fec_recover, VideoChunk, FLAG_KEYFRAME, FLAG_RECOVERY};

pub struct Complete {
    pub frame_id: u32,
    /// Host capture timestamp (microseconds, host clock), carried
    /// end-to-end from the video chunk for ordering checks.
    pub capture_us: u64,
    pub width: u32,
    pub height: u32,
    pub keyframe: bool,
    /// Host marked this picture as the start of a no-IDR recovery.
    pub recovery: bool,
    pub codec: u8,
    pub data: Vec<u8>,
}

pub struct Partial {
    pub meta: VideoChunk,
    pub shards: HashMap<u16, Vec<u8>>,
    pub started: Instant,
    pub last_shard: Instant,
    pub nacked: bool,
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

pub fn missing_data_shards(partial: &Partial) -> Vec<u16> {
    let k = partial.meta.chunk_count;
    (0..k)
        .filter(|index| !partial.shards.contains_key(index))
        .collect()
}

/// Assemble with parity recovery. Returns the frame once enough shards are
/// present; counts a repair when parity had to rebuild missing data.
pub fn assemble(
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
    entry
        .shards
        .entry(chunk.chunk_index)
        .or_insert_with(|| chunk.data.clone());
    let k = entry.meta.chunk_count as usize;
    let have_data = (0..chunk.chunk_count)
        .filter(|i| entry.shards.contains_key(i))
        .count();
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
        #[cfg(target_os = "linux")]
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

#[cfg(test)]
mod tests {
    use super::*;
    use framedesktop_protocol::{chunk_video_fec, CODEC_HEVC};

    #[test]
    fn keyframe_requests_are_coalesced_to_one_in_flight() {
        // First need: send. Then suppressed until a keyframe arrives or 1 s.
        assert!(crate::frameseq::key_request_due(true, false, 0));
        assert!(
            !crate::frameseq::key_request_due(true, true, 500),
            "one request stays in flight"
        );
        assert!(
            crate::frameseq::key_request_due(true, true, 1000),
            "unless a second passes with no keyframe"
        );
        assert!(
            !crate::frameseq::key_request_due(false, false, 5000),
            "no request when a keyframe is present"
        );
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
        assert!(
            (3..=4).contains(&sends),
            "about one request a second, not a storm: {sends}"
        );
    }

    #[test]
    fn a_frame_still_receiving_shards_is_not_resent() {
        assert!(!nack_ready(50, 5, false));
        assert!(!nack_ready(10, 10, false));
        assert!(nack_ready(15, 10, false));
        assert!(!nack_ready(100, 90, true));
    }

    #[test]
    fn a_resend_can_land_before_the_reorder_window_drops_later_frames() {
        let round_trip_ms = 10;
        assert!(nack_ready(15, 10, false));
        assert!(15 + round_trip_ms < crate::frameseq::REORDER_WINDOW_MS as u128);
    }

    #[test]
    fn assemble_recovers_missing_data_shard_using_fec_parity() {
        let payload: Vec<u8> = (0..6_000usize).map(|i| ((i * 17) & 0xff) as u8).collect();
        let chunks = chunk_video_fec(
            CODEC_HEVC,
            FLAG_KEYFRAME | FLAG_RECOVERY,
            42,
            123_456,
            1920,
            1080,
            &payload,
            250,
        );
        assert!(chunks.iter().any(|c| c.chunk_index >= c.chunk_count));

        let mut partials = HashMap::new();
        let mut repaired = 0u32;
        let mut lost = 0u32;
        let mut completed = None;
        // Drop data shard 1 and feed the remaining data + parity shards.
        for chunk in chunks.into_iter().filter(|c| c.chunk_index != 1) {
            if let Some(frame) = assemble(&mut partials, chunk, &mut repaired, &mut lost) {
                completed = Some(frame);
                break;
            }
        }
        let frame = completed.expect("parity should recover missing data shard 1");
        assert_eq!(frame.frame_id, 42);
        assert_eq!(frame.capture_us, 123_456);
        assert!(frame.keyframe);
        assert!(frame.recovery);
        assert_eq!(frame.data, payload);
        assert_eq!(repaired, 1);
        assert!(partials.is_empty());
    }
}
