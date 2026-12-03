//! What the direct encoder is asked for: preset and tuning, constant
//! bitrate with a one-frame buffer, an endless GOP, and the full-range
//! BT.709 signal the NV12 conversion produces.

use framedesktop_protocol::{CODEC_AV1, CODEC_HEVC};
use windows::core::GUID;

use super::ffi::{self, Config};
use crate::devknob::dev_knob;

/// P3 of P1 (fastest) to P7. `--dev` overrides with FRAME_DESKTOP_NV_PRESET.
const PRESET: u32 = 3;
/// HEVC at 16x16 coding units: P1 and P2 lose fast scrolling (flick MAE 1.9
/// and 13 against 0.34) and P3 the jump scene; P5 keeps both (E70).
const HEVC_PRESET: u32 = 5;

pub fn preset(codec: u8) -> (GUID, u32) {
    let wanted = if codec == CODEC_HEVC { HEVC_PRESET } else { PRESET };
    let level = dev_knob("FRAME_DESKTOP_NV_PRESET").unwrap_or(wanted).clamp(1, 7);
    (ffi::PRESETS[level as usize - 1], level)
}

/// Keyframe budget as a multiple of a P frame's under the one-frame buffer.
/// Ultra low latency defaults to 1, which left a keyframe a third the size
/// Media Foundation sends and visibly soft until later frames refined it.
const KEY_FRAME_SCALE: u32 = 3;
/// HEVC at 16x16 coding units: 4 makes a keyframe the size of H.264's (829
/// against 800 KB) and still matches or beats H.264 on every scene. 6 is
/// sharper on the jump scene but sends a 1357 KB keyframe (E70).
const HEVC_KEY_FRAME_SCALE: u32 = 4;
const MULTI_PASS_FULL: u32 = 2;

/// Ultra low latency. FRAME_DESKTOP_NV_TUNING=2 measures plain low latency.
pub fn tuning() -> u32 {
    match dev_knob("FRAME_DESKTOP_NV_TUNING") {
        Some(2) => ffi::TUNING_LOW_LATENCY,
        _ => ffi::TUNING_ULTRA_LOW_LATENCY,
    }
}

pub fn profile(codec: u8) -> GUID {
    match codec {
        CODEC_HEVC => ffi::HEVC_PROFILE_MAIN_GUID,
        CODEC_AV1 => ffi::AV1_PROFILE_MAIN_GUID,
        _ => ffi::H264_PROFILE_HIGH_GUID,
    }
}

pub fn codec_guid(codec: u8) -> GUID {
    match codec {
        CODEC_HEVC => ffi::CODEC_HEVC_GUID,
        CODEC_AV1 => ffi::CODEC_AV1_GUID,
        _ => ffi::CODEC_H264_GUID,
    }
}

/// Constant bitrate whose buffer holds `vbv_frames` frames, as the Media
/// Foundation path does, so neither path can bank bits for a burst.
pub fn set_bitrate(config: &mut Config, bitrate: u32, fps: u32) {
    let vbv = crate::encode::vbv_bits(bitrate, fps, crate::encode::vbv_frames().max(1));
    let rc = &mut config.rc;
    rc.version = ffi::RC_PARAMS_VER;
    rc.rate_control_mode = ffi::RC_CBR;
    rc.average_bit_rate = bitrate;
    rc.max_bit_rate = bitrate;
    rc.vbv_buffer_size = vbv;
    rc.vbv_initial_delay = vbv;
}

