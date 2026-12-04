//! Per-frame bit budget that follows the frame rate actually sent. The
//! encoder spreads its bitrate over the stream's target rate, so a game
//! drawing 97 frames a second at a 144 fps target got 125 KB frames and
//! sent 87 of 144 Mbit/s (E69). When the recent capture-to-send average
//! stays over the interval of the frames just sent, the multiplier steps
//! one 0.05 from that stretch toward 1.0 and back up when the average is
//! under the interval again (E95). One call moves at most that one step,
//! including when the rate stretch ceiling has dropped.

use std::time::Duration;

use framedesktop_protocol::CODEC_H264;

use crate::devknob::dev_knob;

/// H.264 runs on one NVENC engine and its encode time grows with the bits:
/// 6.6 ms a frame at 250 Mbit/s and 7.0 at 400, against 6.9 ms between
/// frames at 144 fps. HEVC split over three engines stays under 5 ms up to
/// 500 Mbit/s (E78).
pub const H264_CAP_MBPS: u32 = 200;

/// The preset's bitrate for `codec`. `--dev` FRAME_DESKTOP_BITRATE_MBPS sets
/// it outright, to measure the link and the headset's decoder.
pub fn codec_cap_mbps(codec: u8, preset_mbps: u32) -> u32 {
    if let Some(mbps) = dev_knob("FRAME_DESKTOP_BITRATE_MBPS") {
        return mbps.clamp(5, 600);
    }
    if codec == CODEC_H264 {
        preset_mbps.min(H264_CAP_MBPS)
    } else {
        preset_mbps
    }
}

/// At most 1.6 times the target-rate budget, which spends the whole bitrate
/// for games from 90 fps up. A game at 84 to 100 fps went blocky (QP 36 to
/// 39) at 1.0; at 1.6 the worst frame of a fast turn is QP 35 instead of 38.
/// Such a frame paces out about 2 ms later, still within half its frame
/// interval (E76).
pub const MAX_STRETCH_X100: u32 = 160;
/// Steps the stretch moves in, so a wandering frame rate does not
/// reconfigure the encoder every second.
const STEP_X100: u32 = 5;

/// Bitrate to give the encoder so each frame gets `bitrate / sent_fps`,
/// between 1 and 1.6 times `bitrate / target_fps`.
#[cfg(test)]
pub fn encoder_bitrate(bitrate: u32, target_fps: u32, sent_fps: u32) -> u32 {
    bitrate_for_stretch(bitrate, rate_stretch_x100(target_fps, sent_fps))
}

/// The rate stretch for this second: the ceiling of the live multiplier.
pub fn rate_stretch_x100(target_fps: u32, sent_fps: u32) -> u32 {
    stretch_x100(target_fps, sent_fps, max_stretch())
}

/// Bitrate for a multiplier already chosen, `bitrate * stretch / 100`.
pub fn bitrate_for_stretch(bitrate: u32, stretch_x100: u32) -> u32 {
    let stretch = stretch_x100.clamp(100, max_stretch());
    (u64::from(bitrate) * u64::from(stretch) / 100).min(u64::from(u32::MAX)) as u32
}

/// One step of the live multiplier after one capture-to-send average.
///
/// The interval is one frame at `sent_fps`, the rate those samples were
/// sent. Under it, a multiplier already on the rate stretch is unchanged:
/// the quiet minute was 7.2 ms at 137 fps, under that second's interval, and
/// a slow still scene keeps 1.6. Above it (the fight, 16.6 ms at 74 fps),
/// the multiplier moves one 5% step toward 1.0. Under it again, one step
/// back toward the rate stretch. One sample cannot drop 1.6 to 1.0. A value
/// above the rate stretch takes the same single step toward that ceiling
/// instead of jumping to it. No sample holds the previous multiplier, or
/// takes that one step when the previous value sits above the ceiling.
pub fn follow_stretch(
    current_x100: u32,
    target_fps: u32,
    sent_fps: u32,
    capture_to_send_us: Option<u32>,
) -> u32 {
    let ceiling = rate_stretch_x100(target_fps, sent_fps);
    match capture_to_send_us {
        Some(avg_us) if sent_fps > 0 => step_stretch_x100(
            current_x100,
            ceiling,
            Duration::from_micros(u64::from(avg_us)),
            Duration::from_micros(1_000_000 / u64::from(sent_fps)),
        ),
        _ => {
            let current = current_x100.clamp(100, max_stretch());
            step_toward(current, current.min(ceiling))
        }
    }
}

