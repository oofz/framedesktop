//! Pure jitter buffer for 48 kHz stereo s16 playback (research §1.5).
//!
//! Frames are indexed by their sample-frame number (`first_frame` from the
//! wire header). Playback starts after a prefill, gaps are concealed with a
//! faded repeat of the last good frame for at most 20 ms and then silence,
//! and a slow occupancy controller bends the resample ratio by at most
//! ±0.1 % so host/headset clock drift never accumulates unbounded.
//! No I/O and no platform code: this module is unit-tested on any OS.

use std::collections::VecDeque;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Default occupancy target: 30 ms of stereo frames.
pub const DEFAULT_TARGET_FRAMES: usize = 1_440;
pub const MIN_TARGET_FRAMES: usize = 960; // 20 ms
pub const MAX_TARGET_FRAMES: usize = 1_920; // 40 ms
/// Faded-repeat concealment lasts at most this long (20 ms).
pub const CONCEAL_FRAMES: usize = 960;
/// Hard cap on buffered audio (200 ms); older frames are shed past this.
const MAX_BUFFER_FRAMES: usize = 9_600;
/// A jump larger than this is treated as a new stream, not a hole.
const RESYNC_FRAMES: i64 = 48_000;

type StereoFrame = (i16, i16);

#[derive(Clone, Debug)]
pub struct JitterBuffer {
    target_frames: usize,
    prefill_frames: usize,
    /// Contiguous frames starting at `head_frame`; `None` is a known hole.
    frames: VecDeque<Option<StereoFrame>>,
    head_frame: Option<u32>,
    /// Fractional read position, in frames, relative to `head_frame`.
    read_pos: f64,
    started: bool,
    last_good: StereoFrame,
    conceal_run: usize,
    late_dropped_frames: u64,
    concealed_frames: u64,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterBuffer {
    pub fn new() -> Self {
        Self::with_target_frames(DEFAULT_TARGET_FRAMES)
    }

    pub fn with_target_frames(target_frames: usize) -> Self {
        let target_frames = target_frames.clamp(MIN_TARGET_FRAMES, MAX_TARGET_FRAMES);
        Self {
            target_frames,
            // Pre-fill 20 ms (two thirds of the 30 ms default) before starting.
            prefill_frames: target_frames * 2 / 3,
            frames: VecDeque::new(),
            head_frame: None,
            read_pos: 0.0,
            started: false,
            last_good: (0, 0),
            conceal_run: 0,
            late_dropped_frames: 0,
            concealed_frames: 0,
        }
    }

    pub fn target_frames(&self) -> usize {
        self.target_frames
    }

    pub fn prefill_frames(&self) -> usize {
        self.prefill_frames
    }

    /// Frames still ahead of the read position.
    pub fn occupancy_frames(&self) -> usize {
        let consumed = self.read_pos.floor().max(0.0) as usize;
        self.frames.len().saturating_sub(consumed)
    }

    /// True once the prefill threshold has been reached and playback runs.
    pub fn is_ready(&self) -> bool {
        self.started
    }

    pub fn late_dropped_frames(&self) -> u64 {
        self.late_dropped_frames
    }

    pub fn concealed_frames(&self) -> u64 {
        self.concealed_frames
    }

    /// Resample ratio (source frames consumed per output frame) in
    /// [0.999, 1.001]. Above target occupancy we consume faster (> 1),
    /// below it we stretch (< 1); the correction is inaudible either way.
    pub fn drift_ratio(&self) -> f64 {
        let error = self.occupancy_frames() as f64 - self.target_frames as f64;
        (1.0 + (error / self.target_frames as f64) * 0.001).clamp(0.999, 1.001)
    }

    /// Push interleaved stereo s16le bytes whose first frame is `first_frame`.
    /// Overlapping frames (the repeated previous packet) overwrite holes and
    /// duplicates alike; frames that are already behind the playhead — late
    /// by definition, and counted once they can never be played — drop.
    pub fn push(&mut self, first_frame: u32, pcm_bytes: &[u8]) {
        let incoming: Vec<StereoFrame> = pcm_bytes
            .chunks_exact(4)
            .map(|c| {
                (
                    i16::from_le_bytes([c[0], c[1]]),
                    i16::from_le_bytes([c[2], c[3]]),
                )
            })
            .collect();
        if incoming.is_empty() {
            return;
        }
        let Some(head) = self.head_frame else {
            self.head_frame = Some(first_frame);
            self.frames = incoming.into_iter().map(Some).collect();
            return;
        };
        let start = first_frame.wrapping_sub(head) as i32 as i64;
        if start.abs() > RESYNC_FRAMES {
            // Stream restarted (or the timeline jumped): re-anchor.
            self.frames.clear();
            self.head_frame = Some(first_frame);
            self.read_pos = 0.0;
            self.started = false;
            self.conceal_run = 0;
            self.frames = incoming.into_iter().map(Some).collect();
            return;
        }
        if start + incoming.len() as i64 <= 0 {
            self.late_dropped_frames += incoming.len() as u64;
            return;
        }
        let (skip, start) = if start < 0 {
            ((-start) as usize, 0usize)
        } else {
            (0, start as usize)
        };
        let usable = &incoming[skip..];
        if start > self.frames.len() {
            let gap = start - self.frames.len();
            self.frames.extend(std::iter::repeat_n(None, gap));
        }
        for (i, frame) in usable.iter().enumerate() {
            let index = start + i;
            if index < self.frames.len() {
                self.frames[index] = Some(*frame);
            } else {
                self.frames.push_back(Some(*frame));
            }
        }
        // Shed the oldest audio past the hard cap rather than grow latency.
        while self.frames.len() > MAX_BUFFER_FRAMES {
            self.frames.pop_front();
            if let Some(head) = self.head_frame {
                self.head_frame = Some(head.wrapping_add(1));
            }
            self.read_pos = (self.read_pos - 1.0).max(0.0);
        }
    }

    /// Fill `out` (interleaved stereo s16) with the next output frames,
    /// applying the drift resample ratio by linear interpolation. Returns
    /// the number of frames written (`out.len() / 2`).
    pub fn pull(&mut self, out: &mut [i16]) -> usize {
        let frames_out = out.len() / CHANNELS;
        if !self.started {
            if self.occupancy_frames() >= self.prefill_frames {
                self.started = true;
            } else {
                out.fill(0);
                return frames_out;
            }
        }
        let ratio = self.drift_ratio();
        for i in 0..frames_out {
            let index = self.read_pos.floor().max(0.0) as usize;
            let frac = (self.read_pos - index as f64) as f32;
            let a = self.frames.get(index).copied().flatten();
            let sample = match a {
                Some(left_right) => {
                    let b = self
                        .frames
                        .get(index + 1)
                        .copied()
                        .flatten()
                        .unwrap_or(left_right);
                    let mix = |x: i16, y: i16| -> i16 {
                        (x as f32 + (y as f32 - x as f32) * frac).round() as i16
                    };
                    let sample = (mix(left_right.0, b.0), mix(left_right.1, b.1));
                    self.last_good = sample;
                    self.conceal_run = 0;
                    sample
                }
                None => {
                    self.conceal_run += 1;
                    if self.conceal_run <= CONCEAL_FRAMES {
                        self.concealed_frames += 1;
                        let gain = (CONCEAL_FRAMES - self.conceal_run) as f32
                            / CONCEAL_FRAMES as f32;
                        (
                            (self.last_good.0 as f32 * gain).round() as i16,
                            (self.last_good.1 as f32 * gain).round() as i16,
                        )
                    } else {
                        (0, 0)
                    }
                }
            };
            out[i * CHANNELS] = sample.0;
            out[i * CHANNELS + 1] = sample.1;
            self.read_pos += ratio;
        }
        // Drop the frames the read position has passed.
        let consumed = self.read_pos.floor().max(0.0) as usize;
        let popped = consumed.min(self.frames.len());
        for _ in 0..popped {
            self.frames.pop_front();
        }
        if popped > 0 {
            if let Some(head) = self.head_frame {
                self.head_frame = Some(head.wrapping_add(popped as u32));
            }
        }
        self.read_pos -= popped as f64;
        if self.frames.is_empty() {
            self.read_pos = 0.0;
        }
        frames_out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(frames: std::ops::Range<u32>) -> Vec<u8> {
        let mut out = Vec::with_capacity(frames.len() * 4);
        for frame in frames {
            let value = (frame % 30_000) as i16;
            out.extend_from_slice(&value.to_le_bytes());
            out.extend_from_slice(&(-value).to_le_bytes());
        }
        out
    }

    fn constant(frames: usize, value: i16) -> Vec<u8> {
        let mut out = Vec::with_capacity(frames * 4);
        for _ in 0..frames {
            out.extend_from_slice(&value.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    #[test]
    fn fill_then_drain_in_order() {
        let mut buffer = JitterBuffer::new();
        buffer.push(100, &pcm(100..1_540));
        assert!(buffer.occupancy_frames() >= buffer.prefill_frames());
        let mut out = [0i16; 480];
        assert_eq!(buffer.pull(&mut out), 240);
        assert!(buffer.is_ready());
        // First output frames are the first pushed frames, in order.
        assert_eq!(out[0], 100);
        assert_eq!(out[1], -100);
        assert_eq!(out[2], 101);
        assert_eq!(out[4], 102);
    }

    #[test]
    fn prefill_holds_silence_until_threshold() {
        let mut buffer = JitterBuffer::new();
        buffer.push(0, &constant(240, 5_000));
        let mut out = [7i16; 480];
        buffer.pull(&mut out);
        assert!(!buffer.is_ready());
        assert!(out.iter().all(|sample| *sample == 0));
    }

    #[test]
    fn gap_conceals_with_faded_repeat_then_silence() {
        let mut buffer = JitterBuffer::new();
        buffer.push(0, &constant(1_440, 8_000));
        let mut out = [0i16; 480];
        // Drain the real audio (constant, so drift stretching is invisible).
        for _ in 0..8 {
            buffer.pull(&mut out);
        }
        // Now in the gap: faded repeats of the last frame, below full level.
        buffer.pull(&mut out);
        assert!(buffer.concealed_frames() > 0);
        assert!(out.iter().any(|sample| *sample > 0 && *sample < 8_000));
        // After >20 ms of concealment the output is pure silence.
        for _ in 0..6 {
            buffer.pull(&mut out);
        }
        assert!(out.iter().all(|sample| *sample == 0));
    }

    #[test]
    fn late_frames_drop_and_count() {
        let mut buffer = JitterBuffer::new();
        buffer.push(0, &pcm(0..1_440));
        let mut out = [0i16; 480];
        buffer.pull(&mut out); // playhead passes frame 240
        let before = buffer.late_dropped_frames();
        buffer.push(0, &pcm(0..240)); // entirely behind the playhead
        assert_eq!(buffer.late_dropped_frames(), before + 240);
    }

    #[test]
    fn drift_ratio_sign_follows_occupancy() {
        let mut low = JitterBuffer::new();
        low.push(0, &constant(240, 100));
        assert!(low.drift_ratio() < 1.0, "under target stretches: {}", low.drift_ratio());

        let mut high = JitterBuffer::new();
        high.push(0, &constant(4_000, 100));
        assert!(high.drift_ratio() > 1.0, "over target drains: {}", high.drift_ratio());
    }

    #[test]
    fn drift_ratio_clamps_to_in_audible_band() {
        let empty = JitterBuffer::new();
        assert!(empty.drift_ratio() >= 0.999);
        let mut full = JitterBuffer::new();
        full.push(0, &constant(9_000, 100));
        assert!(full.drift_ratio() <= 1.001);
        assert!(full.drift_ratio() >= 0.999);
    }
}
