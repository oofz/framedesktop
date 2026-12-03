//! Fixed microphone gain. Not a follower.
//!
//! Host `settings.ini` key `mic_gain`: linear `0.0` to `1.0`. Missing uses
//! [`DEFAULT_MIC_GAIN`] (0.16). The render thread rereads the file, so a
//! menu row can `Settings::set` and be heard without reopening the device.
//!
//! Menu command, same spelling the client should accept. A missing field
//! leaves that key unchanged. `gain` is linear. `noise` and `echo` are
//! `0` or `1`.
//! `cmd=mic_config;gain=0.16;noise=0;echo=0`
//!
//! `mic_noise` is applied by `micnoise`. `mic_echo` is applied on the
//! headset (`clientaudio::set_mic_echo`). `mic_endpoint` still selects
//! the render device.

/// Linear gain when `mic_gain` is missing.
///
/// A worn session logged "microphone level trimmed to 0.40". The old
/// follower was holding a 0.30 peak at a 0.12 ceiling (0.12 / 0.30 = 0.40).
/// That ceiling was still too loud, and every quieter 10 ms packet added
/// 0.015 of gain, which lifted the noise floor and flattened the voice.
/// 0.16 times the same 0.30 peak is 0.048, about 8 dB under 0.12, and it
/// does not move between packets.
pub const DEFAULT_MIC_GAIN: f32 = 0.16;

/// The soft knee approaches this and does not flat-top a sample.
pub const SOFT_CEILING: f32 = 0.25;

pub fn parse_gain(text: Option<&str>) -> f32 {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return DEFAULT_MIC_GAIN;
    };
    match text.parse::<f32>() {
        Ok(value) if value.is_finite() => value.clamp(0.0, 1.0),
        _ => DEFAULT_MIC_GAIN,
    }
}

/// Fixed output multiplier.
///
/// `peak` stays in the signature so a caller can pass the packet peak.
/// It does not change the gain. The previous version slammed on a hot
/// peak and then eased upward.
pub fn voice_gain(configured: f32, _peak: f32) -> f32 {
    if configured.is_finite() {
        configured.clamp(0.0, 1.0)
    } else {
        DEFAULT_MIC_GAIN
    }
}

/// Fixed gain, then a soft knee. A normal packet stays linear.
pub fn shape_sample(unit: f32, gain: f32) -> f32 {
    let x = if unit.is_finite() { unit * voice_gain(gain, 0.0) } else { 0.0 };
    soft_limit(x, SOFT_CEILING)
}

pub fn soft_limit(x: f32, ceiling: f32) -> f32 {
    let ceiling = if ceiling.is_finite() && ceiling > 0.0 {
        ceiling
    } else {
        SOFT_CEILING
    };
    let ax = x.abs();
    let knee = ceiling * 0.5;
    if ax <= knee {
        return x;
    }
    let excess = (ax - knee) / knee;
    let shaped = knee + knee * (excess / (1.0 + excess));
    shaped.copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_gain_stays_fixed_and_does_not_pump() {
        assert!((voice_gain(DEFAULT_MIC_GAIN, 0.05) - DEFAULT_MIC_GAIN).abs() < 1e-6);
        assert!((voice_gain(DEFAULT_MIC_GAIN, 1.0) - DEFAULT_MIC_GAIN).abs() < 1e-6);
        assert!((voice_gain(DEFAULT_MIC_GAIN, 0.30) - DEFAULT_MIC_GAIN).abs() < 1e-6);
        let after_loud = voice_gain(DEFAULT_MIC_GAIN, 1.0);
        let after_quiet = voice_gain(after_loud, 0.05);
        assert!(
            (after_quiet - DEFAULT_MIC_GAIN).abs() < 1e-6,
            "quiet packet must not release the gain, got {after_quiet}"
        );

        let shaped = shape_sample(0.30, DEFAULT_MIC_GAIN);
        assert!(
            (shaped - 0.048).abs() < 1e-4,
            "measured 0.30 peak stays linear, got {shaped}"
        );
        let quieter_db = 20.0 * (shaped / 0.12).log10();
        assert!(
            quieter_db < -6.0,
            "should sit more than 6 dB under the old 0.12 ceiling, got {quieter_db}"
        );

        let normal = shape_sample(0.05, DEFAULT_MIC_GAIN);
        assert!((normal - 0.008).abs() < 1e-5);

        let slammed = shape_sample(1.0, 1.0);
        assert!(slammed < SOFT_CEILING, "soft knee stays under the ceiling, got {slammed}");
        assert!(slammed > 0.20, "full scale is turned down, not deleted, got {slammed}");
    }

    #[test]
    fn mic_gain_parses_and_defaults() {
        assert!((parse_gain(None) - DEFAULT_MIC_GAIN).abs() < 1e-6);
        assert!((parse_gain(Some("")) - DEFAULT_MIC_GAIN).abs() < 1e-6);
        assert!((parse_gain(Some("nope")) - DEFAULT_MIC_GAIN).abs() < 1e-6);
        assert!((parse_gain(Some("0.5")) - 0.5).abs() < 1e-6);
        assert!((parse_gain(Some("2")) - 1.0).abs() < 1e-6);
        assert!((parse_gain(Some("-1")) - 0.0).abs() < 1e-6);
    }
}
