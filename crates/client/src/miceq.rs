//! Microphone EQ and the fixed per-source level.
//!
//! Valve's headset plugin (`valve_deckard_mic`) has no control ports. An
//! impulse through it, both channels the same, measures:
//! 100 Hz +0.48 dB, 1 kHz -3.66 dB, 4 kHz -5.94 dB.
//! That is a resonant high-pass at 80 Hz (Q 1.4), a -3 dB peak at 5 kHz
//! (Q 1.2), and -3.62 dB of gain. `Chain::valve` is that curve, for the
//! raw ALSA mic if it can be opened.
//!
//! The node after that EQ is not a PipeWire link target, and neither is
//! the raw mic. The stream that does open is the Pulse default, which
//! already ran the plugin and then the WebRTC gain control and the noise
//! suppressor. A second copy of the plugin would add another 100 Hz bump
//! and another 5 kHz dip. `Chain::proximity` is the curve for that path:
//! high-pass at 130 Hz, a low shelf of -6 dB at 180 Hz, and +2.5 dB at
//! 3.5 kHz. The shelf is the close-mic boom cut. The 3.5 kHz lift is
//! there because the suppressor is still in this path. Valve's plugin
//! does not have a presence lift.
//!
//! Level is a fixed multiply. The loudest 200 ms on the Pulse default
//! measured -23.3 dBFS RMS, peak -11.2 dBFS. -1 dB puts that window at
//! -24.3 dBFS RMS and -12.2 dBFS peak. It does not move with the signal.
//! A sample that would still exceed about -1 dBFS is bent down so it is
//! not hard-clipped at full scale.

use super::miccapture::Tap;

const RATE: f32 = 48_000.0;

/// Added to the processed source, and to the raw source after `Chain::valve`.
/// -1 dB, 6 dB under the previous +5 dB.
pub const PROCESSED_GAIN_DB: f32 = -1.0;

/// Linear level of about -1 dBFS. `10^(-1/20)`.
const KNEE_LINEAR: f32 = 0.8912509;

/// Bend samples louder than about -1 dBFS. The result stays under full scale.
fn soft_knee(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= KNEE_LINEAR {
        return x;
    }
    let room = 1.0 - KNEE_LINEAR;
    let excess = ax - KNEE_LINEAR;
    let shaped = KNEE_LINEAR + room * (excess / (room + excess));
    // A huge input would round onto the i16 rail. Stay one count under it.
    let limit = 32766.0 / 32767.0;
    shaped.min(limit).copysign(x)
}

pub fn gain_for(tap: Tap) -> f32 {
    match tap {
        // The EQ node is the level that was clear before the canceller's
        // gain control wound up. The host's 0.16 stays the trim.
        Tap::Eq => 1.0,
        Tap::Raw | Tap::Processed => 10f32.powf(PROCESSED_GAIN_DB / 20.0),
    }
}

struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn from_coeffs(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn highpass(fc: f32, q: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * fc / RATE;
        let (sw, cw) = w0.sin_cos();
        let alpha = sw / (2.0 * q);
        Self::from_coeffs(
            (1.0 + cw) / 2.0,
            -(1.0 + cw),
            (1.0 + cw) / 2.0,
            1.0 + alpha,
            -2.0 * cw,
            1.0 - alpha,
        )
    }

    fn peak(fc: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * fc / RATE;
        let (sw, cw) = w0.sin_cos();
        let alpha = sw / (2.0 * q);
        Self::from_coeffs(
            1.0 + alpha * a,
            -2.0 * cw,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cw,
            1.0 - alpha / a,
        )
    }

    /// Low shelf, slope S = 1.
    fn low_shelf(fc: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * fc / RATE;
        let (sw, cw) = w0.sin_cos();
        // Shelf slope S = 1, so alpha = sin(w0)/2 * sqrt(2).
        let alpha = (sw / 2.0) * 2.0f32.sqrt();
        let sq = a.sqrt();
        Self::from_coeffs(
            a * ((a + 1.0) - (a - 1.0) * cw + 2.0 * sq * alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cw),
            a * ((a + 1.0) - (a - 1.0) * cw - 2.0 * sq * alpha),
            (a + 1.0) + (a - 1.0) * cw + 2.0 * sq * alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cw),
            (a + 1.0) + (a - 1.0) * cw - 2.0 * sq * alpha,
        )
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    #[cfg(test)]
    fn mag(&self, freq: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * freq / RATE;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }
}

