//! Frame ids the receiver is finished with, assembled or given up.
//!
//! With parity on, a frame can complete before all of its shards land. The
//! trailing shards used to open a second partial for the same id, and its
//! NACK listed nearly the whole frame, so the host resent every frame.

use std::collections::VecDeque;

/// About two seconds of frames at 120 fps. Shards arrive within a few
/// milliseconds of their frame, so a stray one is never older than this.
const REMEMBER: usize = 256;

#[derive(Default)]
pub struct DoneFrames {
    ids: VecDeque<u32>,
}

impl DoneFrames {
    pub fn finish(&mut self, frame_id: u32) {
        if self.ids.len() == REMEMBER {
            self.ids.pop_front();
        }
        self.ids.push_back(frame_id);
    }

    pub fn contains(&self, frame_id: u32) -> bool {
        self.ids.contains(&frame_id)
    }

    /// A new host session numbers its frames from the start again.
    pub fn clear(&mut self) {
        self.ids.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_shards_of_a_finished_frame_are_recognised() {
        let mut done = DoneFrames::default();
        done.finish(7);
        assert!(done.contains(7));
        assert!(!done.contains(8));
    }

    #[test]
    fn only_the_most_recent_frames_are_remembered() {
        let mut done = DoneFrames::default();
        for id in 0..(REMEMBER as u32 + 10) {
            done.finish(id);
        }
        assert!(!done.contains(5));
        assert!(done.contains(REMEMBER as u32 + 9));
        done.clear();
        assert!(!done.contains(REMEMBER as u32 + 9));
    }
}
