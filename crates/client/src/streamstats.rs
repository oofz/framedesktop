//! Headset stream strip, from the `cmd=stats` reply the host already sends.
//!
//! The desktop connection panel reads the same once-per-second counters.
//! Sent fps and Mbit/s are the change between two replies, which is how
//! that panel turns the cumulative counters into a rate. Cap and
//! capture-to-send are on the reply when the host has them; an older
//! reply simply leaves those two blank.

const NA: &str = "n/a";
/// Same gap the desktop uses before an unchanged summary counts as a quiet second.
const IDLE_MS: u64 = 1_500;

/// Numbers the strip draws. Strings stay short on purpose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip {
    pub shown: bool,
    pub sent_fps: String,
    pub decoded_fps: String,
    pub bitrate: String,
    pub cap: String,
    pub capture_ms: String,
    pub decode_ms: String,
    pub loss: String,
    pub codec: String,
}

impl Default for Strip {
    fn default() -> Self {
        Self {
            shown: false,
            sent_fps: NA.into(),
            decoded_fps: NA.into(),
            bitrate: NA.into(),
            cap: NA.into(),
            capture_ms: NA.into(),
            decode_ms: NA.into(),
            loss: "nack n/a".into(),
            codec: NA.into(),
        }
    }
}

impl Strip {
    pub fn line_one(&self) -> String {
        format!("sent {} fps  dec {} fps  {} Mbit/s  cap {}", self.sent_fps, self.decoded_fps, self.bitrate, self.cap)
    }

    pub fn line_two(&self) -> String {
        format!("send {} ms  dec {} ms  {}  {}", self.capture_ms, self.decode_ms, self.loss, self.codec)
    }

    pub fn text(&self) -> String {
        format!("{}\n{}", self.line_one(), self.line_two())
    }
}

/// Headset readings that do not travel inside the stats reply.
#[derive(Clone, Copy, Debug)]
pub struct Local {
    pub codec: u8,
    pub decoded_fps: u32,
    /// Latest decode time, milliseconds. `0` means it has not been measured.
    pub decode_ms: f32,
    /// Cap the headset already asked for, Mbit/s, used when the reply has no `cap`.
    pub cap_mbps: Option<u32>,
}

/// The strip is drawn only while the saved switch is on.
pub fn revealed(show_stats: bool) -> bool {
    show_stats
}

/// Ask the host for a stats reply when the strip is on. Game look already
/// asks while it is following the host, and that request is the same one.
pub fn want_poll(show_stats: bool, game_auto: bool) -> bool {
    show_stats || game_auto
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    frames_sent: u64,
    bytes: u64,
    nacks: Option<u64>,
    client_lost: Option<u64>,
    client_decoded: Option<u64>,
    cap_bps: Option<u64>,
    capture_us: Option<u64>,
    decode_ms: Option<f32>,
    at_ms: u64,
}

/// Remembers the previous reply so the next one becomes a per-second rate.
#[derive(Default)]
pub struct Track {
    prev: Option<Sample>,
    last_text: String,
    view: Strip,
}

