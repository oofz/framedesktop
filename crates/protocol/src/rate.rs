//! Encode rate shared by the host and the standalone client.
//!
//! Frame rate follows the slower of the PC monitor and the headset panel,
//! whatever rates they report: there is no fixed top rate. Running faster
//! than the monitor only repeats captured frames, and faster than the panel
//! only adds decode work the headset cannot show, so min(monitor, panel) is
//! the most the stream can usefully send even when a game draws faster.
//! Quality presets keep their bits per frame, then stop at the link cap, so
//! a faster display gets more frames of fewer bits each. Battery and
//! Balanced stay capped below the panel so those choices still mean a
//! lighter stream.

/// Slowest encode rate, frames per second.
pub const FPS_MIN: u32 = 30;
/// Safety bound for a reported display rate, not a policy cap (E80).
pub const FPS_BOUND: u32 = 1000;
/// Hard ceiling for the dongle link, megabits per second.
/// The dongle carried 250 to 300 Mbit/s of bursts on top of a 130 Mbit/s
/// stream at under 1 percent loss, about 430 in all (E78).
pub const LINK_CAP_MBPS: u32 = 300;

/// `(megabits per second, frames per second)` for `preset`.
///
/// `monitor_hz` or `headset_hz` of 0 means that display has not reported yet.
/// Preset 0 is Sharp text, 1 Balanced, 2 Smooth motion, 3 Battery saver.
pub fn stream_rate(preset: u8, monitor_hz: u32, headset_hz: u32) -> (u32, u32) {
    // Reference (megabits, fps) and the fastest this preset is allowed to run.
    let (ref_mbps, ref_fps, fps_cap): (u32, u32, u32) = match preset {
        1 => (60, 90, 90),
        3 => (40, 60, 60),
        2 => (250, 120, FPS_BOUND),
        _ => (190, 90, FPS_BOUND),
    };
    // A display that has not reported takes the other one's rate; with
    // neither, the preset's reference rate.
    let displays = match (monitor_hz, headset_hz) {
        (0, 0) => ref_fps,
        (0, hz) | (hz, 0) => hz,
        (monitor, headset) => monitor.min(headset),
    };
    let fps = displays.min(fps_cap).clamp(FPS_MIN, FPS_BOUND);
    let mbps = (u64::from(ref_mbps) * u64::from(fps) / u64::from(ref_fps))
        .clamp(5, u64::from(LINK_CAP_MBPS)) as u32;
    (mbps, fps)
}

/// Frames to paint on the Picture control, or nothing when that rate is not known.
///
/// Both displays have to have reported. The number is then the same rate the
/// session will send: min(monitor, headset, preset cap), including the
/// existing floor. A zero display is unknown. It is not replaced with 144
/// or with a preset reference. `submitted` is a counted present rate, used
/// only while a display pair is still missing, so SteamVR can show a measured
/// submit rate and nothing else until then.
pub fn picture_fps(preset: u8, monitor_hz: u32, headset_hz: u32, submitted: Option<u32>) -> Option<u32> {
    if monitor_hz > 0 && headset_hz > 0 {
        let fps = stream_rate(preset, monitor_hz, headset_hz).1;
        return Some(fps).filter(|fps| *fps > 0);
    }
    submitted.filter(|fps| *fps > 0)
}

