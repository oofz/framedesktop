//! Small client helper logic: refresh-rate choice, caps negotiation,
//! and environment backdrop colours.

/// Caps the host already parses. `rates` is the runtime list in millihertz.
/// An empty list is `rates=` with nothing after it, which is what the first
/// caps sends when the stream starts before the XR session enumerates.
pub fn caps_text(codecs: &str, refresh_millihz: u32, rates: &[u32]) -> String {
    let listed = rates.iter().map(|rate| rate.to_string()).collect::<Vec<_>>().join(",");
    let ver = env!("CARGO_PKG_VERSION");
    format!("cmd=caps;codecs={codecs};refresh={refresh_millihz};rates={listed};maxw=8192;maxh=4352;ver={ver}")
}

/// The runtime list, once it differs from what caps already told the host.
/// An empty list is not news: sending it again would wipe a list the host
/// already has. Without the list the host ignores a rate no common panel
/// runs, such as 93 Hz.
pub fn rates_to_resend(sent: &[u32], offered: &[u32]) -> Option<Vec<u32>> {
    if offered.is_empty() || sent == offered {
        None
    } else {
        Some(offered.to_vec())
    }
}

/// Pick a display refresh rate: the highest offered rate not above the
/// preference, else the closest offered rate above it, else the
/// highest offered. `None` when the runtime offers nothing.
pub fn choose_refresh(available: &[f32], preferred: f32) -> Option<f32> {
    let mut rates: Vec<f32> = available.iter().copied().filter(|r| r.is_finite() && *r > 0.0).collect();
    rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    rates.dedup();
    if rates.is_empty() {
        return None;
    }
    if let Some(best) = rates.iter().copied().filter(|r| *r <= preferred + 0.5).last() {
        return Some(best);
    }
    rates.first().copied()
}

/// Backdrop clear colour for the eye pass by environment mode (H8/H15
/// fallback: solid theatre backdrops instead of modelled rooms, which
/// keeps the desktop the only lit object and costs no layers).
/// 0 = black void, 1 = dim room grey, 2 = deep blue.
pub fn env_clear(mode: u8) -> [f32; 4] {
    match mode {
        1 => [0.05, 0.05, 0.06, 1.0],
        2 => [0.01, 0.02, 0.05, 1.0],
        _ => [0.0, 0.0, 0.0, 1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offered_refresh_rates_are_sent_again_when_the_runtime_lists_them() {
        // The stream thread sends caps before the XR session enumerates.
        // Until the list arrives, the host ignores a rate no common panel
        // runs (93 Hz). A second caps carries that list.
        assert_eq!(rates_to_resend(&[], &[]), None, "an empty list must not wipe one the host has");
        assert_eq!(rates_to_resend(&[], &[93_000]), Some(vec![93_000]));
        assert_eq!(rates_to_resend(&[93_000], &[93_000]), None);
        assert_eq!(
            rates_to_resend(&[144_000], &[72_000, 90_000, 120_000, 144_000]),
            Some(vec![72_000, 90_000, 120_000, 144_000])
        );
        let early = caps_text("1,3", 0, &[]);
        assert_eq!(
            early,
            format!("cmd=caps;codecs=1,3;refresh=0;rates=;maxw=8192;maxh=4352;ver={}", env!("CARGO_PKG_VERSION"))
        );
        let listed = caps_text("1,3", 93_000, &[72_000, 93_000, 144_000]);
        assert!(listed.contains("refresh=93000"));
        assert!(listed.contains("rates=72000,93000,144000"));
        assert!(!listed.contains('\u{2014}'));
    }

    #[test]
    fn refresh_choice_prefers_at_or_below_then_closest() {
        assert_eq!(choose_refresh(&[60.0, 72.0, 90.0, 120.0], 90.0), Some(90.0));
        assert_eq!(choose_refresh(&[60.0, 72.0, 120.0], 90.0), Some(72.0));
        assert_eq!(choose_refresh(&[120.0], 90.0), Some(120.0));
        assert_eq!(choose_refresh(&[], 90.0), None);
        assert_eq!(choose_refresh(&[f32::NAN, -1.0], 90.0), None);
        assert_eq!(choose_refresh(&[90.0, 120.0, 144.0], f32::MAX), Some(144.0));
    }

    #[test]
    fn env_clear_colors() {
        assert_eq!(env_clear(0), [0.0, 0.0, 0.0, 1.0]);
        assert_ne!(env_clear(1), env_clear(2));
        assert_eq!(env_clear(99), env_clear(0), "unknown mode is the void");
    }
}
