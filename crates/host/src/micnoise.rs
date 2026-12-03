//! Optional rumble cut. Not a noise gate.
//!
//! Host `settings.ini` key `mic_noise`: `1`, `true`, `on`, or `yes`.
//! Anything else, including a missing key, leaves the samples alone.
//! The filter stays open through silence, so a push-to-talk phrase is
//! not eaten at the start. It is off unless the menu asks, because the
//! capture path has no measured rumble and a suppressor would muffle.

pub fn enabled(text: Option<&str>) -> bool {
    matches!(
        text.map(str::trim).map(|text| text.to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("on") | Some("yes")
    )
}

pub struct HighPass {
    a: f32,
    x1: f32,
    y1: f32,
    primed: bool,
}

impl HighPass {
    pub fn at_80_hz(rate: f32) -> Self {
        let rate = if rate.is_finite() && rate > 1.0 {
            rate
        } else {
            48_000.0
        };
        let a = (-2.0 * std::f64::consts::PI * 80.0 / f64::from(rate)).exp() as f32;
        Self { a, x1: 0.0, y1: 0.0, primed: false }
    }

    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
        self.primed = false;
    }

    pub fn apply(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        if !self.primed {
            self.x1 = x;
            self.y1 = 0.0;
            self.primed = true;
            return 0.0;
        }
        let y = self.a * (self.y1 + x - self.x1);
        self.x1 = x;
        self.y1 = y;
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_noise_defaults_off() {
        assert!(!enabled(None));
        assert!(!enabled(Some("0")));
        assert!(!enabled(Some("false")));
        assert!(enabled(Some("1")));
        assert!(enabled(Some("on")));
    }

    #[test]
    fn highpass_removes_dc_and_passes_a_voice_tone() {
        let mut dc = HighPass::at_80_hz(48_000.0);
        let mut last = 1.0;
        for _ in 0..4_800 {
            last = dc.apply(0.5);
        }
        assert!(last.abs() < 0.02, "dc still present: {last}");

        let mut tone = HighPass::at_80_hz(48_000.0);
        let mut peak = 0.0f32;
        for n in 0..4_800 {
            let x = (2.0 * std::f32::consts::PI * 1_000.0 * n as f32 / 48_000.0).sin();
            peak = peak.max(tone.apply(x).abs());
        }
        assert!(peak > 0.9, "1 kHz was attenuated to {peak}");
    }
}
