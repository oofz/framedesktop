//! How much Reed-Solomon parity each video frame carries.

/// Parity per-mille of the data shards for one frame. A headset that keeps
/// assembling shards after an early FEC completion gets none: the trailing
/// shards opened a second partial that asked for nearly the whole frame again.
pub fn parity_share(fec_safe: bool, keyframe: bool, loss_permille: u32) -> u16 {
    if !fec_safe {
        0
    } else if keyframe || loss_permille > 5 {
        100
    } else {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parity_only_goes_to_a_headset_that_drops_finished_frames() {
        assert_eq!(parity_share(false, true, 50), 0);
        assert_eq!(parity_share(false, false, 0), 0);
        assert_eq!(parity_share(true, false, 0), 50);
        assert_eq!(parity_share(true, false, 6), 100);
        assert_eq!(parity_share(true, true, 0), 100);
    }
}
