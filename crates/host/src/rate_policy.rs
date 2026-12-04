//! Quality presets, bitrate/FPS caps, and headset refresh-rate tracking.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::{devlog, framebudget, state};

/// Quality preset index. Out of range values are Sharp.
pub(crate) fn preset_id(preset: &str) -> u8 {
    match preset {
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => 0,
    }
}

/// Bitrate and frame rate for the saved preset at the displays we know.
pub(crate) fn preset_caps(preset: &str) -> (u32, u32) {
    framedesktop_protocol::rate::stream_rate(
        preset_id(preset),
        state::MONITOR_HZ.load(Ordering::Relaxed),
        state::HEADSET_HZ.load(Ordering::Relaxed),
    )
}

pub(crate) fn apply_preset_caps(preset: &str) {
    let index = preset_id(preset);
    state::PRESET.store(index, Ordering::Relaxed);
    let monitor = state::MONITOR_HZ.load(Ordering::Relaxed);
    let headset = state::HEADSET_HZ.load(Ordering::Relaxed);
    let (mut cap_mbps, mut fps) = preset_caps(preset);
    cap_mbps = framebudget::codec_cap_mbps(state::CODEC.load(Ordering::Relaxed), cap_mbps);
    let soft_cap = (state::CODEC.load(Ordering::Relaxed) == framedesktop_protocol::CODEC_AV1)
        .then(state::soft_av1_fps)
        .flatten()
        .filter(|&soft| soft < fps);
    if let Some(soft) = soft_cap {
        // Same bits per frame at the lower rate.
        cap_mbps = (cap_mbps * soft / fps).max(5);
        fps = soft;
    }
    let cap = cap_mbps * 1_000_000;
    state::BITRATE_CAP_BPS.store(cap, Ordering::Relaxed);
    state::BITRATE_BPS.store(cap, Ordering::Relaxed);
    state::TARGET_FPS.store(fps, Ordering::Relaxed);
    let soft_note = soft_cap
        .map(|soft| format!(" (AV1 software decode cap {soft})"))
        .unwrap_or_default();
    devlog::action(format!(
        "stream rate preset={index} monitor={monitor} headset={headset} -> {cap_mbps} Mbit/s {fps} fps{soft_note}"
    ));
}

/// Panel and monitor rates in use, for a headset that has not sent its own
/// list. A report within 2 Hz of one snaps to it (a 144 Hz panel reports
/// 143000 and 144000 on alternating packets); any other is a stray frame
/// period. Not a cap: the headset's list replaces it when sent.
const COMMON_MODES: [u32; 20] = [
    60, 72, 75, 80, 85, 90, 96, 100, 108, 110, 120, 144, 160, 165, 170, 180, 200, 240, 360, 480,
];

/// The panel rate a refresh report means, `None` for a stray report.
/// `offered` is the headset runtime's own list in millihertz (`rates=` in
/// caps): a report within 2 percent of one of those is that rate.
pub(crate) fn headset_hz_from_millihz(millihz: u32, offered: &[u32]) -> Option<u32> {
    use framedesktop_protocol::rate::{FPS_BOUND, FPS_MIN};
    if millihz == 0 {
        return None;
    }
    let whole = |millihz: u32| ((millihz + 500) / 1000).clamp(FPS_MIN, FPS_BOUND);
    if let Some(&rate) = offered.iter().min_by_key(|rate| rate.abs_diff(millihz)) {
        return (rate.abs_diff(millihz) <= rate / 50).then(|| whole(rate));
    }
    let hz = whole(millihz);
    let nearest = COMMON_MODES
        .into_iter()
        .min_by_key(|mode| mode.abs_diff(hz))?;
    (nearest.abs_diff(hz) <= 2).then_some(nearest)
}

/// Feedback arrives about every 50 ms. A lower mode has to hold for a second
/// before the encoder follows it. One late frame is not a mode change.
const MODE_HOLD: u32 = 20;

/// `(stored hz, pending hz, pending count)`.
/// A report that is not a panel mode (`headset_hz_from_millihz`) is ignored.
/// A higher mode applies at once. A lower mode applies only after it repeats.
pub(crate) fn next_headset_hz(
    current: u32,
    millihz: u32,
    pending_hz: u32,
    pending: u32,
    offered: &[u32],
) -> (u32, u32, u32) {
    let Some(hz) = headset_hz_from_millihz(millihz, offered) else {
        return (current, pending_hz, pending);
    };
    if current == 0 || hz == current {
        return (if current == 0 { hz } else { current }, 0, 0);
    }
    if hz > current {
        return (hz, 0, 0);
    }
    let pending_count = if pending_hz == hz {
        pending.saturating_add(1)
    } else {
        1
    };
    if pending_count >= MODE_HOLD {
        (hz, 0, 0)
    } else {
        (current, hz, pending_count)
    }
}

