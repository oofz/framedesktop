//! Words and numbers for the Connection details view. Painting and the
//! Copy stats text both read this, so they never disagree.

use std::fmt::Write as _;
use std::time::Duration;

use crate::linkstats::{Second, Snapshot, Timing, Wired};

/// Older than this, the last second no longer describes the link.
const STALE: Duration = Duration::from_secs(3);
/// History rows in the copied text.
const REPORT_SECONDS: usize = 20;
const NA: &str = "n/a";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    SteamVr,
    Waiting,
    Paired,
    Streaming,
    Quiet,
}

impl LinkState {
    pub fn label(self) -> &'static str {
        match self {
            LinkState::SteamVr => "SteamVR mode",
            LinkState::Waiting => "Waiting",
            LinkState::Paired => "Paired",
            LinkState::Streaming => "Streaming",
            LinkState::Quiet => "Quiet",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            LinkState::SteamVr => "SteamVR draws the picture, no stream",
            LinkState::Waiting => "No headset connected",
            LinkState::Paired => "Headset connected, no video yet",
            LinkState::Streaming => "Frames are leaving the PC",
            LinkState::Quiet => "Connected, no frames last second",
        }
    }
}

/// Connection details need a stream to fill. SteamVR scene mode does not
/// run one, so the panel stays off the window instead of showing empty cells.
/// Standalone keeps the panel, including before the first frame.
pub fn show_connection_details(steamvr_mode: bool, has_stream_stats: bool) -> bool {
    !steamvr_mode || has_stream_stats
}

/// A counted frame rate, or nothing. Zero is not a rate. Callers pass frames
/// they submitted or a compositor interval. A preset reference is not an argument.
pub fn fps_label(measured: Option<u32>) -> Option<String> {
    measured.filter(|fps| *fps > 0).map(|fps| format!("{fps} fps"))
}

/// Preset name, plus a counted rate when one was provided. With no count the
/// name stands alone, so Smooth does not pick up its reference of 120.
pub fn quality_caption(name: &str, measured: Option<u32>) -> String {
    match fps_label(measured) {
        Some(rate) => format!("{name}, {rate}"),
        None => name.to_string(),
    }
}

pub fn link_state(streaming_mode: bool, connected: bool, frames_last_second: u64, streamed_before: bool) -> LinkState {
    if !streaming_mode {
        LinkState::SteamVr
    } else if !connected {
        LinkState::Waiting
    } else if frames_last_second > 0 {
        LinkState::Streaming
    } else if streamed_before {
        LinkState::Quiet
    } else {
        LinkState::Paired
    }
}

/// Window-thread readings that sit next to the link snapshot.
pub struct Inputs {
    pub streaming_mode: bool,
    pub connected: bool,
    pub pairing_code: String,
    pub streamed_before: bool,
    pub headset: String,
    pub local: String,
    pub codec: String,
    pub desktop: Option<(u32, u32)>,
    pub target_fps: u32,
    pub headset_hz: u32,
    pub host_loss_permille: u32,
    pub parity: bool,
    pub abr_bps: u32,
    pub cap_bps: u32,
    pub stats: Snapshot,
}

pub struct Tile {
    pub label: &'static str,
    pub value: String,
    pub detail: String,
}

pub struct Row {
    pub label: &'static str,
    pub value: String,
}

pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

pub struct Chart {
    pub label: &'static str,
    pub latest: String,
    pub primary: Vec<f32>,
    /// Drawn muted behind the primary line: the target the primary chases.
    pub reference: Vec<f32>,
}

pub struct View {
    pub state: LinkState,
    pub status: String,
    pub tiles: Vec<Tile>,
    pub charts: Vec<Chart>,
    pub sections: Vec<Section>,
    pub history: Vec<Second>,
    pub age: Option<Duration>,
    pub wired: Wired,
}

/// The last second, unless it is too old to describe the link.
pub fn current(stats: &Snapshot) -> Option<Second> {
    let fresh = stats.age.is_some_and(|age| age <= STALE);
    stats.last.filter(|_| fresh)
}

