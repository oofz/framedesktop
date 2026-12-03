//! SteamVR switching, client side (V1, research doc sections 2.3-2.4).
//!
//! The menu label is a pure function of the host-reported VR state. The
//! forward gesture is a double-tap of the right Menu button — an ordinary
//! application-bindable button. The runtime-reserved system button is
//! never used: it is not delivered to applications, and while PC VR is in
//! front this app is not the foreground app anyway. Return happens via
//! the platform dashboard plus a fresh HELLO (no re-pairing).
//!
//! Coordinator ruling (recorded per the anti-battle rules): the right
//! Menu button keeps its single-tap meaning (toggle the settings panel);
//! a double-tap within 350 ms is the Launch/Return gesture. The UI/input
//! section's model is unchanged; this module only decides timing/labels.

use std::time::{Duration, Instant};

pub const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(350);

/// (label, enabled) for the Launch/Return menu item.
pub fn menu_label(state: &str, vrserver_running: bool) -> (&'static str, bool) {
    match state {
        "launching" => ("Launching SteamVR...", false),
        "in_vr" => ("In VR", false),
        "returning" | "resuming" => ("Returning to desktop...", false),
        "failed" => ("Launch SteamVR", true),
        // Desktop: when a VR server is still running (started externally or
        // left idling after a dashboard disconnect), the action returns to it.
        _ if vrserver_running => ("Return to VR", true),
        _ => ("Launch SteamVR", true),
    }
}

/// Whether activating the item should re-launch (vs. simply yield).
pub fn is_return_to_vr(state: &str, vrserver_running: bool) -> bool {
    state == "desktop" && vrserver_running
}

/// Double-tap detector for the right Menu button.
#[derive(Default)]
pub struct DoubleTap {
    last: Option<Instant>,
}

impl DoubleTap {
    pub fn new() -> Self {
        Self { last: None }
    }

    /// Feed one tap; returns true when this tap completes a double-tap.
    pub fn on_tap(&mut self, now: Instant) -> bool {
        let double = self
            .last
            .is_some_and(|at| now.duration_since(at) <= DOUBLE_TAP_WINDOW);
        self.last = if double { None } else { Some(now) };
        double
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_logic_follows_host_state() {
        assert_eq!(menu_label("desktop", false), ("Launch SteamVR", true));
        assert_eq!(menu_label("desktop", true), ("Return to VR", true));
        assert_eq!(menu_label("launching", false).1, false);
        assert_eq!(menu_label("in_vr", true), ("In VR", false));
        assert_eq!(menu_label("returning", false).1, false);
        assert_eq!(menu_label("failed", false), ("Launch SteamVR", true));
        assert_eq!(menu_label("unknown-state", false), ("Launch SteamVR", true));
        assert!(is_return_to_vr("desktop", true));
        assert!(!is_return_to_vr("desktop", false));
    }

    #[test]
    fn double_tap_within_window_only() {
        let mut taps = DoubleTap::new();
        let t0 = Instant::now();
        assert!(!taps.on_tap(t0));
        assert!(taps.on_tap(t0 + Duration::from_millis(300)));
        // A third tap starts a new pair.
        assert!(!taps.on_tap(t0 + Duration::from_millis(400)));
        let mut slow = DoubleTap::new();
        assert!(!slow.on_tap(t0));
        assert!(!slow.on_tap(t0 + Duration::from_millis(600)));
    }
}
