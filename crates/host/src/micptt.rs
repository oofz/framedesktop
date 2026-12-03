//! Fixed preroll in front of the virtual mic. Not a talk gate.
//!
//! The headset mic stays open. The game's talk button is the hold. This
//! queue keeps 30 ms so a late packet does not click, and it never pads a
//! hole with silence. Padding played the hole first and held the rest of
//! the phrase, which cut the start and the end. A jump of 100 ms or more
//! drops stale audio instead of playing it late.
//!
//! The 30 ms wait happens once, when the render device opens. It does not
//! run again on each talk press.

use std::collections::VecDeque;

/// 48 kHz mono frames kept before the device (30 ms).
pub const QUEUE_TARGET_FRAMES: usize = 1_440;
/// Frames that pull the queue back to the target (45 ms).
pub const QUEUE_MAX_FRAMES: usize = 2_160;
/// How full the render buffer is allowed to get, in milliseconds.
pub const RENDER_AHEAD_MS: u32 = 10;

/// Click ramp, in frames. One step is taken on the first live or missing
/// sample, so this is not a gate that waits to open.
const EDGE_FRAMES: f32 = 32.0;
const JOIN_FADE: usize = 48;
const RESYNC_FRAMES: i32 = 4_800;

pub fn preroll_ms() -> u64 {
    QUEUE_TARGET_FRAMES as u64 * 1_000 / 48_000
}

/// True once the fixed preroll is gathered, and then for the rest of the
/// device session. Callers must not write silence while this is false.
pub fn playback_ready(primed: bool, queued: usize) -> bool {
    primed || queued >= QUEUE_TARGET_FRAMES
}

pub fn render_ahead_frames(rate: u32, buffer_frames: u32, period_frames: u32) -> u32 {
    let rate = rate.max(1);
    let buffer_frames = buffer_frames.max(1);
    // A device that already gave us a short buffer (the 22 ms open on the
    // virtual mic) must be filled. Leaving it half empty makes that driver
    // conceal, which turns the voice into a muffled smear. A large buffer
    // stays capped at one period so we do not go back to a full 100 ms.
    let buffer_ms = u64::from(buffer_frames) * 1_000 / u64::from(rate);
    if buffer_ms <= 30 {
        return buffer_frames;
    }
    let want = (u64::from(rate) * u64::from(RENDER_AHEAD_MS) / 1_000).max(1) as u32;
    want.max(period_frames).min(buffer_frames).max(1)
}

pub fn period_frames(hns: i64, rate: u32) -> u32 {
    if hns <= 0 || rate == 0 {
        return 0;
    }
    let frames = (hns as i128).saturating_mul(i128::from(rate)) / 10_000_000;
    if frames <= 0 {
        0
    } else if frames > i128::from(u32::MAX) {
        u32::MAX
    } else {
        frames as u32
    }
}

/// Move `current` one step toward `target`. The first call already moves,
/// and a full open or close takes under 1 ms.
pub fn approach(current: f32, target: f32) -> f32 {
    let step = 1.0 / EDGE_FRAMES;
    let delta = (target - current).clamp(-step, step);
    (current + delta).clamp(0.0, 1.0)
}

fn resync(gap: i32) -> bool {
    gap >= RESYNC_FRAMES || gap <= -RESYNC_FRAMES
}

pub fn enqueue_block(
    queue: &mut VecDeque<i16>,
    expected_frame: &mut Option<u32>,
    position: &mut f64,
    first_frame: u32,
    samples: &[i16],
) {
    if samples.is_empty() {
        return;
    }
    let finish = first_frame.wrapping_add(samples.len() as u32);
    match *expected_frame {
        None => {
            queue.extend(samples.iter().copied());
            *expected_frame = Some(finish);
        }
        Some(expected) => {
            let gap = first_frame.wrapping_sub(expected) as i32;
            if resync(gap) {
                queue.clear();
                *position = 0.0;
                queue.extend(samples.iter().copied());
                *expected_frame = Some(finish);
            } else if gap >= 0 {
                queue.extend(samples.iter().copied());
                *expected_frame = Some(finish);
            } else {
                let trim = ((-gap) as usize).min(samples.len());
                queue.extend(samples[trim..].iter().copied());
                if trim < samples.len() {
                    *expected_frame = Some(finish);
                }
            }
        }
    }
}

pub fn catch_up(queue: &mut VecDeque<i16>, position: &mut f64) {
    if queue.len() <= QUEUE_MAX_FRAMES {
        return;
    }
    let drop_n = queue.len() - QUEUE_TARGET_FRAMES;
    fade_join(queue, drop_n);
    let drop_n = drop_n.min(queue.len());
    for _ in 0..drop_n {
        queue.pop_front();
    }
    *position = (*position - drop_n as f64).max(0.0);
    if queue.is_empty() {
        *position = 0.0;
    }
}

