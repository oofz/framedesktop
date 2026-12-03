//! Optional echo control for the headset microphone.
//!
//! Off unless the menu asks for it. The friend's complaint was delay,
//! loudness, muffling, and a little static, not a copy of the game coming
//! back. A canceller that is wrong muffles speech, so the default is off.
//!
//! This is not a noise gate. When the mic block does not match the
//! playback reference, the samples are returned untouched, including the
//! first samples of a phrase.
//!
//! Client settings file (`~/.config/framedesktop/settings`):
//! - `mic_echo`: `1`, `true`, `on`, or `yes`. Missing or anything else is off.
//!
//! The menu can call [`set_mic_echo`], which wins over the file. Host
//! command to forward:
//! `cmd=mic_config;gain=0.16;noise=0;echo=0`
//! Gain and noise are applied on the host. Only `echo` is applied here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const ECHO_CAP: usize = 7_200;
const ECHO_MAX_DELAY: usize = 5_760;
const ECHO_CORR_MIN: f32 = 0.65;

/// `0xFF` means follow the settings file. `0` and `1` are forced off and on.
static ECHO_OVERRIDE: AtomicU8 = AtomicU8::new(0xFF);
static ECHO_ACTIVE: AtomicBool = AtomicBool::new(false);
static ECHO_REF: Mutex<VecDeque<i16>> = Mutex::new(VecDeque::new());

pub fn set_override(enabled: bool) {
    ECHO_OVERRIDE.store(u8::from(enabled), Ordering::Relaxed);
}

pub fn override_flag() -> Option<bool> {
    match ECHO_OVERRIDE.load(Ordering::Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn set_active(on: bool) {
    ECHO_ACTIVE.store(on, Ordering::Relaxed);
    if !on {
        if let Ok(mut guard) = ECHO_REF.lock() {
            guard.clear();
        }
    }
}

pub fn active() -> bool {
    ECHO_ACTIVE.load(Ordering::Relaxed)
}

/// Downmixed playback, called from the game-audio thread. Returns immediately
/// when echo is off, and never waits on the microphone thread.
pub fn push_playback_stereo(stereo: &[i16]) {
    if !active() {
        return;
    }
    let Ok(mut guard) = ECHO_REF.try_lock() else {
        return;
    };
    for frame in stereo.chunks_exact(2) {
        let mono = (i32::from(frame[0]) + i32::from(frame[1])) / 2;
        guard.push_back(mono as i16);
    }
    while guard.len() > ECHO_CAP {
        guard.pop_front();
    }
}

pub fn take_reference() -> Vec<i16> {
    match ECHO_REF.lock() {
        Ok(mut guard) => guard.drain(..).collect(),
        Err(_) => Vec::new(),
    }
}

#[allow(dead_code)]
pub fn set_mic_echo(enabled: bool) {
    set_override(enabled);
    set_active(enabled);
}

fn echo_is_on() -> bool {
    if let Some(forced) = override_flag() {
        return forced;
    }
    let Some(path) = crate::settings::default_settings_path() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    flag_in_text(&text, "mic_echo")
}

/// Per-capture-thread echo state. Off until the setting says otherwise.
pub struct Stage {
    cancel: EchoCancel,
    on: bool,
    checked: Instant,
}

impl Stage {
    pub fn new() -> Self {
        Self {
            cancel: EchoCancel::new(),
            on: false,
            checked: Instant::now() - Duration::from_secs(1),
        }
    }

    /// Subtract a matching playback copy. A miss leaves `pcm` unchanged.
    pub fn apply(&mut self, pcm: &mut [u8]) {
        if self.checked.elapsed() >= Duration::from_millis(500) {
            self.on = echo_is_on();
            set_active(self.on);
            self.checked = Instant::now();
            if !self.on {
                self.cancel.clear();
            }
        }
        if !self.on {
            return;
        }
        let reference = take_reference();
        self.cancel.push_reference_i16(&reference);
        self.cancel.apply_s16_bytes(pcm);
    }
}

pub fn flag_in_text(text: &str, key: &str) -> bool {
    for line in text.lines() {
        let Some((found, value)) = line.split_once('=') else {
            continue;
        };
        if found.trim() == key {
            return matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            );
        }
    }
    false
}

pub struct EchoCancel {
    reference: VecDeque<f32>,
}

impl EchoCancel {
    pub fn new() -> Self {
        Self {
            reference: VecDeque::with_capacity(ECHO_CAP),
        }
    }

    pub fn clear(&mut self) {
        self.reference.clear();
    }

    pub fn push_reference_i16(&mut self, mono: &[i16]) {
        for sample in mono {
            self.reference.push_back(f32::from(*sample) / 32_768.0);
        }
        while self.reference.len() > ECHO_CAP {
            self.reference.pop_front();
        }
    }

    /// `None` means the block did not match playback and was not modified.
    pub fn process(&mut self, mic: &[f32]) -> Option<Vec<f32>> {
        let n = mic.len();
        if n == 0 || self.reference.len() < n {
            return None;
        }
        let mic_energy: f32 = mic.iter().map(|sample| sample * sample).sum();
        if mic_energy < 1e-8 {
            return None;
        }
        let max_delay = (self.reference.len() - n).min(ECHO_MAX_DELAY);
        let mut best_corr = 0.0f32;
        let mut best_proj = 0.0f32;
        let mut best_delay = 0usize;
        let mut found = false;
        for delay in 0..=max_delay {
            let start = self.reference.len() - n - delay;
            let Some((corr, proj)) = score(mic, &self.reference, start, mic_energy) else {
                continue;
            };
            if !found || corr.abs() > best_corr.abs() {
                found = true;
                best_corr = corr;
                best_proj = proj;
                best_delay = delay;
            }
            if best_corr.abs() > 0.999 {
                break;
            }
        }
        if !found || best_corr.abs() < ECHO_CORR_MIN {
            return None;
        }
        let start = self.reference.len() - n - best_delay;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let sample = mic[i] - best_proj * self.reference[start + i];
            out.push(sample.clamp(-1.0, 1.0));
        }
        Some(out)
    }

    /// Rewrite `pcm` only when a match was subtracted. A miss leaves the
    /// bytes untouched so speech is not requantized.
    pub fn apply_s16_bytes(&mut self, pcm: &mut [u8]) {
        let mut mic = Vec::with_capacity(pcm.len() / 2);
        for chunk in pcm.chunks_exact(2) {
            mic.push(f32::from(i16::from_le_bytes([chunk[0], chunk[1]])) / 32_768.0);
        }
        let Some(cleaned) = self.process(&mic) else {
            return;
        };
        for (i, sample) in cleaned.iter().enumerate() {
            let quantized = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            pcm[i * 2..i * 2 + 2].copy_from_slice(&quantized.to_le_bytes());
        }
    }

}