pub struct Chain {
    stages: Vec<Biquad>,
    /// Gain that belongs to the curve itself. Not the speech trim.
    curve_gain: f32,
    name: &'static str,
}

impl Chain {
    pub fn for_tap(tap: Tap) -> Self {
        match tap {
            Tap::Eq => Self::bypass(),
            Tap::Raw => Self::valve(),
            Tap::Processed => Self::proximity(),
        }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    fn bypass() -> Self {
        Self { stages: Vec::new(), curve_gain: 1.0, name: "off" }
    }

    /// Measured Valve plugin. High-pass 80 Hz Q 1.4, peak 5 kHz -3 dB Q 1.2, then -3.62 dB.
    fn valve() -> Self {
        Self {
            stages: vec![Biquad::highpass(80.0, 1.4), Biquad::peak(5_000.0, 1.2, -3.0)],
            curve_gain: 10f32.powf(-3.618_287_9 / 20.0),
            name: "valve",
        }
    }

    /// Boom cut for a source that already went through Valve's plugin and the suppressor.
    fn proximity() -> Self {
        Self {
            stages: vec![
                Biquad::highpass(130.0, 1.0 / 2.0f32.sqrt()),
                Biquad::low_shelf(180.0, -6.0),
                Biquad::peak(3_500.0, 1.0, 2.5),
            ],
            curve_gain: 1.0,
            name: "proximity",
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let mut y = x;
        for stage in &mut self.stages {
            y = stage.process(y);
        }
        y * self.curve_gain
    }

    #[cfg(test)]
    pub fn response_db(&self, freq: f32) -> f32 {
        let mut m = self.curve_gain;
        for stage in &self.stages {
            m *= stage.mag(freq);
        }
        20.0 * m.max(1.0e-12).log10()
    }

    /// EQ, then the fixed speech trim, then the soft knee. No follower.
    pub fn apply(&mut self, pcm: &mut [u8], gain: f32) {
        for frame in pcm.chunks_exact_mut(2) {
            let s = i16::from_le_bytes([frame[0], frame[1]]) as f32 / 32768.0;
            let y = soft_knee(self.process(s) * gain);
            frame.copy_from_slice(&((y * 32767.0) as i16).to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proximity_response_at_100_1k_and_4k() {
        let eq = Chain::proximity();
        let at = |hz| eq.response_db(hz);
        // High-pass plus the low shelf. Well down at 100 Hz.
        assert!(at(100.0) < -8.0, "{}", at(100.0));
        // Voice band stays put. The +2.5 dB peak is centered at 3.5 kHz.
        assert!((at(1_000.0) - 0.21).abs() < 0.6, "{}", at(1_000.0));
        assert!((at(4_000.0) - 2.32).abs() < 0.6, "{}", at(4_000.0));
    }

    #[test]
    fn valve_curve_matches_the_plugin_at_100_1k_and_4k() {
        let eq = Chain::valve();
        // Impulse through valve_deckard_mic: +0.48, -3.66, -5.94.
        assert!((eq.response_db(100.0) - 0.48).abs() < 1.0, "{}", eq.response_db(100.0));
        assert!((eq.response_db(1_000.0) - (-3.66)).abs() < 0.5, "{}", eq.response_db(1_000.0));
        assert!((eq.response_db(4_000.0) - (-5.94)).abs() < 0.5, "{}", eq.response_db(4_000.0));
    }

    #[test]
    fn processed_gain_is_minus_1_db_not_plus_5() {
        assert_eq!(PROCESSED_GAIN_DB, -1.0);
        let g = gain_for(Tap::Processed);
        assert!((g - 10f32.powf(PROCESSED_GAIN_DB / 20.0)).abs() < 1.0e-5);
        assert!(
            (g - 10f32.powf(5.0 / 20.0)).abs() > 0.5,
            "processed tap must not still be +5 dB"
        );
        assert!((gain_for(Tap::Raw) - g).abs() < 1.0e-6);
        assert_eq!(gain_for(Tap::Eq), 1.0);
        assert!((KNEE_LINEAR - 10f32.powf(-1.0 / 20.0)).abs() < 1.0e-6);
        // Loudest 200 ms on the Pulse default: -23.3 dBFS RMS, peak -11.2.
        // -1 dB moves that window to -24.3 and -12.2. +5 dB was -18.3 and -6.2.
        let rms = -23.3 + PROCESSED_GAIN_DB;
        let peak = -11.2 + PROCESSED_GAIN_DB;
        assert!((rms - (-24.3)).abs() < 0.05, "{rms}");
        assert!((peak - (-12.2)).abs() < 0.05, "{peak}");
        // Same multiply for a quiet sample and a loud one.
        assert!((0.5 * g) / 0.5 - (0.05 * g) / 0.05 < 1.0e-5);
    }

    #[test]
    fn full_scale_input_is_not_full_scale_after_the_trim_and_knee() {
        let mut chain = Chain::bypass();
        let mut pcm = tone(1_000.0, 1.0, 960);
        chain.apply(&mut pcm, gain_for(Tap::Processed));
        let peak = max_abs(&pcm);
        assert!(peak < 32_767, "trim plus knee left full scale {peak}");
        assert!(peak > 25_000, "trim should stay near -1 dBFS, got {peak}");

        // Extra gain stands in for an EQ peak that still clears about -1 dBFS.
        // A hard clamp would write the i16 rail.
        let mut hot = Chain::bypass();
        let mut over = tone(1_000.0, 1.0, 960);
        hot.apply(&mut over, 4.0);
        let bent = max_abs(&over);
        assert!(bent < 32_767, "knee left a rail sample {bent}");
        assert!(bent > 20_000, "knee should bend, not mute, got {bent}");

        let under = soft_knee(0.2);
        assert!((under - 0.2).abs() < 1.0e-6, "{under}");
        let over_one = soft_knee(1.0);
        assert!(over_one < 1.0 && over_one > KNEE_LINEAR, "{over_one}");
    }

    #[test]
    fn apply_scales_a_settled_tone_by_the_fixed_gain() {
        let mut quiet = Chain::bypass();
        let mut loud = Chain::bypass();
        let mut q = tone(1_000.0, 0.05, 4_800);
        let mut l = tone(1_000.0, 0.25, 4_800);
        quiet.apply(&mut q, gain_for(Tap::Processed));
        loud.apply(&mut l, gain_for(Tap::Processed));
        let rq = rms(&q[2_400..]);
        let rl = rms(&l[2_400..]);
        // 0.25 / 0.05 = 5. A follower would have pulled the loud tone down.
        assert!((rl / rq - 5.0).abs() < 0.05, "{}", rl / rq);
    }

    fn tone(freq: f32, amp: f32, n: usize) -> Vec<u8> {
        let mut pcm = vec![0u8; n * 2];
        for i in 0..n {
            let s = (amp * (2.0 * std::f32::consts::PI * freq * i as f32 / RATE).sin() * 32767.0) as i16;
            pcm[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
        pcm
    }

    fn max_abs(pcm: &[u8]) -> u16 {
        pcm.chunks_exact(2)
            .map(|frame| i16::from_le_bytes([frame[0], frame[1]]).unsigned_abs())
            .max()
            .unwrap_or(0)
    }

    fn rms(pcm: &[u8]) -> f32 {
        let mut acc = 0.0f32;
        let mut n = 0.0f32;
        for frame in pcm.chunks_exact(2) {
            let s = i16::from_le_bytes([frame[0], frame[1]]) as f32 / 32768.0;
            acc += s * s;
            n += 1.0;
        }
        (acc / n).sqrt()
    }
}