/// Same step as `follow_stretch`, plus one dev-log line when the multiplier
/// moves. The same value returns no line, so a held second is silent.
pub fn follow_logged(
    current_x100: u32,
    target_fps: u32,
    sent_fps: u32,
    capture_to_send_us: Option<u32>,
) -> (u32, Option<String>) {
    let next = follow_stretch(current_x100, target_fps, sent_fps, capture_to_send_us);
    if next == current_x100 {
        return (next, None);
    }
    let avg = match capture_to_send_us {
        Some(avg_us) => avg_us.to_string(),
        None => "none".to_string(),
    };
    let line = format!(
        "budget {} -> {} capture_to_send avg_us={avg}",
        multiplier_text(current_x100),
        multiplier_text(next),
    );
    (next, Some(line))
}

fn multiplier_text(x100: u32) -> String {
    format!("{}.{:02}", x100 / 100, x100 % 100)
}

fn step_stretch_x100(current_x100: u32, ceiling_x100: u32, capture_to_send: Duration, interval: Duration) -> u32 {
    let ceiling = ceiling_x100.clamp(100, max_stretch());
    let current = current_x100.clamp(100, max_stretch());
    if interval.is_zero() || capture_to_send == interval {
        return step_toward(current, current.min(ceiling));
    }
    if capture_to_send > interval {
        step_toward(current, 100)
    } else {
        step_toward(current, ceiling)
    }
}

/// One 0.05 step toward `target`. A smaller gap lands on `target`.
fn step_toward(current: u32, target: u32) -> u32 {
    if current > target {
        current.saturating_sub(STEP_X100).max(target)
    } else if current < target {
        current.saturating_add(STEP_X100).min(target)
    } else {
        current
    }
}

/// `--dev` FRAME_DESKTOP_BUDGET_X100=100 turns the stretch off.
fn max_stretch() -> u32 {
    dev_knob("FRAME_DESKTOP_BUDGET_X100").unwrap_or(MAX_STRETCH_X100).clamp(100, 200)
}