impl Track {
    pub fn observe(&mut self, show: bool, text: &str, now_ms: u64, local: Local) -> Strip {
        self.view.shown = show;
        self.view.codec = framedesktop_protocol::codec_name(local.codec).to_string();
        if text == self.last_text {
            if let Some(prev) = self.prev {
                if now_ms.saturating_sub(prev.at_ms) >= IDLE_MS {
                    self.view.sent_fps = "0".into();
                    self.view.bitrate = "0.0".into();
                    self.view.decoded_fps = local.decoded_fps.to_string();
                    self.view.loss = loss_text(Some(0), Some(0));
                }
            }
            if self.view.decoded_fps == NA && local.decoded_fps > 0 {
                self.view.decoded_fps = local.decoded_fps.to_string();
            }
            if self.view.decode_ms == NA && local.decode_ms > 0.0 {
                self.view.decode_ms = format!("{:.1}", local.decode_ms);
            }
            return self.view.clone();
        }
        let Some(mut sample) = parse(text) else {
            return self.view.clone();
        };
        sample.at_ms = now_ms;
        if let Some(prev) = self.prev {
            let dt = now_ms.saturating_sub(prev.at_ms);
            if dt > 0 {
                self.view.sent_fps = per_sec(step(prev.frames_sent, sample.frames_sent), dt).to_string();
                self.view.bitrate = format!("{:.1}", mbps(step(prev.bytes, sample.bytes), dt));
                self.view.decoded_fps = match (prev.client_decoded, sample.client_decoded) {
                    (Some(was), Some(now)) => per_sec(step(was, now), dt).to_string(),
                    _ if local.decoded_fps > 0 => local.decoded_fps.to_string(),
                    _ => NA.into(),
                };
                let nack = prev.nacks.zip(sample.nacks).map(|(was, now)| per_sec(step(was, now), dt));
                let lost = prev.client_lost.zip(sample.client_lost).map(|(was, now)| per_sec(step(was, now), dt));
                self.view.loss = loss_text(nack, lost);
            }
        } else if local.decoded_fps > 0 {
            self.view.decoded_fps = local.decoded_fps.to_string();
        }
        self.view.cap = cap_text(sample.cap_bps, local.cap_mbps);
        self.view.capture_ms = sample.capture_us.map(|us| format!("{:.1}", us as f32 / 1000.0)).unwrap_or_else(|| NA.into());
        self.view.decode_ms = sample
            .decode_ms
            .map(|ms| format!("{:.1}", ms))
            .or_else(|| (local.decode_ms > 0.0).then(|| format!("{:.1}", local.decode_ms)))
            .unwrap_or_else(|| NA.into());
        self.prev = Some(sample);
        self.last_text = text.to_string();
        self.view.clone()
    }
}

fn loss_text(nack: Option<u32>, lost: Option<u32>) -> String {
    match (nack, lost) {
        (Some(n), Some(l)) if l > 0 && n == 0 => format!("lost {l}"),
        (Some(n), _) => format!("nack {n}"),
        (None, Some(l)) => format!("lost {l}"),
        (None, None) => "nack n/a".into(),
    }
}

fn cap_text(cap_bps: Option<u64>, fallback_mbps: Option<u32>) -> String {
    if let Some(bps) = cap_bps {
        return (bps / 1_000_000).to_string();
    }
    fallback_mbps.map(|mbps| mbps.to_string()).unwrap_or_else(|| NA.into())
}

fn step(prev: u64, now: u64) -> u64 {
    if now >= prev { now - prev } else { now }
}

fn per_sec(delta: u64, dt_ms: u64) -> u32 {
    (delta.saturating_mul(1000) / dt_ms.max(1)).min(u64::from(u32::MAX)) as u32
}

fn mbps(delta_bytes: u64, dt_ms: u64) -> f32 {
    delta_bytes as f32 * 8.0 * 1000.0 / dt_ms.max(1) as f32 / 1_000_000.0
}

