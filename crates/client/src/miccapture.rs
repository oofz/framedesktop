//! Headset microphone capture sizes, and which node to open.
//!
//! 48 kHz mono s16, one 10 ms packet on the wire. `fragsize` is that
//! packet. PipeWire uses it as the capture node latency. `pa_simple`
//! cannot set `PA_STREAM_ADJUST_LATENCY`. `maxlength` left at the server
//! default holds seconds of audio when the reader stalls, which is the
//! talk button waiting. Four packets (40 ms) is the cap.
//!
//! Codec is PCM. Nothing here resamples or gates.
//!
//! On this headset the mic graph is: raw ALSA node, Valve EQ (`eq_source`),
//! WebRTC canceller with its gain control on, noise suppressor, then the
//! loopback that Pulse calls the default source. `eq_source` is the node
//! after the EQ and before the gain control. WirePlumber does not offer
//! that node, or the raw node, as a link target (`defined target not found`).
//! Auto still tries them, then the Pulse default. `mic_source` overrides
//! the list. `default` keeps the Pulse default.

/// Server queue, in packets. 4 * 10 ms = 40 ms.
pub const QUEUE_PACKETS: u32 = 4;

/// Playback side of Valve's mic EQ. Mono, after the plugin, before the canceller.
pub const EQ_NODE: &str = "eq_source";

/// Hardware mic. Stereo s16. Not the loopback Pulse exposes.
pub const RAW_NODE: &str = "alsa_input.platform-sound.HiFi__Mic__source";

/// Which processing the opened node still needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    /// Valve EQ, no gain control, no suppressor.
    Eq,
    /// Untreated hardware mic.
    Raw,
    /// Pulse default. EQ, then the canceller and the suppressor.
    Processed,
}

pub struct Attempt {
    /// `None` is the Pulse default. A name is a PipeWire node.
    pub node: Option<String>,
    pub tap: Tap,
}

pub fn attempts() -> Vec<Attempt> {
    match configured_source() {
        SourceChoice::Auto => attempts_for("auto"),
        SourceChoice::Default => attempts_for("default"),
        SourceChoice::Named(name) => attempts_for(&name),
    }
}

/// `auto`, `default`, or a node name. A named node that will not open is
/// followed by the Pulse default so the mic still comes up.
pub fn attempts_for(choice: &str) -> Vec<Attempt> {
    let choice = choice.trim();
    if choice.is_empty() || choice.eq_ignore_ascii_case("auto") {
        return vec![
            Attempt { node: Some(EQ_NODE.to_string()), tap: Tap::Eq },
            Attempt { node: Some(RAW_NODE.to_string()), tap: Tap::Raw },
            Attempt { node: None, tap: Tap::Processed },
        ];
    }
    if choice.eq_ignore_ascii_case("default") {
        return vec![Attempt { node: None, tap: Tap::Processed }];
    }
    vec![
        Attempt { node: Some(choice.to_string()), tap: tap_for_name(choice) },
        Attempt { node: None, tap: Tap::Processed },
    ]
}

pub fn tap_for_name(name: &str) -> Tap {
    if name == EQ_NODE {
        Tap::Eq
    } else if is_raw_mic(name) {
        Tap::Raw
    } else {
        Tap::Processed
    }
}

enum SourceChoice {
    Auto,
    Default,
    Named(String),
}

fn configured_source() -> SourceChoice {
    let Some(path) = crate::settings::default_settings_path() else {
        return SourceChoice::Auto;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return SourceChoice::Auto;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "mic_source" {
            continue;
        }
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("auto") {
            return SourceChoice::Auto;
        }
        if value.eq_ignore_ascii_case("default") {
            return SourceChoice::Default;
        }
        return SourceChoice::Named(value.to_string());
    }
    SourceChoice::Auto
}

fn is_raw_mic(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("alsa_input")
        && lower.contains("mic")
        && !lower.contains("loopback")
        && !lower.contains("monitor")
        && !lower.contains("echo")
        && !lower.contains("filter")
}

pub fn fragment_bytes(packet_bytes: u32) -> u32 {
    packet_bytes
}

pub fn queue_bytes(packet_bytes: u32) -> u32 {
    packet_bytes.saturating_mul(QUEUE_PACKETS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_capture_is_10ms_fragment_and_40ms_cap() {
        let packet = 960u32;
        assert_eq!(fragment_bytes(packet), 960);
        assert_eq!(queue_bytes(packet), 3_840);
        assert_ne!(queue_bytes(packet), u32::MAX);
        // 3840 bytes / 2 bytes per sample / 48000 = 40 ms.
        assert_eq!(queue_bytes(packet) / 2 / 48, 40);
    }

    #[test]
    fn auto_tries_eq_then_raw_then_the_pulse_default() {
        let auto = attempts_for("auto");
        assert_eq!(auto[0].node.as_deref(), Some(EQ_NODE));
        assert_eq!(auto[0].tap, Tap::Eq);
        assert_eq!(auto[1].node.as_deref(), Some(RAW_NODE));
        assert_eq!(auto[1].tap, Tap::Raw);
        assert!(auto[2].node.is_none());
        assert_eq!(auto[2].tap, Tap::Processed);
        assert!(is_raw_mic(RAW_NODE));
        assert!(!is_raw_mic("alsa_loopback_device.alsa_input.platform-sound.HiFi__Mic__source"));
        assert!(!is_raw_mic(EQ_NODE));
    }

    #[test]
    fn default_stays_the_pulse_source_and_a_name_is_kept() {
        let def = attempts_for("default");
        assert_eq!(def.len(), 1);
        assert!(def[0].node.is_none());
        assert_eq!(def[0].tap, Tap::Processed);
        let named = attempts_for(EQ_NODE);
        assert_eq!(named[0].node.as_deref(), Some(EQ_NODE));
        assert_eq!(named[0].tap, Tap::Eq);
        assert!(named[1].node.is_none());
        let raw = attempts_for(RAW_NODE);
        assert_eq!(raw[0].tap, Tap::Raw);
    }
}
