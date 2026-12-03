//! Rejoin the last trusted PC at launch as soon as its beacon is seen, and
//! fall back to the PC list when it does not appear.

use std::time::{Duration, Instant};

/// How long launch waits for the trusted PC's beacon before showing the list.
/// Beacons go out every second.
pub const WAIT: Duration = Duration::from_secs(5);
/// How long "Connecting to" stays up after joining if the PC has not answered yet.
pub const HOLD: Duration = Duration::from_secs(3);

/// The stored secret belongs to this beacon: the same host id, or the same
/// address. A file written before ids were stored matches the same IP.
pub fn same_host(stored_id: &str, stored_addr: &str, id: &str, addr: &str) -> bool {
    if !stored_id.is_empty() && stored_id == id {
        return true;
    }
    if stored_addr == addr {
        return true;
    }
    stored_id.is_empty() && stored_addr.split(':').next() == addr.split(':').next()
}

/// Index of the beacon that is the stored PC, given (id, addr) pairs.
pub fn target<'a>(stored_id: &str, stored_addr: &str, sights: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<usize> {
    sights.into_iter().position(|(id, addr)| same_host(stored_id, stored_addr, id, addr))
}

pub fn status(name: &str) -> String {
    format!("Connecting to {name}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Not auto-joining.
    Idle,
    /// Still waiting for the trusted PC's beacon.
    Waiting,
    /// Seen at this index: start the stream now.
    Join(usize),
    /// Joined, waiting for the PC to answer.
    Connecting,
    /// The PC answered (or the hold ran out): hide the picker.
    Done,
    /// Not seen in time: show the list.
    GiveUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Off,
    Waiting(Instant),
    Connecting(Instant),
}

pub struct AutoJoin {
    phase: Phase,
}

impl AutoJoin {
    pub fn start(now: Instant) -> Self {
        Self { phase: Phase::Waiting(now) }
    }

    pub fn off() -> Self {
        Self { phase: Phase::Off }
    }

    pub fn active(&self) -> bool {
        self.phase != Phase::Off
    }

    /// B or Menu while waiting for the beacon. True when that stopped the wait.
    pub fn cancel(&mut self) -> bool {
        let waiting = matches!(self.phase, Phase::Waiting(_));
        if waiting {
            self.phase = Phase::Off;
        }
        waiting
    }

    pub fn poll(&mut self, now: Instant, found: Option<usize>, answered: bool) -> Step {
        match self.phase {
            Phase::Off => Step::Idle,
            Phase::Waiting(since) => {
                if let Some(index) = found {
                    self.phase = Phase::Connecting(now);
                    Step::Join(index)
                } else if now.duration_since(since) >= WAIT {
                    self.phase = Phase::Off;
                    Step::GiveUp
                } else {
                    Step::Waiting
                }
            }
            Phase::Connecting(since) => {
                if answered || now.duration_since(since) >= HOLD {
                    self.phase = Phase::Off;
                    Step::Done
                } else {
                    Step::Connecting
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_target_is_the_stored_pc_by_id_then_address() {
        let sights = [("aaaa", "192.0.2.30:27500"), ("0123456789abcdef", "192.0.2.10:27501")];
        assert_eq!(target("0123456789abcdef", "192.0.2.10:27500", sights), Some(1));
        assert_eq!(target("", "192.0.2.10:27500", sights), Some(1), "a file with no id matches the IP");
        assert_eq!(target("ffff", "192.0.2.10:27500", sights), None, "a different id on the same IP is another PC");
        assert_eq!(target("ffff", "192.0.2.30:27500", sights), Some(0), "an exact address still matches");
        assert_eq!(target("0123456789abcdef", "192.0.2.10:27500", []), None);
        assert_eq!(status("ROOT"), "Connecting to ROOT");
        assert!(!status("ROOT").contains('\u{2014}'));
    }

    #[test]
    fn joins_on_the_beacon_and_hides_once_the_pc_answers() {
        let t0 = Instant::now();
        let mut join = AutoJoin::start(t0);
        assert_eq!(join.poll(t0 + Duration::from_millis(900), None, false), Step::Waiting);
        assert_eq!(join.poll(t0 + Duration::from_millis(1100), Some(2), false), Step::Join(2));
        assert_eq!(join.poll(t0 + Duration::from_millis(1200), Some(2), false), Step::Connecting);
        assert!(!join.cancel(), "cancel only stops the wait for the beacon");
        assert_eq!(join.poll(t0 + Duration::from_millis(1300), Some(2), true), Step::Done);
        assert!(!join.active());
        assert_eq!(join.poll(t0 + Duration::from_secs(9), Some(2), true), Step::Idle);

        let mut silent = AutoJoin::start(t0);
        assert_eq!(silent.poll(t0 + Duration::from_millis(1100), Some(0), false), Step::Join(0));
        assert_eq!(silent.poll(t0 + Duration::from_millis(1100) + HOLD, None, false), Step::Done);
    }

    #[test]
    fn falls_back_to_the_list_after_the_wait_or_on_cancel() {
        let t0 = Instant::now();
        let mut join = AutoJoin::start(t0);
        assert_eq!(join.poll(t0 + WAIT - Duration::from_millis(1), None, false), Step::Waiting);
        assert_eq!(join.poll(t0 + WAIT, None, false), Step::GiveUp);
        assert_eq!(join.poll(t0 + WAIT + Duration::from_secs(1), Some(0), false), Step::Idle, "no late join after the list is up");

        let mut cancelled = AutoJoin::start(t0);
        assert!(cancelled.cancel());
        assert_eq!(cancelled.poll(t0 + Duration::from_secs(1), Some(0), false), Step::Idle);
        assert!(!AutoJoin::off().active());
    }
}
