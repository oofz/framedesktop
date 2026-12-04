//! Video frame chunking and Reed-Solomon forward error correction.

use crate::packet::{VideoChunk, CHUNK_BYTES};

pub fn chunk_video(
    codec: u8,
    flags: u8,
    frame_id: u32,
    width: u16,
    height: u16,
    data: &[u8],
) -> Vec<VideoChunk> {
    chunk_video_capture(codec, flags, frame_id, 0, width, height, data)
}

pub fn chunk_video_capture(
    codec: u8,
    flags: u8,
    frame_id: u32,
    capture_us: u64,
    width: u16,
    height: u16,
    data: &[u8],
) -> Vec<VideoChunk> {
    let count = data.len().div_ceil(CHUNK_BYTES).max(1) as u16;
    let mut chunks = Vec::with_capacity(count as usize);
    for index in 0..count {
        let start = index as usize * CHUNK_BYTES;
        let end = (start + CHUNK_BYTES).min(data.len());
        let slice = if data.is_empty() { &[][..] } else { &data[start..end] };
        chunks.push(VideoChunk {
            codec,
            flags,
            frame_id,
            capture_us,
            chunk_index: index,
            chunk_count: count,
            parity_count: 0,
            width,
            height,
            total_len: data.len() as u32,
            data: slice.to_vec(),
        });
    }
    chunks
}

/// Split a frame into data shards and append Reed-Solomon parity shards.
/// `parity_permille` is the parity share in per-mille of the data shard count
/// (50 = 5%). At least 2 parity shards are always produced for frames with
/// more than one data shard. Parity generation failure falls back to no parity.
pub fn chunk_video_fec(
    codec: u8,
    flags: u8,
    frame_id: u32,
    capture_us: u64,
    width: u16,
    height: u16,
    data: &[u8],
    parity_permille: u16,
) -> Vec<VideoChunk> {
    let mut chunks = chunk_video_capture(codec, flags, frame_id, capture_us, width, height, data);
    let k = chunks.len();
    if k < 2 || parity_permille == 0 {
        return chunks;
    }
    let m = ((k * parity_permille as usize).div_ceil(1000)).max(2);
    // Pad every data shard to CHUNK_BYTES (last one is short in `chunks`).
    let padded: Vec<Vec<u8>> = chunks
        .iter()
        .map(|c| {
            let mut v = c.data.clone();
            v.resize(CHUNK_BYTES, 0);
            v
        })
        .collect();
    let parity = match reed_solomon_simd::encode(k, m, padded.iter()) {
        Ok(parity) => parity,
        Err(_) => return chunks,
    };
    for c in &mut chunks {
        c.parity_count = m as u16;
    }
    for (i, shard) in parity.into_iter().enumerate() {
        chunks.push(VideoChunk {
            codec,
            flags,
            frame_id,
            capture_us,
            chunk_index: (k + i) as u16,
            chunk_count: k as u16,
            parity_count: m as u16,
            width,
            height,
            total_len: data.len() as u32,
            data: shard,
        });
    }
    chunks
}