pub fn build(inputs: Inputs) -> View {
    let last = current(&inputs.stats);
    let frames = last.map(|second| second.frames).unwrap_or(0);
    let state = link_state(inputs.streaming_mode, inputs.connected, frames, inputs.streamed_before);
    let status = if state == LinkState::Waiting && !inputs.pairing_code.is_empty() {
        format!("Pairing code {}", inputs.pairing_code)
    } else {
        state.hint().to_string()
    };
    let headset = last.and_then(|second| second.headset);
    let loss = headset
        .and_then(|report| report.loss_permille())
        .or_else(|| inputs.connected.then_some(inputs.host_loss_permille));

    let tiles = vec![
        Tile {
            label: "Frame rate",
            value: last.map(|second| second.frames.to_string()).unwrap_or_else(|| NA.into()),
            detail: format!("of {} target", inputs.target_fps),
        },
        Tile {
            label: "Sent Mbit/s",
            value: last.map(|second| mbps(second.sent_bps())).unwrap_or_else(|| NA.into()),
            detail: format!("ABR {}/{}", whole_mbps(inputs.abr_bps), whole_mbps(inputs.cap_bps)),
        },
        Tile {
            label: "Resent",
            value: last.map(|second| second.resent.to_string()).unwrap_or_else(|| NA.into()),
            detail: "shards/s".into(),
        },
        Tile {
            label: "Loss",
            value: loss.map(percent).unwrap_or_else(|| NA.into()),
            detail: if headset.is_some() { "from headset".into() } else { "host estimate".into() },
        },
    ];

    let history = inputs.stats.history.clone();
    let charts = vec![
        Chart {
            label: "Frame rate",
            latest: last.map(|second| format!("{} fps", second.frames)).unwrap_or_default(),
            primary: history.iter().map(|second| second.frames as f32).collect(),
            reference: vec![inputs.target_fps as f32; history.len()],
        },
        Chart {
            label: "Bitrate",
            latest: last.map(|second| format!("{} Mbit/s", mbps(second.sent_bps()))).unwrap_or_default(),
            primary: history.iter().map(|second| second.sent_bps() as f32 / 1e6).collect(),
            reference: history.iter().map(|second| second.abr_bps as f32 / 1e6).collect(),
        },
        Chart {
            label: "Resent",
            latest: last.map(|second| format!("{}/s", second.resent)).unwrap_or_default(),
            primary: history.iter().map(|second| second.resent as f32).collect(),
            reference: Vec::new(),
        },
    ];

    let resolution = match (inputs.stats.frame_size, inputs.desktop) {
        (Some((w, h)), _) => format!("{w}x{h} sent"),
        (None, Some((w, h))) => format!("{w}x{h} desktop"),
        _ => NA.into(),
    };
    let subnet = match same_subnet(&inputs.headset, &inputs.local) {
        Some(true) => "Same as headset",
        Some(false) => "Differs from headset",
        None => NA,
    };
    let link = Section {
        title: "Link",
        rows: vec![
            row("Headset", if inputs.headset.is_empty() { "None".into() } else { inputs.headset.clone() }),
            row("Local", inputs.local.clone()),
            row("Subnet", subnet.into()),
            row("Codec", inputs.codec.clone()),
            row("Resolution", resolution),
            row("Parity", if inputs.parity { "On".into() } else { "Off".into() }),
            row("Backlog", last.map(|second| kilobytes(second.backlog_bytes)).unwrap_or_else(|| NA.into())),
            row("Refresh", hertz(inputs.headset_hz)),
        ],
    };
    let per_second = Section {
        title: "Per second",
        rows: vec![
            row("Frames", count(last.map(|second| second.frames))),
            row("Shards sent", count(last.and_then(|second| second.shards))),
            row("NACKs", count(last.and_then(|second| second.nacks))),
            row("Resent", count(last.map(|second| second.resent))),
            row("FEC repairs", count(last.map(|second| second.fec_repairs))),
            row("Would block", count(last.map(|second| second.would_block))),
            row("Send errors", count(last.map(|second| second.errors))),
        ],
    };
    let timing = Section {
        title: "Timing, avg / max",
        rows: vec![
            row("Encode", timing_text(last.and_then(|second| second.encode))),
            row("Capture to send", timing_text(last.and_then(|second| second.capture_to_send))),
        ],
    };
    let headset_rows = match headset {
        Some(report) => vec![
            row("Decoded", format!("{} fps", report.frames_decoded)),
            row("Decode time", format!("{:.1} ms", f32::from(report.decode_ms_x10) / 10.0)),
            row("Frames lost", report.frames_lost.to_string()),
            row("Repaired", report.frames_repaired.to_string()),
            row("Received", format!("{} Mbit/s", mbps(report.bytes_received.saturating_mul(8)))),
            row("Delay trend", format!("{:+.1} ms", report.delay_gradient_us as f32 / 1000.0)),
            row("Decoder queue", report.decoder_queue.to_string()),
            row("Reports", format!("{}/s", report.reports)),
        ],
        None => vec![
            row("Decoded", NA.into()),
            row("Decode time", NA.into()),
            row("Frames lost", NA.into()),
            row("FEC repairs", count(last.map(|second| second.fec_repairs))),
        ],
    };
    let headset_section = Section { title: "Headset reports", rows: headset_rows };

    View {
        state,
        status,
        tiles,
        charts,
        sections: vec![link, per_second, timing, headset_section],
        history,
        age: inputs.stats.age,
        wired: inputs.stats.wired,
    }
}

