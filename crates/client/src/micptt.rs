//! Talk-button edge detector kept for tests.
//!
//! The live microphone does not use this. The game's talk button is the
//! hold, and the mic stays open for the whole session. A gate that opens
//! slowly eats the start of each phrase, which is the bug being fixed.
//! The fixed 30 ms preroll lives on the host in `micptt` there.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttAction {
    Idle,
    Started,
    Transmitting,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PttGate {
    transmitting: bool,
}

impl PttGate {
    pub fn new() -> Self {
        Self { transmitting: false }
    }

    pub fn is_transmitting(&self) -> bool {
        self.transmitting
    }

    /// Feed the current held state. The live path does not call this.
    pub fn update(&mut self, held: bool) -> PttAction {
        match (self.transmitting, held) {
            (false, true) => {
                self.transmitting = true;
                PttAction::Started
            }
            (true, true) => PttAction::Transmitting,
            (true, false) => {
                self.transmitting = false;
                PttAction::Stopped
            }
            (false, false) => PttAction::Idle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptt_gate_edges() {
        let mut gate = PttGate::new();
        assert_eq!(gate.update(false), PttAction::Idle);
        assert!(!gate.is_transmitting());
        assert_eq!(gate.update(true), PttAction::Started);
        assert!(gate.is_transmitting());
        assert_eq!(gate.update(true), PttAction::Transmitting);
        assert_eq!(gate.update(true), PttAction::Transmitting);
        assert_eq!(gate.update(false), PttAction::Stopped);
        assert!(!gate.is_transmitting());
        assert_eq!(gate.update(false), PttAction::Idle);
        assert_eq!(gate.update(true), PttAction::Started);
    }
}
