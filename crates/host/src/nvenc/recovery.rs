//! Cheaper loss recovery than a full IDR (E84). A 3440x1440 HEVC keyframe is
//! about 829 KB, roughly eight P frames in one spike. Instead of re-sending the
//! whole picture after a loss, the encoder can:
//!
//! - invalidate the reference frames the client lost, so the next P frame is
//!   coded against frames the client still holds (one enlarged P frame), or
//! - run a gradual decoder refresh (GDR): an intra wave that re-codes a band of
//!   each of N frames, spreading the keyframe's cost over N frames.
//!
//! A full IDR is kept only for a connect, a resolution change, or when the
//! client reports its decoder is broken.
//!
//! Offsets are byte offsets inside `NV_ENC_CONFIG_H264` / `NV_ENC_CONFIG_HEVC`
//! (the `CodecConfig` buffer) and `NV_ENC_PIC_PARAMS_H264` / `_HEVC` (the
//! `CodecPicParams` buffer), from nvEncodeAPI.h 12.2. They are cross-checked by
//! the two offsets `rate.rs` already relies on (H.264 entropy at 44 and max
//! refs at 60; HEVC idr period at 20 and max refs at 32) and proved on the GPU
//! by `nvenc/recovery_tests.rs`, which reads the per-frame intra block count
//! back from the bitstream.

use framedesktop_protocol::CODEC_HEVC;

use super::ffi::{CodecConfig, CodecPicParams};

// NV_ENC_CONFIG_H264: flags bitfield at byte 0, intra refresh counts after
// entropyCodingMode (44) and stereoMode (48), before maxNumRefFrames (60).
const H264_FLAGS: usize = 0;
const H264_ENABLE_INTRA_REFRESH: u32 = 1 << 10;
#[cfg(test)]
const H264_SINGLE_SLICE_INTRA_REFRESH: u32 = 1 << 20;
const H264_INTRA_REFRESH_PERIOD: usize = 52;
const H264_INTRA_REFRESH_CNT: usize = 56;
/// NV_ENC_PIC_PARAMS_H264::forceIntraRefreshWithFrameCnt.
const H264_FORCE_INTRA_CNT: usize = 16;

// NV_ENC_CONFIG_HEVC: flags bitfield at byte 16 (after level, tier, min/max CU),
// intra refresh counts after idrPeriod (20), before maxNumRefFramesInDPB (32).
const HEVC_FLAGS: usize = 16;
const HEVC_ENABLE_INTRA_REFRESH: u32 = 1 << 8;
#[cfg(test)]
const HEVC_SINGLE_SLICE_INTRA_REFRESH: u32 = 1 << 17;
const HEVC_INTRA_REFRESH_PERIOD: usize = 24;
const HEVC_INTRA_REFRESH_CNT: usize = 28;
/// NV_ENC_PIC_PARAMS_HEVC::forceIntraRefreshWithFrameCnt.
const HEVC_FORCE_INTRA_CNT: usize = 12;

/// Default length of a recovery intra wave, in frames. 16 spreads an 829 KB
/// HEVC keyframe over 16 frames at about 50 KB each (E84 bench). `--dev` may
/// override with FRAME_DESKTOP_RECOVERY_FRAMES.
#[cfg(test)]
pub const DEFAULT_WAVE_FRAMES: u32 = 16;

/// How the next frame should recover from a loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// A normal P frame; nothing to recover.
    None,
    /// Invalidate the lost references so the next P avoids them.
    #[cfg(test)]
    Invalidate,
    /// A gradual decoder refresh over this many frames.
    IntraWave(u32),
    /// A full IDR: connect, resolution change, or a broken decoder.
    #[cfg(test)]
    Idr,
}

/// Picks the recovery for the next frame. A connect or resolution change, or a
/// decoder the client says is broken, needs a full IDR. Otherwise, if the lost
/// references are known and invalidation is available, invalidate them (one
/// enlarged P frame); failing that, run an intra wave.
#[cfg(test)]
pub fn choose(
    connect_or_resize: bool,
    decoder_broken: bool,
    want_recovery: bool,
    lost_refs_known: bool,
    invalidate_available: bool,
    wave_frames: u32,
) -> Plan {
    if connect_or_resize || decoder_broken {
        return Plan::Idr;
    }
    if !want_recovery {
        return Plan::None;
    }
    if lost_refs_known && invalidate_available {
        Plan::Invalidate
    } else {
        Plan::IntraWave(wave_frames.max(1))
    }
}

