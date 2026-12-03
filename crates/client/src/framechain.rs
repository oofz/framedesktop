//! Reference-chain tracking for assembled video frames.
//!
//! A frame may only be decoded after the frame it references. Frames that
//! complete late (retransmitted shards finishing an old frame after a
//! newer one) or twice (the same frame completed again from duplicate
//! shards) are stale: they must be dropped *without* breaking the chain,
//! or one duplicate would discard every following P-frame until the next
//! keyframe.

/// Which assembled frames may go to the decoder, in arrival order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameChain {
    /// Last frame accepted in reference order; the next P-frame must be
    /// `reference + 1`.
    reference: Option<u32>,
    /// Newest frame id that has finished assembling, accepted or not.
    last_completed: Option<u32>,
}

impl FrameChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while no reference frame is held and a keyframe is needed.
    pub fn needs_keyframe(&self) -> bool {
        self.reference.is_none()
    }

    /// Drop the reference (a frame expired, the decode queue overflowed,
    /// or a fresh keyframe was requested). Completed ids are remembered
    /// so late duplicates of them stay stale.
    pub fn reset(&mut self) {
        self.reference = None;
    }

    /// Last in-order frame id, for recovery requests (`0` when none).
    pub fn last_decoded(&self) -> u32 {
        self.reference.unwrap_or(0)
    }

    /// Offer one assembled frame. Returns `true` when it may be decoded:
    /// a keyframe always may; a P-frame only as the exact successor of
    /// the current reference. Stale/duplicate frames return `false` and
    /// leave the chain untouched; a genuine gap breaks the chain (the
    /// caller will ask for a keyframe) and also returns `false`.
    pub fn accept(&mut self, frame_id: u32, keyframe: bool) -> bool {
        if keyframe {
            self.reference = Some(frame_id);
            self.last_completed = Some(frame_id);
            return true;
        }
        match self.reference {
            Some(prev) if frame_id == prev.wrapping_add(1) => {
                self.reference = Some(frame_id);
                self.last_completed = Some(frame_id);
                true
            }
            // Already decoded or superseded: a late duplicate must not
            // break the chain for the frames that follow it.
            Some(prev) if frame_id <= prev => false,
            // A gap, or no reference at all: this frame cannot be decoded
            // and nothing after it can either, until a keyframe lands.
            _ => {
                if self.last_completed.is_none_or(|last| frame_id > last) {
                    self.last_completed = Some(frame_id);
                }
                self.reference = None;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_then_sequential_p_frames_are_accepted() {
        let mut chain = FrameChain::new();
        assert!(chain.needs_keyframe());
        assert!(!chain.accept(7, false), "P-frame with no reference");
        assert!(chain.accept(7, true));
        assert!(!chain.needs_keyframe());
        assert!(chain.accept(8, false));
        assert!(chain.accept(9, false));
        assert_eq!(chain.last_decoded(), 9);
    }

    #[test]
    fn duplicate_completion_does_not_break_the_chain() {
        // Regression: retransmitted shards completed old frames a second
        // time; treating those as a broken chain discarded ~90% of all
        // assembled frames and left only keyframes to decode (~7 fps).
        let mut chain = FrameChain::new();
        assert!(chain.accept(10, true));
        assert!(chain.accept(11, false));
        assert!(!chain.accept(11, false), "exact duplicate");
        assert!(!chain.accept(10, false), "older frame completing late");
        assert!(!chain.accept(11, false));
        assert!(chain.accept(12, false), "chain survives duplicates");
        assert!(chain.accept(13, false));
    }

    #[test]
    fn gap_breaks_chain_until_next_keyframe() {
        let mut chain = FrameChain::new();
        assert!(chain.accept(1, true));
        assert!(chain.accept(2, false));
        assert!(!chain.accept(4, false), "frame 3 never arrived");
        assert!(chain.needs_keyframe());
        assert!(!chain.accept(5, false), "still no reference");
        assert!(!chain.accept(3, false), "late frame 3 is stale now");
        assert!(chain.accept(6, true), "keyframe restarts the chain");
        assert!(chain.accept(7, false));
    }

    #[test]
    fn reset_forces_keyframe_but_keeps_duplicates_stale() {
        let mut chain = FrameChain::new();
        assert!(chain.accept(20, true));
        assert!(chain.accept(21, false));
        chain.reset();
        assert!(chain.needs_keyframe());
        assert!(!chain.accept(21, false), "duplicate of a decoded frame");
        assert!(chain.accept(30, true));
        assert!(chain.accept(31, false));
    }
}