impl Default for EchoCancel {
    fn default() -> Self {
        Self::new()
    }
}

fn score(mic: &[f32], reference: &VecDeque<f32>, start: usize, mic_energy: f32) -> Option<(f32, f32)> {
    let n = mic.len();
    if start + n > reference.len() || mic_energy < 1e-8 {
        return None;
    }
    let mut dot = 0.0f32;
    let mut ref_energy = 0.0f32;
    for i in 0..n {
        let sample = reference[start + i];
        dot += mic[i] * sample;
        ref_energy += sample * sample;
    }
    if ref_energy < 1e-8 {
        return None;
    }
    let corr = dot / (mic_energy * ref_energy).sqrt();
    let proj = (dot / ref_energy).clamp(-1.25, 1.25);
    Some((corr, proj))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: u32, count: usize) -> Vec<f32> {
        let mut state = seed;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let unit = ((state >> 16) & 0xffff) as f32 / 65_535.0;
            out.push(unit * 2.0 - 1.0);
        }
        out
    }

    #[test]
    fn mic_echo_defaults_off() {
        assert!(override_flag().is_none());
        assert!(!flag_in_text("preset=1\n", "mic_echo"));
        assert!(!flag_in_text("mic_echo=0\n", "mic_echo"));
        assert!(flag_in_text("mic_echo=1\n", "mic_echo"));
        assert!(flag_in_text("other=1\nmic_echo=on\n", "mic_echo"));
    }

    #[test]
    fn mic_echo_removes_a_delayed_copy_and_leaves_unrelated_speech() {
        let reference = noise(0x1234_5678, 8_000);
        let delay = 800usize;
        let n = 480usize;
        let start = reference.len() - n - delay;
        let echo: Vec<f32> = reference[start..start + n].iter().map(|sample| sample * 0.5).collect();

        let mut cancel = EchoCancel::new();
        for sample in &reference {
            cancel.reference.push_back(*sample);
        }
        let cleaned = cancel.process(&echo).expect("delayed copy should match");
        let energy: f32 = cleaned.iter().map(|sample| sample * sample).sum();
        assert!(energy < 0.05, "echo energy left {energy}");

        let mut speech_cancel = EchoCancel::new();
        for sample in &reference {
            speech_cancel.reference.push_back(*sample);
        }
        let speech: Vec<f32> = (0..n).map(|i| (i as f32 / n as f32) * 0.25).collect();
        assert!(
            speech_cancel.process(&speech).is_none(),
            "unrelated speech must not be rewritten"
        );
    }

    #[test]
    fn mic_echo_finds_a_delay_that_is_not_on_the_coarse_grid() {
        let reference = noise(99, 8_000);
        let delay = 807usize;
        let n = 480usize;
        let start = reference.len() - n - delay;
        let echo: Vec<f32> = reference[start..start + n].iter().copied().collect();
        let mut cancel = EchoCancel::new();
        cancel.reference.extend(reference.iter().copied());
        let cleaned = cancel.process(&echo).expect("off-grid delay should still match");
        let energy: f32 = cleaned.iter().map(|sample| sample * sample).sum();
        assert!(energy < 0.05, "off-grid echo energy left {energy}");
    }
}