/// Patches the preset's config for streaming. Everything else stays as the preset set it.
pub fn shape(config: &mut Config, codec: u8, bitrate: u32, fps: u32) {
    config.version = ffi::CONFIG_VER;
    config.profile_guid = profile(codec);
    config.gop_length = ffi::INFINITE_GOP;
    config.frame_interval_p = 1;
    set_bitrate(config, bitrate, fps);
    config.rc.flags |= ffi::RC_ZERO_REORDER_DELAY;
    config.rc.lookahead_depth = 0;
    config.rc.flags &= !(1 << 5);
    if dev_knob("FRAME_DESKTOP_NV_AQ") == Some(1) {
        config.rc.flags |= ffi::RC_ENABLE_AQ;
    }
    if let Some(strength) = dev_knob("FRAME_DESKTOP_NV_AQS") {
        config.rc.flags = config.rc.flags & !(0xf << 12) | ffi::RC_ENABLE_AQ | (strength.min(15) << 12);
    }
    if dev_knob("FRAME_DESKTOP_NV_TAQ") == Some(1) {
        config.rc.flags |= RC_TEMPORAL_AQ;
    }
    if let Some(qp) = dev_knob("FRAME_DESKTOP_NV_MAXQP") {
        config.rc.flags |= RC_ENABLE_MAX_QP;
        config.rc.max_qp = ffi::Qp { inter_p: qp, inter_b: qp, intra: qp };
    }
    // P frames only, so the keyframe keeps its budget.
    if let Some(qp) = dev_knob("FRAME_DESKTOP_NV_MAXQP_P") {
        config.rc.flags |= RC_ENABLE_MAX_QP;
        config.rc.max_qp = ffi::Qp { inter_p: qp, inter_b: qp, intra: 51 };
    }
    if let Some(qp) = dev_knob("FRAME_DESKTOP_NV_MINQP") {
        config.rc.flags |= RC_ENABLE_MIN_QP;
        config.rc.min_qp = ffi::Qp { inter_p: qp, inter_b: qp, intra: qp };
    }
    // Keyframes only, to hold a keyframe near its budget when the rate
    // control does not.
    if let Some(qp) = dev_knob("FRAME_DESKTOP_NV_MINQP_I") {
        config.rc.flags |= RC_ENABLE_MIN_QP;
        config.rc.min_qp = ffi::Qp { inter_p: 0, inter_b: 0, intra: qp };
    }
    config.rc.low_delay_key_frame_scale = key_frame_scale(codec) as u8;
    if let Some(passes) = multi_pass(codec) {
        config.rc.multi_pass = passes;
    }
    let codec_config = &mut config.codec;
    match codec {
        CODEC_HEVC => {
            // 8x8 coding units are about 6 of the 8.7 ms a 3440x1440 frame
            // takes. 16x16 runs at 2.7 ms and is still five times sharper
            // than H.264 on text (E54, E70).
            codec_config.set(HEVC_MIN_CU, dev_knob("FRAME_DESKTOP_NV_MINCU").unwrap_or(CU_16X16));
            codec_config.set(HEVC_MAX_CU, dev_knob("FRAME_DESKTOP_NV_MAXCU").unwrap_or(CU_AUTO));
            codec_config.set(HEVC_IDR_PERIOD, ffi::INFINITE_GOP);
            codec_config.set(HEVC_FLAGS, codec_config.get(HEVC_FLAGS) | HEVC_REPEAT_SPSPPS);
            signal_bt709_full(codec_config, HEVC_VUI_SIGNAL);
            // The SPS already states the preset's 5 picture buffer; 2 and 3
            // cost fast scrolling (flick MAE 2.31 and 0.42 against 0.34, E75).
            if let Some(refs) = dev_knob("FRAME_DESKTOP_NV_REFS") {
                codec_config.set(HEVC_MAX_REFS, refs);
            }
        }
        CODEC_AV1 => {
            codec_config.set(AV1_IDR_PERIOD, ffi::INFINITE_GOP);
            codec_config.set(AV1_FLAGS, codec_config.get(AV1_FLAGS) | AV1_REPEAT_SEQ_HDR);
            codec_config.set(AV1_COLOR_PRIMARIES, BT709);
            codec_config.set(AV1_TRANSFER, BT709);
            codec_config.set(AV1_MATRIX, BT709);
            codec_config.set(AV1_COLOR_RANGE, 1);
        }
        _ => {
            codec_config.set(H264_IDR_PERIOD, ffi::INFINITE_GOP);
            codec_config.set(H264_FLAGS, codec_config.get(H264_FLAGS) | H264_REPEAT_SPSPPS);
            signal_bt709_full(codec_config, H264_VUI_SIGNAL);
            // CAVLC is meant to decode faster on the headset but loses text
            // detail (still MAE 2.79 against 1.67, E74), so the preset's CABAC stays.
            if let Some(mode) = dev_knob("FRAME_DESKTOP_NV_ENTROPY") {
                codec_config.set(H264_ENTROPY, mode.min(2));
            }
            // One reference halves scroll sharpness (MAE 5.38 against 2.75, E75).
            if let Some(refs) = dev_knob("FRAME_DESKTOP_NV_REFS") {
                codec_config.set(H264_MAX_REFS, refs);
            }
            // Without bitstream_restriction the decoder must assume the
            // level's largest picture buffer, 16 frames at 3440x1440 level
            // 6.0, and the headset allocates a capture buffer for each. With
            // it the SPS states the 3 the encoder uses (E75).
            codec_config.set(H264_VUI_RESTRICT, dev_knob("FRAME_DESKTOP_NV_RESTRICT").unwrap_or(1));
        }
    }
}