/// Plain text for a bug report.
pub fn report(view: &View, unix_ms: u128) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Frame Desktop connection stats");
    let _ = writeln!(out, "Taken at unix ms {unix_ms}");
    let _ = writeln!(out, "State: {} ({})", view.state.label(), view.status);
    let age = view.age.map(|age| format!("{:.1} s", age.as_secs_f32())).unwrap_or_else(|| NA.into());
    let _ = writeln!(out, "Last sample age: {age}");
    let _ = writeln!(
        out,
        "Sources: per second {}, headset reports {}, frame timing {}",
        if view.wired.per_second { "link hook" } else { "summary line" },
        if view.wired.feedback { "wired" } else { "not wired" },
        if view.wired.frame_size { "wired" } else { "not wired" },
    );
    for tile in &view.tiles {
        let _ = writeln!(out, "{}: {} ({})", tile.label, tile.value, tile.detail);
    }
    for section in &view.sections {
        let _ = writeln!(out);
        let _ = writeln!(out, "[{}]", section.title);
        for row in &section.rows {
            let _ = writeln!(out, "{}: {}", row.label, row.value);
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "[Last {} seconds, oldest first]", view.history.len().min(REPORT_SECONDS));
    let _ = writeln!(out, "fps  sent_mbps  abr_mbps  resent  nacks  would_block  encode_ms  loss");
    let skip = view.history.len().saturating_sub(REPORT_SECONDS);
    for second in view.history.iter().skip(skip) {
        let _ = writeln!(
            out,
            "{:<4} {:<10} {:<9} {:<7} {:<6} {:<12} {:<10} {}",
            second.frames,
            mbps(second.sent_bps()),
            whole_mbps(second.abr_bps),
            second.resent,
            count(second.nacks),
            second.would_block,
            second.encode.map(|t| ms(t.avg_us)).unwrap_or_else(|| NA.into()),
            second.headset.and_then(|h| h.loss_permille()).map(percent).unwrap_or_else(|| NA.into()),
        );
    }
    out
}

/// Both sides are IPv4 with an optional port. Compares the first three octets.
pub fn same_subnet(headset: &str, local: &str) -> Option<bool> {
    let a = octets(headset)?;
    let b = octets(local)?;
    Some(a[..3] == b[..3])
}

fn octets(addr: &str) -> Option<[u8; 4]> {
    let host = addr.rsplit_once(':').map(|(host, _)| host).unwrap_or(addr);
    host.parse::<std::net::Ipv4Addr>().ok().map(|ip| ip.octets())
}

fn row(label: &'static str, value: String) -> Row {
    Row { label, value }
}

fn count(value: Option<u64>) -> String {
    value.map(|value| value.to_string()).unwrap_or_else(|| NA.into())
}

pub fn mbps(bps: u64) -> String {
    format!("{:.1}", bps as f64 / 1e6)
}

fn whole_mbps(bps: u32) -> String {
    (bps / 1_000_000).to_string()
}

fn percent(permille: u32) -> String {
    format!("{:.1}%", permille as f32 / 10.0)
}

fn ms(us: u32) -> String {
    format!("{:.1}", us as f32 / 1000.0)
}

fn kilobytes(bytes: u64) -> String {
    format!("{} KB", bytes.div_ceil(1024))
}

fn hertz(hz: u32) -> String {
    if hz == 0 {
        NA.into()
    } else {
        format!("{hz} Hz")
    }
}

