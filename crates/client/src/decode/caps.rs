//! Codec capability probing (V4L2 + libdav1d fallback) and settings slider
//! mapping.

use crate::fourcc::{PIX_AV1, PIX_H264, PIX_HEVC};

/// Map driver fourccs onto the codecs the menu and the host may select.
pub fn codecs_from_fourccs(pix: &[u32]) -> Vec<u8> {
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
    let mut out = Vec::new();
    if pix.contains(&PIX_HEVC) {
        out.push(CODEC_HEVC);
    }
    if pix.contains(&PIX_H264) {
        out.push(CODEC_H264);
    }
    if pix.contains(&PIX_AV1) {
        out.push(CODEC_AV1);
    }
    if out.is_empty() {
        out.push(CODEC_HEVC);
        out.push(CODEC_H264);
    }
    out
}

pub(crate) fn slider_index_in(list: &[u8], codec: u8) -> f32 {
    list.iter().position(|item| *item == codec).unwrap_or(0) as f32
}

pub(crate) fn codec_from_slider_in(list: &[u8], index: f32) -> u8 {
    if list.is_empty() {
        return framedesktop_protocol::CODEC_HEVC;
    }
    let max = (list.len() - 1) as f32;
    let slot = if index.is_finite() { index.round().clamp(0.0, max) as usize } else { 0 };
    list[slot]
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::decode::v4l2::{
        fourcc, open_decoder, xioctl, TYPE_CAPTURE, TYPE_CAPTURE_MPLANE, TYPE_OUTPUT, TYPE_OUTPUT_MPLANE,
        VIDIOC_ENUM_FMT, VIDIOC_ENUM_FRAMESIZES,
    };

    /// Coded formats this client can play, as protocol codec ids.
    ///
    /// The hardware list is read from the iris decoder once. HEVC and H.264 are
    /// always offered. AV1 is offered when the driver lists the `AV01` fourcc,
    /// or else when libdav1d loads and decodes the self-test clip correctly.
    /// VP9 is a decoder format the desktop stream does not use.
    pub fn capability_codecs() -> Vec<u8> {
        static CACHED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        CACHED
            .get_or_init(|| {
                let mut codecs = hardware_codecs();
                if !codecs.contains(&framedesktop_protocol::CODEC_AV1) && crate::decode_dav1d::self_test().is_some() {
                    codecs.push(framedesktop_protocol::CODEC_AV1);
                }
                codecs
            })
            .clone()
    }

    pub(crate) fn hardware_codecs() -> Vec<u8> {
        static CACHED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        CACHED.get_or_init(probe_capability_codecs).clone()
    }

    /// Megapixels a second the software AV1 decoder reached on its self-test,
    /// 0 when AV1 is decoded in hardware or not at all.
    pub fn soft_av1_megapixels() -> u16 {
        if hardware_codecs().contains(&framedesktop_protocol::CODEC_AV1) {
            return 0;
        }
        crate::decode_dav1d::self_test().map(|result| result.megapixels.max(1)).unwrap_or(0)
    }

    fn probe_capability_codecs() -> Vec<u8> {
        let fallback = codecs_from_fourccs(&[PIX_HEVC, PIX_H264]);
        let Ok((fd, mplane)) = open_decoder() else {
            return fallback;
        };
        let mut pix = Vec::new();
        let type_ = if mplane { TYPE_OUTPUT_MPLANE } else { TYPE_OUTPUT };
        for index in 0..32u32 {
            let mut desc = [0u8; 64];
            desc[0..4].copy_from_slice(&index.to_le_bytes());
            desc[4..8].copy_from_slice(&type_.to_le_bytes());
            if xioctl(fd, VIDIOC_ENUM_FMT, "VIDIOC_ENUM_FMT", &mut desc).is_err() {
                break;
            }
            let four = u32::from_le_bytes(desc[44..48].try_into().unwrap_or([0; 4]));
            pix.push(four);
        }
        unsafe { libc::close(fd) };
        let found = codecs_from_fourccs(&pix);
        if found.is_empty() { fallback } else { found }
    }

    /// Slider index of a codec id inside [`capability_codecs`].
    pub fn codec_slider_index(codec: u8) -> f32 {
        slider_index_in(&capability_codecs(), codec)
    }

    /// Codec id for a slider position on [`capability_codecs`].
    pub fn codec_from_slider(index: f32) -> u8 {
        codec_from_slider_in(&capability_codecs(), index)
    }

    /// Step-0 probe: log every coded and raw format plus frame sizes on both
    /// queues. Best effort; failures are logged, never fatal.
    pub fn probe_formats(fd: i32, mplane: bool) {
        let (output_type, capture_type) = if mplane {
            (TYPE_OUTPUT_MPLANE, TYPE_CAPTURE_MPLANE)
        } else {
            (TYPE_OUTPUT, TYPE_CAPTURE)
        };
        for (which, type_) in [("coded", output_type), ("raw", capture_type)] {
            for index in 0..32u32 {
                // struct v4l2_fmtdesc: index, type, flags, description[32], pixelformat, mbus_code, reserved[3]
                let mut desc = [0u8; 64];
                desc[0..4].copy_from_slice(&index.to_le_bytes());
                desc[4..8].copy_from_slice(&type_.to_le_bytes());
                if xioctl(fd, VIDIOC_ENUM_FMT, "VIDIOC_ENUM_FMT", &mut desc).is_err() {
                    break;
                }
                let pix = u32::from_le_bytes(desc[44..48].try_into().unwrap_or([0; 4]));
                let name_bytes: Vec<u8> = desc[12..44].iter().copied().take_while(|b| *b != 0).collect();
                let name = String::from_utf8_lossy(&name_bytes);
                crate::devlog::action(format!("iris {which} format {} {name}", fourcc(pix)));
                // Frame sizes for this format (discrete/stepwise summary, first entries).
                for size_index in 0..8u32 {
                    // struct v4l2_frmsizeenum: index, pixel_format, type, union(24), reserved[2]
                    let mut size = [0u8; 44];
                    size[0..4].copy_from_slice(&size_index.to_le_bytes());
                    size[4..8].copy_from_slice(&pix.to_le_bytes());
                    if xioctl(fd, VIDIOC_ENUM_FRAMESIZES, "VIDIOC_ENUM_FRAMESIZES", &mut size).is_err() {
                        break;
                    }
                    let kind = u32::from_le_bytes(size[8..12].try_into().unwrap_or([0; 4]));
                    if kind == 1 {
                        let w = u32::from_le_bytes(size[12..16].try_into().unwrap_or([0; 4]));
                        let h = u32::from_le_bytes(size[16..20].try_into().unwrap_or([0; 4]));
                        crate::devlog::action(format!("iris {which} size {} {}x{}", fourcc(pix), w, h));
                    } else {
                        let max_w = u32::from_le_bytes(size[16..20].try_into().unwrap_or([0; 4]));
                        let max_h = u32::from_le_bytes(size[28..32].try_into().unwrap_or([0; 4]));
                        crate::devlog::action(format!(
                            "iris {which} size {} up to {}x{}",
                            fourcc(pix),
                            max_w,
                            max_h
                        ));
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fourcc::PIX_VP9;
    use framedesktop_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC};

    #[test]
    fn fourccs_offer_hevc_and_h264_and_av1_only_when_listed() {
        assert_eq!(codecs_from_fourccs(&[PIX_HEVC, PIX_H264, PIX_VP9]), vec![CODEC_HEVC, CODEC_H264]);
        assert_eq!(
            codecs_from_fourccs(&[PIX_H264, PIX_AV1, PIX_HEVC]),
            vec![CODEC_HEVC, CODEC_H264, CODEC_AV1]
        );
        assert_eq!(codecs_from_fourccs(&[]), vec![CODEC_HEVC, CODEC_H264]);
    }

    #[test]
    fn slider_helpers_round_trip_and_clamp_non_finite_indices() {
        let list = [CODEC_HEVC, CODEC_H264, CODEC_AV1];
        assert_eq!(slider_index_in(&list, CODEC_HEVC), 0.0);
        assert_eq!(slider_index_in(&list, CODEC_H264), 1.0);
        assert_eq!(slider_index_in(&list, CODEC_AV1), 2.0);
        assert_eq!(codec_from_slider_in(&list, 1.0), CODEC_H264);
        assert_eq!(codec_from_slider_in(&list, 9.0), CODEC_AV1);
        assert_eq!(codec_from_slider_in(&list, f32::NAN), CODEC_HEVC);
    }
}