/// Fastest rate a software decoder that measured `megapixels` a second can
/// hold at `pixels` a frame. A quarter is left for the frames being harder
/// than the self-test clip and for the renderer sharing the cores.
/// The host applies it as a cap only when it is below the stream's rate.
pub fn soft_decode_fps(megapixels: u32, pixels: u32) -> u32 {
    if pixels == 0 {
        return FPS_BOUND;
    }
    let fps = u64::from(megapixels) * 750_000 / u64::from(pixels);
    fps.clamp(u64::from(FPS_MIN), u64::from(FPS_BOUND)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_displays_keep_the_reference_table() {
        assert_eq!(stream_rate(0, 0, 0), (190, 90));
        assert_eq!(stream_rate(1, 0, 0), (60, 90));
        assert_eq!(stream_rate(2, 0, 0), (250, 120));
        assert_eq!(stream_rate(3, 0, 0), (40, 60));
    }

    #[test]
    fn sharp_and_smooth_follow_the_slower_display() {
        assert_eq!(stream_rate(0, 144, 144), (300, 144), "stops at the link cap");
        assert_eq!(stream_rate(2, 144, 144), (300, 144));
        assert_eq!(stream_rate(2, 144, 72), (150, 72));
        assert_eq!(stream_rate(2, 144, 0), (300, 144));
        assert_eq!(stream_rate(0, 60, 144), (126, 60));
        assert_eq!(stream_rate(2, 0, 90), (187, 90), "an unreported monitor takes the panel's rate");
    }

    #[test]
    fn faster_displays_are_not_held_to_144() {
        assert_eq!(stream_rate(2, 165, 165), (300, 165));
        assert_eq!(stream_rate(0, 240, 240), (300, 240));
        assert_eq!(stream_rate(2, 240, 120), (250, 120), "a 120 Hz panel sets the rate under a 240 Hz monitor");
        assert_eq!(stream_rate(2, 120, 240), (250, 120), "and a 120 Hz monitor under a 240 Hz panel");
        assert_eq!(stream_rate(2, 360, 0), (300, 360));
        assert_eq!(stream_rate(2, 5000, 5000).1, FPS_BOUND, "only a safety bound");
        assert_eq!(stream_rate(1, 240, 240), (60, 90), "Balanced keeps its own cap");
    }

    #[test]
    fn bits_per_frame_shrink_as_the_link_cap_spreads_over_more_frames() {
        let per_frame = |fps: u32| u64::from(stream_rate(2, fps, fps).0) * 1_000_000 / u64::from(fps);
        assert_eq!(per_frame(144), 2_083_333);
        assert_eq!(per_frame(165), 1_818_181);
        assert_eq!(per_frame(240), 1_250_000);
    }

    #[test]
    fn picture_fps_does_not_substitute_144_for_90_and_60() {
        let smooth = picture_fps(2, 90, 60, None).expect("both displays known");
        assert_eq!(smooth, 60);
        assert_ne!(smooth, 144);
        assert_eq!(picture_fps(2, 60, 90, Some(144)), Some(60), "a counted 144 does not replace the slower display");
        assert_eq!(picture_fps(1, 90, 60, None), Some(60));
        assert_eq!(picture_fps(3, 144, 120, None), Some(60), "Battery keeps its cap");
        assert_eq!(picture_fps(2, 0, 0, None), None);
        assert_eq!(picture_fps(2, 144, 0, None), None, "an unknown headset is not filled with 144");
        assert_eq!(picture_fps(2, 0, 90, None), None, "an unknown monitor is not filled with 144");
        assert_eq!(picture_fps(2, 0, 0, Some(0)), None);
        assert_eq!(picture_fps(2, 144, 0, Some(72)), Some(72), "a measured submit rate is kept");
        assert_eq!(picture_fps(2, 144, 144, None), Some(144), "144 stays when both displays are 144");
    }

    #[test]
    fn balanced_and_battery_stay_under_the_panel() {
        assert_eq!(stream_rate(1, 144, 144), (60, 90));
        assert_eq!(stream_rate(3, 144, 144), (40, 60));
    }

    #[test]
    fn software_decode_rate_keeps_a_quarter_spare_and_stays_in_range() {
        let ultrawide = 3440 * 1440;
        assert_eq!(soft_decode_fps(600, ultrawide), 90);
        assert_eq!(soft_decode_fps(2000, ultrawide), 302, "a fast decoder is not held to 144");
        assert_eq!(soft_decode_fps(50, ultrawide), FPS_MIN);
        assert_eq!(soft_decode_fps(600, 0), FPS_BOUND);
    }
}
