//! Video chunking, parity interleaving, and NACK retransmission queue logic.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::Instant;

use framedesktop_protocol::{
    chunk_video_fec, seal, Packet, Session, VideoChunk, DIR_HOST, FLAG_KEYFRAME, FLAG_RECOVERY,
};

use crate::encode::EncodedFrame;
use crate::parity::parity_share;
use crate::state;

use super::outbox::{shards_worth_resending, Datagram, FrameEnd, Outbox};

pub(super) struct RingEntry {
    pub(super) at: Instant,
    pub(super) chunks: Vec<VideoChunk>,
}

pub(super) fn resend(
    outbox: &mut Outbox,
    ring: &VecDeque<RingEntry>,
    nack: &framedesktop_protocol::Nack,
    session: &Session,
    seq: &mut u64,
) -> usize {
    let Some(entry) = ring.iter().rev().find(|entry| {
        entry
            .chunks
            .first()
            .is_some_and(|chunk| chunk.frame_id == nack.frame_id)
    }) else {
        return 0;
    };
    let queued = outbox.queued_indices(nack.frame_id);
    let wanted = shards_worth_resending(&nack.missing, &queued);
    let mut sent = 0;
    for chunk in &entry.chunks {
        if !wanted.contains(&chunk.chunk_index) {
            continue;
        }
        // Fresh sequence number and fresh seal: never resend ciphertext.
        // Queued through the paced outbox (ahead of new video), never
        // blasted straight at the socket: un-paced bursts of ~110
        // shards crowded out the very frames they were repairing.
        // Shards still in the queue are skipped: a NACK can list them
        // before a large frame has finished leaving the PC.
        let bytes = seal(&session.send, DIR_HOST, *seq, &Packet::Video(chunk.clone()));
        *seq = seq.wrapping_add(1);
        outbox.resent.insert(nack.frame_id);
        outbox.push_front(Datagram {
            bytes,
            end: None,
            video: Some((nack.frame_id, chunk.chunk_index)),
        });
        sent += 1;
    }
    sent
}

/// Interleaves parity shards evenly through data shards so burst loss hits
/// data and parity evenly.
pub(super) fn interleave_chunks(chunks: &[VideoChunk]) -> Vec<&VideoChunk> {
    let (data_chunks, parity_chunks): (Vec<_>, Vec<_>) = chunks
        .iter()
        .partition(|chunk| chunk.chunk_index < chunk.chunk_count);
    let mut ordered: Vec<&VideoChunk> = Vec::with_capacity(chunks.len());
    let mut parity_iter = parity_chunks.iter();
    let stride = if parity_chunks.is_empty() {
        usize::MAX
    } else {
        (data_chunks.len() / (parity_chunks.len() + 1)).max(1)
    };
    for (i, chunk) in data_chunks.iter().enumerate() {
        ordered.push(chunk);
        if (i + 1) % stride == 0 {
            if let Some(parity) = parity_iter.next() {
                ordered.push(parity);
            }
        }
    }
    for parity in parity_iter {
        ordered.push(parity);
    }
    ordered
}

pub(super) fn queue_video(
    outbox: &mut Outbox,
    session: &Session,
    seq: &mut u64,
    frame_id: &mut u32,
    frame: &EncodedFrame,
) -> Vec<VideoChunk> {
    let flags = frame_flags(frame.keyframe, frame.recovery_frames.is_some());
    if let Some(frames) = frame.recovery_frames {
        state::publish_recovery(frames, *frame_id);
    }
    let parity_permille = parity_share(
        state::CLIENT_FEC_SAFE.load(Ordering::Relaxed),
        frame.keyframe,
        state::LOSS_PERMILLE.load(Ordering::Relaxed),
    );
    let codec = state::CODEC.load(Ordering::Relaxed);
    let chunks = chunk_video_fec(
        codec,
        flags,
        *frame_id,
        frame.capture_us,
        frame.width as u16,
        frame.height as u16,
        &frame.data,
        parity_permille,
    );
    *frame_id = frame_id.wrapping_add(1);
    let last = chunks.len().saturating_sub(1);
    let ordered = interleave_chunks(&chunks);
    for (index, chunk) in ordered.into_iter().enumerate() {
        let bytes = seal(&session.send, DIR_HOST, *seq, &Packet::Video(chunk.clone()));
        *seq = seq.wrapping_add(1);
        let end = (index == last).then(|| FrameEnd {
            bytes: frame.data.len(),
            keyframe: frame.keyframe,
            width: frame.width,
            height: frame.height,
            queued: Instant::now(),
            // A repeated picture has no capture of its own to time.
            capture_us: if frame.repeat { 0 } else { frame.capture_us },
        });
        outbox.push_back(Datagram {
            bytes,
            end,
            video: Some((chunk.frame_id, chunk.chunk_index)),
        });
    }
    chunks
}

pub(super) fn frame_flags(keyframe: bool, recovery: bool) -> u8 {
    let mut flags = 0;
    if keyframe {
        flags |= FLAG_KEYFRAME;
    }
    if recovery {
        flags |= FLAG_RECOVERY;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovery_picture_carries_the_recovery_flag() {
        assert_eq!(frame_flags(false, false), 0);
        assert_eq!(frame_flags(true, false), FLAG_KEYFRAME);
        assert_eq!(frame_flags(false, true), FLAG_RECOVERY);
        assert_eq!(frame_flags(true, true), FLAG_KEYFRAME | FLAG_RECOVERY);
    }

    #[test]
    fn interleave_chunks_spreads_parity_shards_across_data_shards() {
        let chunks = chunk_video_fec(
            framedesktop_protocol::CODEC_H264,
            0,
            1,
            0,
            1920,
            1080,
            &vec![0x5Au8; 10_000],
            250,
        );
        let ordered = interleave_chunks(&chunks);
        assert_eq!(ordered.len(), chunks.len());
        let data_count = chunks[0].chunk_count;
        let parity_positions: Vec<usize> = ordered
            .iter()
            .enumerate()
            .filter_map(|(pos, c)| (c.chunk_index >= data_count).then_some(pos))
            .collect();
        assert!(!parity_positions.is_empty());
        // First parity shard is placed inside the data stream, not bundled at the end.
        assert!(parity_positions[0] < usize::from(data_count));
    }
}
