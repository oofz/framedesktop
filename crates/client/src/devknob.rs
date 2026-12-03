//! Environment overrides for measuring the decoder. A build without the
//! `dev` feature reads none of them.

#[cfg(feature = "dev")]
pub fn dev_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(not(feature = "dev"))]
#[inline(always)]
pub fn dev_env(_name: &str) -> Option<String> {
    None
}

#[cfg(all(test, not(feature = "dev")))]
mod tests {
    #[test]
    fn a_distribution_build_reads_no_decoder_knob() {
        std::env::set_var("FRAME_DESKTOP_ZERO_COPY", "0");
        assert_eq!(super::dev_env("FRAME_DESKTOP_ZERO_COPY"), None);
        std::env::remove_var("FRAME_DESKTOP_ZERO_COPY");
    }
}