/// HEVC minimum coding unit, 0 the preset's choice, 1 8x8, 2 16x16.
#[cfg(test)]
pub fn set_hevc_min_cu(config: &mut Config, cu: u32) {
    config.codec.set(HEVC_MIN_CU, cu);
}

/// HEVC Main10 from P010 input, for the headset's 10-bit decode probe.
#[cfg(test)]
pub fn set_hevc_main10(config: &mut Config) {
    const BIT_DEPTH_10: u32 = 10;
    config.profile_guid = ffi::HEVC_PROFILE_MAIN10_GUID;
    config.codec.set(HEVC_OUTPUT_BIT_DEPTH, BIT_DEPTH_10);
    config.codec.set(HEVC_INPUT_BIT_DEPTH, BIT_DEPTH_10);
}

/// NV_ENC_INITIALIZE_PARAMS bitfield: splitEncodeMode, 0 lets the driver
/// decide (it only splits from about 4K up), 2 and 3 force that many engines,
/// 15 disables. `--dev` overrides with FRAME_DESKTOP_NV_SPLIT.
pub const SPLIT_SHIFT: u32 = 5;

/// One engine takes 16 ms for a 3440x1440 HEVC frame; split over three it
/// takes 6. H.264 cannot split.
pub fn split_mode(codec: u8, engines: u32) -> u32 {
    let wanted = if codec == CODEC_HEVC && engines >= 2 { engines.min(3) } else { 0 };
    dev_knob("FRAME_DESKTOP_NV_SPLIT").unwrap_or(wanted).min(15)
}

pub fn init_flags(codec: u8, engines: u32) -> u32 {
    split_mode(codec, engines) << SPLIT_SHIFT
}

/// Full resolution two pass for HEVC. Its quarter resolution default spends a
/// fifth of the budget while text scrolls and stays soft.
fn multi_pass(codec: u8) -> Option<u32> {
    match dev_knob("FRAME_DESKTOP_NV_PASSES") {
        Some(passes) => Some(passes.min(2)),
        None if codec == CODEC_HEVC => Some(MULTI_PASS_FULL),
        None => None,
    }
}

fn key_frame_scale(codec: u8) -> u32 {
    let wanted = if codec == CODEC_HEVC { HEVC_KEY_FRAME_SCALE } else { KEY_FRAME_SCALE };
    dev_knob("FRAME_DESKTOP_NV_KEYSCALE").unwrap_or(wanted).min(255)
}

/// The VUI from `videoSignalTypePresentFlag` on: format, full range, then
/// BT.709 primaries, transfer, and matrix.
fn signal_bt709_full(codec_config: &mut ffi::CodecConfig, at: usize) {
    const UNSPECIFIED_FORMAT: u32 = 5;
    for (index, value) in [1, UNSPECIFIED_FORMAT, 1, 1, BT709, BT709, BT709].into_iter().enumerate() {
        codec_config.set(at + index * 4, value);
    }
}

const BT709: u32 = 1;

// NV_ENC_RC_PARAMS bitfield.
const RC_ENABLE_MIN_QP: u32 = 1 << 0;
const RC_ENABLE_MAX_QP: u32 = 1 << 1;
const RC_TEMPORAL_AQ: u32 = 1 << 8;

// Byte offsets in NV_ENC_CONFIG_H264.
const H264_FLAGS: usize = 0;
const H264_REPEAT_SPSPPS: u32 = 1 << 12;
const H264_IDR_PERIOD: usize = 8;
/// 0 the preset's choice, 1 CABAC, 2 CAVLC.
const H264_ENTROPY: usize = 44;
const H264_MAX_REFS: usize = 60;
const H264_VUI_SIGNAL: usize = 80;
const H264_VUI_RESTRICT: usize = 120;

// Byte offsets in NV_ENC_CONFIG_HEVC.
const HEVC_MIN_CU: usize = 8;
const HEVC_MAX_CU: usize = 12;
const CU_AUTO: u32 = 0;
const CU_16X16: u32 = 2;
const HEVC_FLAGS: usize = 16;
const HEVC_REPEAT_SPSPPS: u32 = 1 << 7;
const HEVC_IDR_PERIOD: usize = 20;
const HEVC_MAX_REFS: usize = 32;
const HEVC_VUI_SIGNAL: usize = 72;
/// After the 112-byte VUI at 64 and six more words.
#[cfg(test)]
const HEVC_OUTPUT_BIT_DEPTH: usize = 200;
#[cfg(test)]
const HEVC_INPUT_BIT_DEPTH: usize = 204;