/// Remember a headset refresh report and recompute the stream when it changes.
pub(crate) fn note_headset_hz(millihz: u32) {
    static PENDING_HZ: AtomicU32 = AtomicU32::new(0);
    static PENDING_HITS: AtomicU32 = AtomicU32::new(0);
    let current = state::HEADSET_HZ.load(Ordering::Relaxed);
    let (hz, pending_hz, pending) = next_headset_hz(
        current,
        millihz,
        PENDING_HZ.load(Ordering::Relaxed),
        PENDING_HITS.load(Ordering::Relaxed),
        &state::headset_rates(),
    );
    PENDING_HZ.store(pending_hz, Ordering::Relaxed);
    PENDING_HITS.store(pending, Ordering::Relaxed);
    if hz != current {
        state::HEADSET_HZ.store(hz, Ordering::Relaxed);
        apply_preset_caps(&state::PRESET.load(Ordering::Relaxed).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::{headset_hz_from_millihz, next_headset_hz, preset_id};

    #[test]
    fn a_144_panel_reporting_143_stays_on_144() {
        let none: &[u32] = &[];
        assert_eq!(headset_hz_from_millihz(143_000, none), Some(144));
        assert_eq!(headset_hz_from_millihz(144_000, none), Some(144));
        assert_eq!(headset_hz_from_millihz(90_000, none), Some(90));
        assert_eq!(headset_hz_from_millihz(100_000, none), Some(100));
        let (hz, _, _) = next_headset_hz(0, 144_000, 0, 0, none);
        assert_eq!(hz, 144);
        let (hz, pending_hz, pending) = next_headset_hz(144, 47_000, 0, 0, none);
        assert_eq!((hz, pending_hz, pending), (144, 0, 0));
        let (hz, pending_hz, pending) = next_headset_hz(144, 143_000, 0, 0, none);
        assert_eq!((hz, pending_hz, pending), (144, 0, 0));
        let (hz, _, _) = next_headset_hz(72, 144_000, 0, 0, none);
        assert_eq!(hz, 144);
        let mut pending_hz = 0;
        let mut pending = 0;
        let mut hz = 144;
        for _ in 0..19 {
            let next = next_headset_hz(hz, 72_000, pending_hz, pending, none);
            hz = next.0;
            pending_hz = next.1;
            pending = next.2;
            assert_eq!(hz, 144);
        }
        let (hz, _, _) = next_headset_hz(hz, 72_000, pending_hz, pending, none);
        assert_eq!(hz, 72);
    }

    #[test]
    fn faster_and_off_list_panels_are_followed() {
        let none: &[u32] = &[];
        assert_eq!(headset_hz_from_millihz(165_000, none), Some(165));
        assert_eq!(headset_hz_from_millihz(239_760, none), Some(240));
        assert_eq!(headset_hz_from_millihz(360_000, none), Some(360));
        assert_eq!(next_headset_hz(0, 240_000, 0, 0, none).0, 240);
        assert_eq!(
            next_headset_hz(144, 165_000, 0, 0, none).0,
            165,
            "a higher rate applies at once"
        );
        // A rate no common panel runs, offered by this headset's runtime.
        let offered = [72_000, 93_000, 165_000];
        assert_eq!(headset_hz_from_millihz(93_000, none), None);
        assert_eq!(headset_hz_from_millihz(92_700, &offered), Some(93));
        assert_eq!(next_headset_hz(0, 93_000, 0, 0, &offered).0, 93);
        assert_eq!(headset_hz_from_millihz(164_100, &offered), Some(165));
        assert_eq!(
            headset_hz_from_millihz(120_000, &offered),
            None,
            "not a rate this headset offers"
        );
        assert_eq!(next_headset_hz(165, 120_000, 0, 0, &offered), (165, 0, 0));
    }

    #[test]
    fn preset_id_and_zero_refresh_handle_edge_values() {
        assert_eq!(preset_id("0"), 0);
        assert_eq!(preset_id("1"), 1);
        assert_eq!(preset_id("2"), 2);
        assert_eq!(preset_id("3"), 3);
        assert_eq!(preset_id("99"), 0);
        assert_eq!(preset_id(""), 0);
        assert_eq!(headset_hz_from_millihz(0, &[90_000]), None);
        assert_eq!(next_headset_hz(90, 0, 72, 5, &[90_000]), (90, 72, 5));
    }
}