/// Enables intra refresh in the codec config so a per-picture refresh wave can
/// be forced later. Periodic refresh stays off (count 0); only the on-demand
/// `force_intra_wave` fires a wave. Called once at encoder init.
pub fn enable_intra_refresh(config: &mut CodecConfig, codec: u8) {
    let (flags_at, enable, period_at, cnt_at) = if codec == CODEC_HEVC {
        (HEVC_FLAGS, HEVC_ENABLE_INTRA_REFRESH, HEVC_INTRA_REFRESH_PERIOD, HEVC_INTRA_REFRESH_CNT)
    } else {
        (H264_FLAGS, H264_ENABLE_INTRA_REFRESH, H264_INTRA_REFRESH_PERIOD, H264_INTRA_REFRESH_CNT)
    };
    config.set(flags_at, config.get(flags_at) | enable);
    // No periodic refresh: a wave only runs when asked for.
    config.set(period_at, 0);
    config.set(cnt_at, 0);
}

/// Whether intra refresh is enabled in the config (for tests and logging).
#[cfg(test)]
pub fn intra_refresh_enabled(config: &CodecConfig, codec: u8) -> bool {
    let (flags_at, enable) = if codec == CODEC_HEVC {
        (HEVC_FLAGS, HEVC_ENABLE_INTRA_REFRESH)
    } else {
        (H264_FLAGS, H264_ENABLE_INTRA_REFRESH)
    };
    config.get(flags_at) & enable != 0
}

/// Keeps each refreshed frame a single slice, where the GPU supports it, so the
/// headset's decoder sees one slice per frame during a wave as it does normally.
#[cfg(test)]
pub fn set_single_slice_intra_refresh(config: &mut CodecConfig, codec: u8) {
    let (flags_at, bit) = if codec == CODEC_HEVC {
        (HEVC_FLAGS, HEVC_SINGLE_SLICE_INTRA_REFRESH)
    } else {
        (H264_FLAGS, H264_SINGLE_SLICE_INTRA_REFRESH)
    };
    config.set(flags_at, config.get(flags_at) | bit);
}

/// Forces a gradual decoder refresh over `frames` pictures, starting with this
/// one, by setting forceIntraRefreshWithFrameCnt on the picture.
pub fn force_intra_wave(pic: &mut CodecPicParams, codec: u8, frames: u32) {
    let at = if codec == CODEC_HEVC { HEVC_FORCE_INTRA_CNT } else { H264_FORCE_INTRA_CNT };
    pic.set(at, frames.max(1));
}

#[cfg(test)]
mod tests {
    use super::*;
    use framedesktop_protocol::{CODEC_H264, CODEC_HEVC};

    #[test]
    fn recovery_prefers_invalidate_then_wave_then_idr() {
        // Connect or resize, or a broken decoder, always needs a full IDR.
        assert_eq!(choose(true, false, true, true, true, 16), Plan::Idr);
        assert_eq!(choose(false, true, true, true, true, 16), Plan::Idr);
        // A loss with known references and invalidation available: invalidate.
        assert_eq!(choose(false, false, true, true, true, 16), Plan::Invalidate);
        // A loss without known references, or no invalidation: an intra wave.
        assert_eq!(choose(false, false, true, false, true, 16), Plan::IntraWave(16));
        assert_eq!(choose(false, false, true, true, false, 32), Plan::IntraWave(32));
        // Nothing to recover.
        assert_eq!(choose(false, false, false, false, false, 16), Plan::None);
        // A wave is always at least one frame.
        assert_eq!(choose(false, false, true, false, true, 0), Plan::IntraWave(1));
    }

    #[test]
    fn intra_refresh_flag_sits_at_the_header_offsets() {
        let mut h264 = *super::super::ffi::zeroed::<CodecConfig>();
        enable_intra_refresh(&mut h264, CODEC_H264);
        assert!(intra_refresh_enabled(&h264, CODEC_H264));
        assert_eq!(h264.get(H264_FLAGS), H264_ENABLE_INTRA_REFRESH, "only the enable bit (10) is set");
        assert_eq!(h264.get(H264_INTRA_REFRESH_CNT), 0, "no periodic refresh");
        set_single_slice_intra_refresh(&mut h264, CODEC_H264);
        assert_eq!(h264.get(H264_FLAGS) & H264_SINGLE_SLICE_INTRA_REFRESH, H264_SINGLE_SLICE_INTRA_REFRESH);

        let mut hevc = *super::super::ffi::zeroed::<CodecConfig>();
        enable_intra_refresh(&mut hevc, CODEC_HEVC);
        assert!(intra_refresh_enabled(&hevc, CODEC_HEVC));
        assert_eq!(hevc.get(HEVC_FLAGS), HEVC_ENABLE_INTRA_REFRESH, "only the enable bit (8) is set");
    }

    #[test]
    fn force_intra_wave_sets_the_picture_count() {
        let mut h264 = *super::super::ffi::zeroed::<CodecPicParams>();
        force_intra_wave(&mut h264, CODEC_H264, 16);
        assert_eq!(h264.get(H264_FORCE_INTRA_CNT), 16);

        let mut hevc = *super::super::ffi::zeroed::<CodecPicParams>();
        force_intra_wave(&mut hevc, CODEC_HEVC, 8);
        assert_eq!(hevc.get(HEVC_FORCE_INTRA_CNT), 8);
    }
}