fn fade_join(queue: &mut VecDeque<i16>, drop_n: usize) {
    let fade = JOIN_FADE.min(drop_n).min(queue.len().saturating_sub(drop_n));
    for i in 0..fade {
        let t = (i as f32 + 1.0) / (fade as f32 + 1.0);
        let old = f32::from(queue[i]);
        let new = f32::from(queue[drop_n + i]);
        let mixed = old * (1.0 - t) + new * t;
        queue[drop_n + i] = mixed.round().clamp(-32_768.0, 32_767.0) as i16;
    }
}

pub struct Pulled {
    pub sample: i16,
    pub live: bool,
}

pub fn pull(queue: &mut VecDeque<i16>, position: &mut f64, step: f64) -> Pulled {
    let live = (position.floor() as usize) < queue.len();
    let sample = if live { take_frame(queue, *position) } else { 0 };
    advance(queue, position, step);
    Pulled { sample, live }
}

pub fn take_frame(queue: &VecDeque<i16>, position: f64) -> i16 {
    if queue.is_empty() {
        return 0;
    }
    let index = position.floor() as usize;
    if index >= queue.len() {
        return 0;
    }
    let frac = (position - index as f64) as f32;
    if frac <= 0.000_1 || index + 1 >= queue.len() {
        return queue[index];
    }
    let s0 = f32::from(queue[index]);
    let s1 = f32::from(queue[index + 1]);
    (s0 + (s1 - s0) * frac).round().clamp(-32_768.0, 32_767.0) as i16
}

pub fn advance(queue: &mut VecDeque<i16>, position: &mut f64, step: f64) {
    *position += step;
    let consumed = (*position).floor().max(0.0) as usize;
    let consumed = consumed.min(queue.len());
    for _ in 0..consumed {
        queue.pop_front();
    }
    *position -= consumed as f64;
    if queue.is_empty() || *position < 0.0 {
        *position = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_ahead_is_one_period_not_the_old_100ms_buffer() {
        assert_eq!(period_frames(1_000_000, 48_000), 4_800);
        assert_eq!(render_ahead_frames(48_000, 4_800, 480), 480);
        assert_eq!(render_ahead_frames(48_000, 4_800, 0), 480);
        assert_eq!(render_ahead_frames(48_000, 200, 480), 200);
        // 22 ms and 30 ms device buffers are filled. Past that, cap at 10 ms.
        assert_eq!(render_ahead_frames(48_000, 1_056, 480), 1_056);
        assert_eq!(render_ahead_frames(48_000, 1_440, 480), 1_440);
        assert_eq!(render_ahead_frames(48_000, 1_488, 480), 480);
        assert_eq!(preroll_ms(), 30);
    }

    #[test]
    fn preroll_waits_once_and_does_not_close_again() {
        assert!(!playback_ready(false, 0));
        assert!(!playback_ready(false, QUEUE_TARGET_FRAMES - 1));
        assert!(playback_ready(false, QUEUE_TARGET_FRAMES));
        assert!(playback_ready(true, 0));
    }

    #[test]
    fn enqueue_block_skips_a_short_hole_instead_of_padding_silence() {
        let mut queue = VecDeque::new();
        let mut expected = None;
        let mut position = 0.0;
        enqueue_block(&mut queue, &mut expected, &mut position, 0, &[1, 2, 3]);
        enqueue_block(&mut queue, &mut expected, &mut position, 5, &[6]);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 6]);
        assert_eq!(expected, Some(6));
        enqueue_block(&mut queue, &mut expected, &mut position, 4, &[99, 99, 7]);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 6, 7]);
        assert_eq!(expected, Some(7));
    }

    #[test]
    fn a_large_timeline_jump_drops_stale_audio() {
        let mut queue = VecDeque::new();
        let mut expected = None;
        let mut position = 12.0;
        enqueue_block(&mut queue, &mut expected, &mut position, 0, &[1, 2, 3, 4]);
        enqueue_block(&mut queue, &mut expected, &mut position, 20_000, &[8, 9]);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), vec![8, 9]);
        assert_eq!(position, 0.0);
        assert_eq!(expected, Some(20_002));
    }

    #[test]
    fn catch_up_keeps_the_newest_target() {
        let mut queue: VecDeque<i16> = (0..3_000).map(|v| v as i16).collect();
        let mut position = 4.0;
        catch_up(&mut queue, &mut position);
        assert_eq!(queue.len(), QUEUE_TARGET_FRAMES);
        assert_eq!(queue.back().copied(), Some(2_999));
        assert!(position <= 4.0);
    }

    #[test]
    fn approach_moves_on_the_first_sample_and_finishes_inside_a_millisecond() {
        let mut level = 0.0;
        level = approach(level, 1.0);
        assert!(level > 0.0, "the ramp must open on the first sample");
        for _ in 0..40 {
            level = approach(level, 1.0);
        }
        assert!((level - 1.0).abs() < 1e-4);
        for _ in 0..40 {
            level = approach(level, 0.0);
        }
        assert!(level < 1e-4);
    }
}
