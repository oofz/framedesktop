//! Reads the network loop's once-per-second summary line, the
//! `key=value` text in `state::stats()`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::Totals;

/// An idle link repeats the same summary text. After this long without a
/// change, the unchanged totals are recorded again as a zero second.
const IDLE_REPEAT: Duration = Duration::from_millis(1_500);

pub fn parse(text: &str) -> Option<Totals> {
    let mut totals = Totals::default();
    let mut frames = false;
    for pair in text.split_whitespace() {
        let Some((key, value)) = pair.split_once('=') else { continue };
        let Ok(value) = value.parse::<u64>() else { continue };
        match key {
            "frames_sent" => {
                totals.frames_sent = value;
                frames = true;
            }
            "bytes" => totals.bytes = value,
            "errors" => totals.errors = value,
            "retransmits" => totals.resent = value,
            "fec_repaired" => totals.fec_repairs = value,
            "backlog" => totals.backlog_bytes = value,
            "would_block" => totals.would_block = value,
            "shards_sent" => totals.shards_sent = Some(value),
            "nacks" => totals.nacks = Some(value),
            _ => {}
        }
    }
    frames.then_some(totals)
}

struct Seen {
    text: String,
    at: Option<Instant>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen { text: String::new(), at: None });

/// Totals to record now, or `None` when this text was already recorded.
pub fn poll(text: &str, now: Instant) -> Option<Totals> {
    let mut seen = SEEN.lock().unwrap_or_else(|poison| poison.into_inner());
    fresh(&mut seen, text, now)
}

fn fresh(seen: &mut Seen, text: &str, now: Instant) -> Option<Totals> {
    let totals = parse(text)?;
    let changed = seen.text != text;
    let idle = seen.at.is_some_and(|at| now.duration_since(at) >= IDLE_REPEAT);
    if !changed && !idle {
        return None;
    }
    seen.text.clear();
    seen.text.push_str(text);
    seen.at = Some(now);
    Some(totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str =
        "frames_sent=720 bytes=9000000 errors=1 retransmits=42 fec_repaired=3 bitrate=80000000 backlog=4096 would_block=7";

    #[test]
    fn the_summary_line_parses_into_totals() {
        let totals = parse(LINE).unwrap();
        assert_eq!(totals.frames_sent, 720);
        assert_eq!(totals.bytes, 9_000_000);
        assert_eq!(totals.errors, 1);
        assert_eq!(totals.resent, 42);
        assert_eq!(totals.fec_repairs, 3);
        assert_eq!(totals.backlog_bytes, 4_096);
        assert_eq!(totals.would_block, 7);
        assert_eq!(totals.shards_sent, None);
        assert_eq!(totals.nacks, None);
    }

    #[test]
    fn cap_and_capture_keys_do_not_disturb_the_counters() {
        let line = format!("{LINE} cap=90000000 capture_us=6400");
        let totals = parse(&line).unwrap();
        assert_eq!(totals.frames_sent, 720);
        assert_eq!(totals.bytes, 9_000_000);
        assert_eq!(totals.would_block, 7);
    }

    #[test]
    fn text_without_frame_counts_is_not_a_summary() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("Waiting"), None);
    }

    #[test]
    fn the_same_line_is_recorded_once_until_the_link_goes_idle() {
        let mut seen = Seen { text: String::new(), at: None };
        let start = Instant::now();
        assert!(fresh(&mut seen, LINE, start).is_some());
        assert!(fresh(&mut seen, LINE, start + Duration::from_millis(400)).is_none());
        assert!(fresh(&mut seen, LINE, start + Duration::from_millis(1_600)).is_some());
        let next = LINE.replace("frames_sent=720", "frames_sent=790");
        assert!(fresh(&mut seen, &next, start + Duration::from_millis(1_800)).is_some());
    }
}
