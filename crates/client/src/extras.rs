//! Small Wave-B feature logic, each piece pure and tested:
//! refresh-rate choice (H11), recommended desktop size (W8), HDR
//! tone mapping (Q5), environment backdrop colours (H8/H15),
//! display gamma (H17), and the stored-host list (H12).

/// Caps the host already parses. `rates` is the runtime list in millihertz.
/// An empty list is `rates=` with nothing after it, which is what the first
/// caps sends when the stream starts before the XR session enumerates.
pub fn caps_text(codecs: &str, refresh_millihz: u32, rates: &[u32]) -> String {
    let listed = rates.iter().map(|rate| rate.to_string()).collect::<Vec<_>>().join(",");
    format!("cmd=caps;codecs={codecs};refresh={refresh_millihz};rates={listed};maxw=8192;maxh=4352")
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

/// Recommended desktop size in pixels for a panel of `angular_deg` at
/// `panel_ppd` pixels per degree and the given aspect (W8): rendering
/// the desktop near 1 desktop pixel per panel pixel keeps text crisp
/// without wasting encode bandwidth, so the recommended width is the
/// panel's on-screen footprint rounded to a multiple of 16.
pub fn recommended_desktop(angular_deg: f32, panel_ppd: f32, aspect: f32) -> (u32, u32) {
    let ppd = if panel_ppd.is_finite() && panel_ppd > 0.0 { panel_ppd } else { 20.0 };
    let width = (angular_deg.max(1.0) * ppd).round() as u32;
    let width = (width / 16).max(1) * 16;
    let aspect = if aspect.is_finite() && aspect > 0.1 { aspect } else { 16.0 / 9.0 };
    (width, ((width as f32 / aspect) as u32 / 8).max(1) * 8)
}

/// Reinhard tone map of one linear HDR sample to `0..=1` (Q5 fallback
/// path for showing HDR desktops on the SDR panels).
pub fn tonemap_reinhard(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    x / (1.0 + x)
}

/// Whether a captured desktop should be treated as HDR for the UI
/// label / tone-map decision.
pub fn is_hdr_space(space_name: &str) -> bool {
    let s = space_name.to_ascii_uppercase();
    s.contains("HDR") || s.contains("2084") || s.contains("SCRgb") || s.contains("16040776")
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

/// Gamma-correct one linear sample (H17 display math, used by the
/// fallback CPU paths; the swapchain pipeline handles the common case).
pub fn gamma_correct(x: f32, gamma: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let g = if gamma.is_finite() && gamma > 0.1 { gamma } else { 2.2 };
    x.clamp(0.0, 1.0).powf(1.0 / g)
}

/// Parse the stored-hosts file into displayable host addresses (H12).
/// Secrets are never returned: the UI lists hosts, not keys. Lines are
/// `host=<addr>;secret=<hex>`; malformed lines are skipped.
pub fn stored_host_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(host) = framedesktop_protocol::control_get(line.trim(), "host") {
            if !host.is_empty() && !out.iter().any(|h| h == host) {
                out.push(host.to_string());
            }
        }
    }
    out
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
        assert_eq!(early, "cmd=caps;codecs=1,3;refresh=0;rates=;maxw=8192;maxh=4352");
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
    fn recommended_desktop_matches_panel_footprint() {
        // 80 degrees at ~20 px/deg -> ~1600 px wide, 16-aligned.
        let (w, h) = recommended_desktop(80.0, 20.0, 21.0 / 9.0);
        assert_eq!(w % 16, 0);
        assert!((1500..=1700).contains(&w), "width {w}");
        assert!(h < w);
        let (w2, _) = recommended_desktop(80.0, 0.0, 0.0);
        assert!(w2 > 0);
    }

    #[test]
    fn tonemap_and_hdr_detection() {
        assert_eq!(tonemap_reinhard(0.0), 0.0);
        assert!((tonemap_reinhard(1.0) - 0.5).abs() < 1e-6);
        assert!(tonemap_reinhard(9.0) > 0.89 && tonemap_reinhard(9.0) < 1.0);
        assert!(is_hdr_space("HDR10 / 2084"));
        assert!(!is_hdr_space("RGB_FULL_G22_NONE_P709"));
    }

    #[test]
    fn env_and_gamma_math() {
        assert_eq!(env_clear(0), [0.0, 0.0, 0.0, 1.0]);
        assert_ne!(env_clear(1), env_clear(2));
        assert_eq!(env_clear(99), env_clear(0), "unknown mode is the void");
        assert!((gamma_correct(0.25, 2.0) - 0.5).abs() < 1e-6);
        assert_eq!(gamma_correct(-1.0, 2.2), 0.0);
    }

    #[test]
    fn stored_hosts_list_never_leaks_secrets() {
        let text = "host=10.0.0.1:27500;secret=abcd\nhost=10.0.0.2:27500;secret=ef01\nhost=10.0.0.1:27500;secret=abcd\ngarbage\n";
        let names = stored_host_names(text);
        assert_eq!(names, ["10.0.0.1:27500", "10.0.0.2:27500"]);
        assert!(names.iter().all(|n| !n.contains("secret") && !n.contains("abcd")));
    }
}
