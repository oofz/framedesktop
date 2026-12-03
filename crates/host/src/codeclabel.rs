//! Encoder list labels that state the rate a codec can really hold at the
//! current stream size, and the floor below which a codec cannot be picked.

use framedesktop_protocol::rate::FPS_MIN;

/// A codec that holds fewer frames a second than this is labelled too slow
/// and can only be picked under `--dev`.
pub const MIN_USABLE_FPS: u32 = FPS_MIN;

pub fn too_slow(fps: Option<u32>) -> bool {
    fps.is_some_and(|fps| fps < MIN_USABLE_FPS)
}

/// `measured` is the headset's software decode rate at this size, `stream_fps`
/// what the stream asks for. `None` keeps the plain list label.
pub fn av1(measured: Option<u32>, stream_fps: u32) -> Option<String> {
    let fps = measured?;
    Some(if too_slow(Some(fps)) {
        "AV1 (software, too slow at this size)".to_string()
    } else {
        format!("AV1 (software, up to {} fps)", fps.min(stream_fps))
    })
}

/// `estimate` is HEVC's encode rate at this size when it is below the stream rate.
pub fn hevc(estimate: Option<u32>) -> Option<String> {
    let fps = estimate?;
    Some(if too_slow(Some(fps)) {
        "HEVC (too slow at this size)".to_string()
    } else {
        format!("HEVC (about {fps} fps)")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_codec_is_labelled_too_slow_and_never_raised_to_the_floor() {
        // E61: 91 Mpixel/s self-test at 3440x1440 holds 13 fps.
        assert_eq!(av1(Some(13), 144).as_deref(), Some("AV1 (software, too slow at this size)"));
        assert!(too_slow(Some(13)));
        assert_eq!(av1(Some(29), 144).as_deref(), Some("AV1 (software, too slow at this size)"));
        assert_eq!(av1(Some(30), 144).as_deref(), Some("AV1 (software, up to 30 fps)"));
        assert_eq!(av1(Some(61), 144).as_deref(), Some("AV1 (software, up to 61 fps)"));
        assert_eq!(av1(Some(300), 144).as_deref(), Some("AV1 (software, up to 144 fps)"));
        assert_eq!(av1(None, 144), None);
        assert!(!too_slow(None));

        assert_eq!(hevc(Some(126)).as_deref(), Some("HEVC (about 126 fps)"));
        assert_eq!(hevc(Some(20)).as_deref(), Some("HEVC (too slow at this size)"));
        assert_eq!(hevc(None), None);
        for text in [av1(Some(13), 144), av1(Some(61), 144), hevc(Some(20)), hevc(Some(126))] {
            assert!(!text.unwrap().contains('\u{2014}'));
        }
    }
}