fn stretch_x100(target_fps: u32, sent_fps: u32, max: u32) -> u32 {
    let wanted = (u64::from(target_fps) * 100 / u64::from(sent_fps.max(1))).min(u64::from(u32::MAX)) as u32;
    (wanted / STEP_X100 * STEP_X100).clamp(100, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretch_follows_the_sent_rate_in_steps_up_to_the_cap() {
        let max = MAX_STRETCH_X100;
        assert_eq!(stretch_x100(144, 144, max), 100);
        assert_eq!(stretch_x100(144, 150, max), 100, "never below the target-rate budget");
        assert_eq!(stretch_x100(144, 140, max), 100);
        assert_eq!(stretch_x100(144, 120, max), 120);
        assert_eq!(stretch_x100(144, 124, max), 115, "rounded down to a step");
        assert_eq!(stretch_x100(144, 97, max), 145);
        assert_eq!(stretch_x100(144, 90, max), 160);
        assert_eq!(stretch_x100(144, 84, max), 160, "capped below 90 fps");
        assert_eq!(stretch_x100(144, 0, max), 160);
        assert_eq!(stretch_x100(144, 97, 100), 100, "the knob turns it off");
    }

    #[test]
    fn h264_stops_at_its_encoder_cap() {
        use framedesktop_protocol::{CODEC_AV1, CODEC_HEVC};
        assert_eq!(codec_cap_mbps(CODEC_H264, 300), 200);
        assert_eq!(codec_cap_mbps(CODEC_H264, 60), 60);
        assert_eq!(codec_cap_mbps(CODEC_HEVC, 300), 300);
        assert_eq!(codec_cap_mbps(CODEC_AV1, 300), 300);
    }

    #[test]
    fn faster_displays_split_the_same_bitrate_into_smaller_frames() {
        let frame_bits = |fps: u32, sent: u32| crate::encode::vbv_bits(encoder_bitrate(300_000_000, fps, sent), fps, 1);
        assert_eq!(frame_bits(144, 144), 2_083_333);
        assert_eq!(frame_bits(165, 165), 1_818_181);
        assert_eq!(frame_bits(240, 240), 1_250_000);
        // A game drawing 150 fps on a 240 Hz stream gets 1.6 times the frame,
        // and still spends 300 Mbit/s at the rate it draws.
        assert_eq!(frame_bits(240, 150), 2_000_000);
        assert_eq!(u64::from(frame_bits(240, 150)) * 150, 300_000_000);
    }

    #[test]
    fn sustained_capture_to_send_steps_the_stretch_and_a_spike_does_not() {
        let cap = MAX_STRETCH_X100;
        // Still picture at the fight's rate: 7.2 ms is under a 74 fps interval, so 1.6 stays.
        assert!(7_200 < 1_000_000 / 74);
        assert_eq!(follow_stretch(cap, 144, 74, Some(7_200)), cap, "under the interval keeps 1.6");
        // Quiet minute: 7.2 ms at 137 fps is under that interval. A multiplier
        // already on the rate stretch stays. One above it steps once toward it.
        assert!(7_200 < 1_000_000 / 137);
        let quiet = rate_stretch_x100(144, 137);
        assert_eq!(follow_stretch(quiet, 144, 137, Some(7_200)), quiet, "already on the rate stretch stays");
        assert_eq!(follow_stretch(cap, 144, 137, Some(7_200)), cap - STEP_X100, "above the rate stretch steps once");
        let mut walked = cap;
        for _ in 0..12 {
            walked = follow_stretch(walked, 144, 137, Some(7_200));
        }
        assert_eq!(walked, quiet, "repeated steps land on the rate stretch");
        assert_eq!(follow_stretch(cap, 144, 84, Some(7_200)), cap, "a slow still scene keeps 1.6");

        // One fight sample, 16.6 ms at 74 fps, moves a single step and does not land on 1.0.
        assert!(16_600 > 1_000_000 / 74);
        let spiked = follow_stretch(cap, 144, 74, Some(16_600));
        assert_eq!(spiked, cap - STEP_X100);
        assert!(spiked > 100);

        let mut mult = cap;
        for _ in 0..4 {
            mult = follow_stretch(mult, 144, 74, Some(16_600));
        }
        assert_eq!(mult, cap - 4 * STEP_X100, "a run above the interval steps down");
        for _ in 0..20 {
            mult = follow_stretch(mult, 144, 74, Some(16_600));
        }
        assert_eq!(mult, 100, "the floor is 1.0");
        assert_eq!(follow_stretch(mult, 144, 74, Some(16_600)), 100);

        for _ in 0..20 {
            mult = follow_stretch(mult, 144, 74, Some(7_200));
        }
        assert_eq!(mult, cap, "values under the interval restore 1.6");

        // Equal to the interval holds the step it is on.
        let interval_us = 1_000_000 / 74;
        assert_eq!(follow_stretch(140, 144, 74, Some(interval_us)), 140);
    }

    #[test]
    fn a_budget_change_logs_one_line_and_the_same_value_does_not() {
        let mut lines = Vec::new();
        let (stepped, line) = follow_logged(MAX_STRETCH_X100, 144, 74, Some(16_600));
        assert_eq!(stepped, MAX_STRETCH_X100 - STEP_X100);
        lines.extend(line);
        assert_eq!(lines, vec!["budget 1.60 -> 1.55 capture_to_send avg_us=16600".to_string()]);
        assert!(!lines[0].contains('\u{2014}'));
        assert!(!lines[0].contains('\u{2013}'));

        let interval_us = 1_000_000 / 74;
        let (held, line) = follow_logged(stepped, 144, 74, Some(interval_us));
        assert_eq!(held, stepped);
        lines.extend(line);
        assert_eq!(lines.len(), 1, "a repeat of the same value does not log");
    }

    #[test]
    fn a_large_capture_to_send_on_the_first_call_steps_from_160_to_155() {
        // E103's first second: 113 frames at 144 fps, capture-to-send 9566 us.
        // The rate stretch ceiling is 1.25 and the average is over the interval.
        // That call logged 1.60 -> 1.20 by snapping to the ceiling and then stepping.
        let (next, line) = follow_logged(MAX_STRETCH_X100, 144, 113, Some(9_566));
        assert_eq!(next, 155, "first call goes from 1.60 to 1.55");
        assert_eq!(
            line.as_deref(),
            Some("budget 1.60 -> 1.55 capture_to_send avg_us=9566")
        );

        // E103 at 05:00:57: 117 frames, 9451 us, from 1.30. The ceiling is 1.20
        // and the average is over the interval, so the same call logged 1.15.
        let (next, line) = follow_logged(130, 144, 117, Some(9_451));
        assert_eq!(next, 125, "1.30 steps to 1.25");
        assert_eq!(
            line.as_deref(),
            Some("budget 1.30 -> 1.25 capture_to_send avg_us=9451")
        );

        // No sample above the ceiling takes the same one step, not the whole gap.
        assert_eq!(follow_stretch(MAX_STRETCH_X100, 144, 113, None), 155);
    }

    #[test]
    fn a_90_fps_game_gets_the_whole_bitrate() {
        let bitrate = encoder_bitrate(144_000_000, 144, 90);
        assert_eq!(bitrate, 230_400_000);
        assert_eq!(u64::from(bitrate) * 90 / 144, 144_000_000, "spent at the rate the game draws");
        assert_eq!(crate::encode::vbv_bits(bitrate, 144, 1), 1_600_000);
    }
}