/// Recover a full frame from received shards. `shards` is (shard index, bytes)
/// with data shards padded to CHUNK_BYTES by the caller when parity is used.
/// Returns None when there are not enough shards to recover.
pub fn fec_recover(meta: &VideoChunk, shards: &[(u16, Vec<u8>)]) -> Option<Vec<u8>> {
    let k = meta.chunk_count as usize;
    let m = meta.parity_count as usize;
    if k == 0 {
        return None;
    }
    let mut data_shards: Vec<Option<Vec<u8>>> = vec![None; k];
    let mut parity_shards: Vec<(usize, Vec<u8>)> = Vec::new();
    for (index, bytes) in shards {
        let i = *index as usize;
        if i < k {
            if data_shards[i].is_none() {
                data_shards[i] = Some(bytes.clone());
            }
        } else if i < k + m {
            parity_shards.push((i - k, bytes.clone()));
        }
    }
    let have_data = data_shards.iter().filter(|s| s.is_some()).count();
    if have_data == k {
        let mut out = Vec::with_capacity(meta.total_len as usize);
        for shard in data_shards.into_iter().flatten() {
            out.extend_from_slice(&shard);
        }
        out.truncate(meta.total_len as usize);
        return Some(out);
    }
    if m == 0 || have_data + parity_shards.len() < k {
        return None;
    }
    // All shards fed to the decoder must share one (even) size.
    let size = shards.iter().map(|(_, b)| b.len()).max().unwrap_or(0);
    if size == 0 || size % 2 != 0 {
        return None;
    }
    let original: Vec<(usize, Vec<u8>)> = data_shards
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.as_ref().map(|b| (i, pad_to(b, size))))
        .collect();
    let recovery: Vec<(usize, Vec<u8>)> = parity_shards.iter().map(|(i, b)| (*i, pad_to(b, size))).collect();
    let restored = reed_solomon_simd::decode(k, m, original, recovery).ok()?;
    let mut slots: Vec<Option<Vec<u8>>> = data_shards;
    for (i, bytes) in restored {
        slots[i] = Some(bytes);
    }
    if slots.iter().any(|s| s.is_none()) {
        return None;
    }
    let mut out = Vec::with_capacity(meta.total_len as usize);
    for shard in slots.into_iter().flatten() {
        out.extend_from_slice(&shard);
    }
    out.truncate(meta.total_len as usize);
    Some(out)
}

fn pad_to(bytes: &[u8], size: usize) -> Vec<u8> {
    if bytes.len() >= size {
        bytes[..size].to_vec()
    } else {
        let mut v = bytes.to_vec();
        v.resize(size, 0);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{CODEC_AV1, CODEC_HEVC, FLAG_KEYFRAME};

    #[test]
    fn fec_recovers_missing_data_shards() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let chunks = chunk_video_fec(CODEC_HEVC, FLAG_KEYFRAME, 7, 0, 64, 64, &data, 100);
        let k = chunks[0].chunk_count as usize;
        let meta = chunks[0].clone();
        assert!(meta.parity_count >= 2);
        // Drop two data shards, keep the parity shards: recovery must rebuild the frame.
        let kept: Vec<(u16, Vec<u8>)> = chunks
            .iter()
            .filter(|c| c.chunk_index >= 2)
            .map(|c| (c.chunk_index, c.data.clone()))
            .collect();
        let recovered = fec_recover(&meta, &kept).expect("recover");
        assert_eq!(recovered, data);
        // Too few shards cannot recover.
        let few: Vec<(u16, Vec<u8>)> = chunks
            .iter()
            .take(k - meta.parity_count as usize - 1)
            .map(|c| (c.chunk_index, c.data.clone()))
            .collect();
        assert!(fec_recover(&meta, &few).is_none());
    }

    #[test]
    fn chunks_cover_the_frame() {
        let data = vec![1u8, 2, 3, 4, 5];
        let chunks = chunk_video(CODEC_AV1, 0, 1, 16, 9, &data[..3]);
        assert_eq!(chunks.len(), 1);
        let chunks = chunk_video(CODEC_HEVC, FLAG_KEYFRAME, 2, 16, 9, &data);
        let total: usize = chunks.iter().map(|c| c.data.len()).sum();
        assert_eq!(total, data.len());
        assert!(chunks.iter().all(|c| c.chunk_count == chunks.len() as u16));
    }

    #[test]
    fn single_shard_or_zero_permille_skips_parity() {
        let small = vec![42u8; 100];
        let chunks = chunk_video_fec(CODEC_HEVC, 0, 1, 0, 64, 64, &small, 200);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].parity_count, 0);

        let large = vec![7u8; CHUNK_BYTES * 3 + 11];
        let no_fec = chunk_video_fec(CODEC_HEVC, 0, 2, 0, 64, 64, &large, 0);
        assert_eq!(no_fec.len(), 4);
        assert!(no_fec.iter().all(|c| c.parity_count == 0));
    }
}
