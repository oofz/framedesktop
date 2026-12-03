//! V4L2 coded-format fourccs for the protocol codec ids.

use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC, CODEC_VP9};

pub const PIX_HEVC: u32 = 1_129_727_304;
pub const PIX_H264: u32 = u32::from_le_bytes([b'H', b'2', b'6', b'4']);
pub const PIX_VP9: u32 = u32::from_le_bytes([b'V', b'P', b'9', b'0']);
pub const PIX_AV1: u32 = u32::from_le_bytes([b'A', b'V', b'0', b'1']);

/// `None` for a codec id this client does not know, so a new id fails the
/// decoder open instead of being fed to the HEVC decoder.
pub fn codec_pix(codec: u8) -> Option<u32> {
    match codec {
        CODEC_HEVC => Some(PIX_HEVC),
        CODEC_H264 => Some(PIX_H264),
        CODEC_VP9 => Some(PIX_VP9),
        CODEC_AV1 => Some(PIX_AV1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_protocol_codec_has_its_own_fourcc_and_unknown_ids_fail() {
        assert_eq!(codec_pix(CODEC_HEVC), Some(PIX_HEVC));
        assert_eq!(codec_pix(CODEC_H264), Some(PIX_H264));
        assert_eq!(codec_pix(CODEC_VP9), Some(PIX_VP9));
        assert_eq!(codec_pix(CODEC_AV1), Some(PIX_AV1));
        assert_eq!(&PIX_AV1.to_le_bytes(), b"AV01");
        assert_eq!(&PIX_HEVC.to_le_bytes(), b"HEVC");
        for unknown in [0u8, 9, 200, 255] {
            if ![CODEC_HEVC, CODEC_H264, CODEC_VP9, CODEC_AV1].contains(&unknown) {
                assert_eq!(codec_pix(unknown), None, "codec {unknown}");
            }
        }
    }
}