fn parse(text: &str) -> Option<Sample> {
    let mut frames_sent = None;
    let mut bytes = 0u64;
    let mut nacks = None;
    let mut client_lost = None;
    let mut client_decoded = None;
    let mut cap_bps = None;
    let mut capture_us = None;
    let mut decode_ms = None;
    for part in text.split(|c: char| c == ';' || c.is_whitespace()) {
        let Some((key, value)) = part.split_once('=') else { continue };
        match key {
            "frames_sent" => frames_sent = value.parse().ok(),
            "bytes" => bytes = value.parse().unwrap_or(0),
            "nacks" => nacks = value.parse().ok(),
            "client_lost" => client_lost = value.parse().ok(),
            "client_decoded" => client_decoded = value.parse().ok(),
            "cap" => cap_bps = value.parse().ok(),
            "capture_us" => capture_us = value.parse().ok(),
            "decode_ms_max" => decode_ms = value.parse().ok(),
            _ => {}
        }
    }
    frames_sent.map(|frames_sent| Sample {
        frames_sent,
        bytes,
        nacks,
        client_lost,
        client_decoded,
        cap_bps,
        capture_us,
        decode_ms,
        at_ms: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ClientSettings;
    use crate::ui::{MenuItem, SettingsRow, UiAction, UiModel};
    use framedesktop_protocol::CODEC_HEVC;

    fn local() -> Local {
        Local { codec: CODEC_HEVC, decoded_fps: 70, decode_ms: 3.0, cap_mbps: Some(60) }
    }

    #[test]
    fn headset_stats_defaults_off_and_a_frame_updates_the_strip() {
        let settings = ClientSettings::default();
        assert!(!settings.show_stats);
        assert!(!revealed(settings.show_stats));
        assert!(!want_poll(settings.show_stats, false));
        assert!(!ClientSettings::from_text(&settings.to_text()).show_stats);

        let mut bar = UiModel::new();
        bar.show_menu();
        bar.hover(MenuItem::Stats.index());
        assert_eq!(bar.activate(), UiAction::ToggleStats);
        let mut sheet = UiModel::new();
        sheet.open_settings();
        sheet.hover(SettingsRow::StreamStats.sheet_index().unwrap());
        assert_eq!(sheet.activate(), UiAction::ToggleStats, "the sheet switch is the same action");

        let mut settings = settings;
        settings.show_stats = true;
        assert!(revealed(settings.show_stats));
        assert!(want_poll(settings.show_stats, false), "turning it on asks for the stats reply");
        assert!(ClientSettings::from_text(&settings.to_text()).show_stats);

        let mut track = Track::default();
        let first = "cmd=stats;game=0;frames_sent=100 bytes=1000000 errors=0 retransmits=0 fec_repaired=0 bitrate=80000000 backlog=0 would_block=0 client_decoded=70 client_lost=1 key_requests=0 decode_ms_max=2.5 decoder_queue_max=1 shards_sent=800 nacks=4 cap=90000000 capture_us=8100";
        let waiting = track.observe(true, first, 0, local());
        assert_eq!(waiting.sent_fps, NA, "one reply has no rate yet");
        assert_eq!(waiting.cap, "90");
        assert_eq!(waiting.capture_ms, "8.1");
        assert_eq!(waiting.decode_ms, "2.5");
        assert_eq!(waiting.codec, "HEVC");
        assert!(waiting.shown);

        let second = first
            .replace("frames_sent=100", "frames_sent=172")
            .replace("bytes=1000000", "bytes=7000000")
            .replace("client_decoded=70", "client_decoded=140")
            .replace("nacks=4", "nacks=7")
            .replace("decode_ms_max=2.5", "decode_ms_max=4.2")
            .replace("capture_us=8100", "capture_us=6400");
        let live = track.observe(true, &second, 1_000, local());
        assert_eq!(live.sent_fps, "72");
        assert_eq!(live.decoded_fps, "70");
        assert_eq!(live.bitrate, "48.0");
        assert_eq!(live.cap, "90");
        assert_eq!(live.capture_ms, "6.4");
        assert_eq!(live.decode_ms, "4.2");
        assert_eq!(live.loss, "nack 3");
        assert_eq!(live.codec, "HEVC");
        assert!(live.text().contains("72"));
        assert!(live.text().contains("48.0"));

        let mut older = Track::default();
        let old = "cmd=stats;game=1;frames_sent=10 bytes=1000 errors=0 retransmits=0 fec_repaired=0 bitrate=40000000 backlog=0 would_block=0 client_decoded=9 client_lost=0 key_requests=0 decode_ms_max=1.5 decoder_queue_max=0 shards_sent=80 nacks=1";
        older.observe(true, old, 0, local());
        let next = old
            .replace("frames_sent=10", "frames_sent=40")
            .replace("bytes=1000", "bytes=1001000")
            .replace("client_decoded=9", "client_decoded=30")
            .replace("client_lost=0", "client_lost=2");
        let filled = older.observe(true, &next, 1_000, local());
        assert_eq!(filled.sent_fps, "30");
        assert_eq!(filled.decoded_fps, "21");
        assert_eq!(filled.bitrate, "8.0");
        assert_eq!(filled.cap, "60", "an older host has no cap field; the headset's own cap shows");
        assert_eq!(filled.capture_ms, NA);
        assert_eq!(filled.loss, "lost 2");
        assert_eq!(filled.decode_ms, "1.5");
    }
}
