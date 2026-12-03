//! Numeric environment overrides and test-only launch flags for measuring
//! the stream, read only under `--dev`. A build without the `dev` feature
//! has neither: every knob is `None` and every flag is absent.

#[cfg(feature = "dev")]
pub fn dev_knob(name: &str) -> Option<u32> {
    if !crate::devlog::requested() {
        return None;
    }
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

#[cfg(not(feature = "dev"))]
#[inline(always)]
pub fn dev_knob(_name: &str) -> Option<u32> {
    None
}

/// A launch flag that only measurement builds understand (`--overlay-card`).
#[cfg(feature = "dev")]
pub fn dev_arg(flag: &str) -> bool {
    std::env::args().any(|arg| arg == flag)
}

#[cfg(not(feature = "dev"))]
#[inline(always)]
pub fn dev_arg(_flag: &str) -> bool {
    false
}

#[cfg(all(test, not(feature = "dev")))]
mod tests {
    #[test]
    fn a_distribution_build_ignores_dev_mode_and_every_knob() {
        std::env::set_var("FRAME_DESKTOP_DEV", "1");
        std::env::set_var("FRAME_DESKTOP_NV_PRESET", "7");
        std::env::set_var("FRAME_DESKTOP_DROP_PERMILLE", "500");
        assert!(!crate::devlog::requested());
        assert_eq!(super::dev_knob("FRAME_DESKTOP_NV_PRESET"), None);
        assert_eq!(super::dev_knob("FRAME_DESKTOP_DROP_PERMILLE"), None);
        assert!(!super::dev_arg("--overlay-card"));
        for name in ["FRAME_DESKTOP_DEV", "FRAME_DESKTOP_NV_PRESET", "FRAME_DESKTOP_DROP_PERMILLE"] {
            std::env::remove_var(name);
        }
    }

    #[test]
    fn a_distribution_build_writes_no_check_image_or_dump() {
        assert!(crate::framepipe::Dump::open().is_none());
    }
}

#[cfg(all(test, feature = "dev"))]
mod tests {
    #[test]
    fn an_unset_knob_reads_none() {
        assert_eq!(super::dev_knob("FRAME_DESKTOP_KNOB_THAT_IS_NEVER_SET"), None);
        assert!(!super::dev_arg("--flag-that-is-never-passed"));
    }
}