// Byte offsets in NV_ENC_CONFIG_AV1.
const AV1_FLAGS: usize = 16;
const AV1_REPEAT_SEQ_HDR: u32 = 1 << 5;
const AV1_IDR_PERIOD: usize = 20;
const AV1_COLOR_PRIMARIES: usize = 68;
const AV1_TRANSFER: usize = 72;
const AV1_MATRIX: usize = 76;
const AV1_COLOR_RANGE: usize = 80;

#[cfg(test)]
mod tests {
    use super::*;
    use framedesktop_protocol::CODEC_H264;

    #[test]
    fn nvenc_shape_is_cbr_one_frame_endless_gop_full_range() {
        let mut config = *ffi::zeroed::<Config>();
        shape(&mut config, CODEC_H264, 120_000_000, 120);
        assert_eq!(config.rc.rate_control_mode, ffi::RC_CBR);
        assert_eq!(config.rc.vbv_buffer_size, 1_000_000);
        assert_eq!(config.rc.max_bit_rate, 120_000_000);
        assert_eq!(config.gop_length, ffi::INFINITE_GOP);
        assert_eq!(config.frame_interval_p, 1);
        assert_eq!(config.codec.get(H264_IDR_PERIOD), ffi::INFINITE_GOP);
        assert_ne!(config.codec.get(H264_FLAGS) & H264_REPEAT_SPSPPS, 0);
        assert_eq!(config.codec.get(H264_VUI_RESTRICT), 1, "states the picture buffer the decoder needs");
        assert_eq!(config.codec.get(H264_ENTROPY), 0, "the preset's CABAC");
        // videoFullRangeFlag and colourMatrix.
        assert_eq!(config.codec.get(88), 1);
        assert_eq!(config.codec.get(104), BT709);

        let mut hevc = *ffi::zeroed::<Config>();
        shape(&mut hevc, CODEC_HEVC, 120_000_000, 120);
        assert_eq!(hevc.profile_guid, ffi::HEVC_PROFILE_MAIN_GUID);
        assert_eq!(hevc.codec.get(80), 1);
        assert_eq!(hevc.codec.get(96), BT709);
    }

    #[test]
    fn hevc_splits_over_the_engines_and_runs_two_full_passes() {
        assert_eq!(split_mode(CODEC_HEVC, 3), 3);
        assert_eq!(split_mode(CODEC_HEVC, 4), 3);
        assert_eq!(split_mode(CODEC_HEVC, 1), 0);
        assert_eq!(split_mode(CODEC_HEVC, 0), 0);
        assert_eq!(split_mode(CODEC_H264, 3), 0);
        assert_eq!(init_flags(CODEC_HEVC, 3), 3 << 5);

        let mut hevc = *ffi::zeroed::<Config>();
        shape(&mut hevc, CODEC_HEVC, 144_000_000, 144);
        assert_eq!(hevc.rc.multi_pass, 2);
        assert_eq!(hevc.rc.low_delay_key_frame_scale, 4);
        assert_eq!(hevc.codec.get(HEVC_MIN_CU), CU_16X16);
        assert_eq!(preset(CODEC_HEVC).1, 5);

        let mut h264 = *ffi::zeroed::<Config>();
        h264.rc.multi_pass = 1;
        shape(&mut h264, CODEC_H264, 144_000_000, 144);
        assert_eq!(h264.rc.multi_pass, 1);
        assert_eq!(h264.rc.low_delay_key_frame_scale, 3);
        assert_eq!(preset(CODEC_H264).1, 3);
        assert_eq!(preset(CODEC_H264).0, ffi::PRESETS[2]);
    }

    #[test]
    fn nvenc_struct_versions_match_the_12_2_header() {
        assert_eq!(ffi::API_VERSION, 0x0200_000c);
        assert_eq!(ffi::CONFIG_VER, 0xf009_000c | 0x0200_0000);
        assert_eq!(ffi::INITIALIZE_PARAMS_VER, 0xf007_000c | 0x0200_0000);
        assert_eq!(ffi::LOCK_BITSTREAM_VER, 0xf002_000c | 0x0200_0000);
    }
}