fn timing_text(timing: Option<Timing>) -> String {
    match timing {
        Some(t) => format!("{} / {} ms", ms(t.avg_us), ms(t.max_us)),
        None => NA.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linkstats::HeadsetSecond;

    fn inputs(last: Option<Second>) -> Inputs {
        Inputs {
            streaming_mode: true,
            connected: true,
            pairing_code: String::new(),
            streamed_before: true,
            headset: "192.0.2.1:50123".into(),
            local: "192.0.2.10:27500".into(),
            codec: "HEVC".into(),
            desktop: Some((3440, 1440)),
            target_fps: 90,
            headset_hz: 90,
            host_loss_permille: 4,
            parity: true,
            abr_bps: 85_000_000,
            cap_bps: 100_000_000,
            stats: Snapshot {
                last,
                age: Some(Duration::from_millis(300)),
                history: last.into_iter().collect(),
                frame_size: None,
                wired: Wired::default(),
            },
        }
    }

    #[test]
    fn steamvr_scene_without_stream_stats_hides_connection_details_and_keeps_measured_fps() {
        assert!(!show_connection_details(true, false), "scene with no stream does not surface connection details");
        assert!(show_connection_details(false, false), "standalone keeps the panel before the first frame");
        assert!(show_connection_details(false, true));
        assert!(show_connection_details(true, true), "a stream that reports still fills the panel");

        assert_eq!(fps_label(None), None, "no count, no fps label");
        assert_eq!(fps_label(Some(0)), None);
        assert_eq!(quality_caption("Smooth", None), "Smooth");
        assert!(!quality_caption("Smooth", None).contains("120"));

        let measured = fps_label(Some(144)).expect("a counted rate is shown");
        assert_eq!(measured, "144 fps");
        assert!(!measured.contains("120"), "a counted 144 is not replaced with the Smooth reference");
        assert_eq!(quality_caption("Smooth", Some(144)), "Smooth, 144 fps");
    }

    #[test]
    fn the_link_state_follows_connection_and_frames() {
        assert_eq!(link_state(false, true, 90, true), LinkState::SteamVr);
        assert_eq!(link_state(true, false, 90, true), LinkState::Waiting);
        assert_eq!(link_state(true, true, 0, false), LinkState::Paired);
        assert_eq!(link_state(true, true, 72, false), LinkState::Streaming);
        assert_eq!(link_state(true, true, 0, true), LinkState::Quiet);
    }

    #[test]
    fn subnets_compare_the_first_three_octets() {
        assert_eq!(same_subnet("192.0.2.1:50123", "192.0.2.10:27500"), Some(true));
        assert_eq!(same_subnet("198.51.100.20:50123", "192.0.2.10:27500"), Some(false));
        assert_eq!(same_subnet("", "192.0.2.10:27500"), None);
    }

    #[test]
    fn a_stale_second_reads_as_no_frames() {
        let second = Second { frames: 72, ..Second::default() };
        let mut stale = inputs(Some(second));
        stale.stats.age = Some(Duration::from_secs(10));
        assert_eq!(build(stale).state, LinkState::Quiet);
        assert_eq!(build(inputs(Some(second))).state, LinkState::Streaming);
    }

    #[test]
    fn unwired_values_read_not_available() {
        let second = Second { frames: 72, bytes: 8_000_000, resent: 12, ..Second::default() };
        let view = build(inputs(Some(second)));
        assert_eq!(view.tiles[0].value, "72");
        assert_eq!(view.tiles[1].value, "64.0");
        assert_eq!(view.tiles[3].value, "0.4%");
        let per_second = &view.sections[1];
        let shards = per_second.rows.iter().find(|row| row.label == "Shards sent").unwrap();
        assert_eq!(shards.value, NA);
    }

    #[test]
    fn the_copied_report_has_every_section_and_the_history() {
        let headset = HeadsetSecond { reports: 20, frames_decoded: 70, shards_received: 990, shards_lost: 10, ..HeadsetSecond::default() };
        let second = Second { frames: 72, bytes: 8_000_000, abr_bps: 85_000_000, headset: Some(headset), ..Second::default() };
        let text = report(&build(inputs(Some(second))), 1);
        for needle in ["State: Streaming", "[Link]", "[Per second]", "[Timing, avg / max]", "[Headset reports]", "Decoded: 70 fps"] {
            assert!(text.contains(needle), "missing {needle} in\n{text}");
        }
        assert!(text.contains("72   64.0       85"), "history row in\n{text}");
        assert!(!text.contains('\u{2014}'));
    }
}
