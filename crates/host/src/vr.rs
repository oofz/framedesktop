//! SteamVR switching state machine, host side (V1, research doc section 2.3).
//!
//! The host is authoritative for PC-side VR state. The client reconciles
//! through the control channel (`cmd=vr_state`) and fresh HELLOs. Launch
//! requests carry a monotonic `launch_id` so double clicks and stale
//! retries are deduplicated. The return path never depends on observing
//! reserved system buttons: a fresh client HELLO (or focus regain on the
//! client) is the return signal, with the VR server process as a hint.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrState {
    Desktop,
    Launching,
    InVr,
    Returning,
    Failed,
}

impl VrState {
    pub fn name(self) -> &'static str {
        match self {
            VrState::Desktop => "desktop",
            VrState::Launching => "launching",
            VrState::InVr => "in_vr",
            VrState::Returning => "returning",
            VrState::Failed => "failed",
        }
    }

    /// Capture/encode/audio stay paused in these states.
    pub fn pauses_desktop(self) -> bool {
        matches!(self, VrState::Launching | VrState::InVr | VrState::Returning)
    }
}

pub struct VrMachine {
    pub state: VrState,
    pub launch_id: u64,
    pub vrserver_running: bool,
    launch_started: Option<Instant>,
}

impl Default for VrMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl VrMachine {
    pub fn new() -> Self {
        Self { state: VrState::Desktop, launch_id: 0, vrserver_running: false, launch_started: None }
    }

    /// Accept a launch request. Returns false for a duplicate `launch_id`
    /// or when a launch is already in flight / VR is active.
    pub fn request_launch(&mut self, launch_id: u64, now: Instant) -> bool {
        if launch_id != 0 && launch_id <= self.launch_id {
            return false;
        }
        if matches!(self.state, VrState::Launching | VrState::InVr) {
            return false;
        }
        self.launch_id = launch_id.max(self.launch_id + 1);
        self.state = VrState::Launching;
        self.launch_started = Some(now);
        true
    }

    /// Leave SteamVR and resume the desktop stream. A no-op while the
    /// desktop is already the active session and the VR server is down.
    pub fn request_return(&mut self, now: Instant) -> bool {
        let in_vr = matches!(self.state, VrState::Launching | VrState::InVr | VrState::Returning) || self.vrserver_running;
        if !in_vr {
            return false;
        }
        self.state = VrState::Returning;
        self.launch_started = Some(now);
        true
    }

    /// The client yielded the headset (launch forward, or Return to VR).
    pub fn on_yield(&mut self, now: Instant) {
        if self.state == VrState::Desktop {
            self.state = VrState::Launching;
            self.launch_started = Some(now);
        }
    }

    pub fn on_launch_failed(&mut self) {
        if self.state == VrState::Launching {
            self.state = VrState::Failed;
            self.launch_started = None;
        }
    }

    /// One-second process poll.
    pub fn tick(&mut self, vrserver_running: bool, now: Instant) {
        self.vrserver_running = vrserver_running;
        match self.state {
            VrState::Launching => {
                if vrserver_running {
                    self.state = VrState::InVr;
                    self.launch_started = None;
                } else if self.launch_started.is_some_and(|at| now.duration_since(at) > Duration::from_secs(30)) {
                    self.state = VrState::Failed;
                    self.launch_started = None;
                }
            }
            VrState::InVr => {
                if !vrserver_running {
                    self.state = VrState::Returning;
                }
            }
            _ => {}
        }
    }

    /// A fresh client HELLO (resume without re-pairing) completes a return.
    pub fn on_client_hello(&mut self) {
        match self.state {
            VrState::Returning | VrState::Failed | VrState::InVr => {
                self.state = VrState::Desktop;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_flow_and_return_via_hello() {
        let mut machine = VrMachine::new();
        let t0 = Instant::now();
        assert!(machine.request_launch(1, t0));
        assert_eq!(machine.state, VrState::Launching);
        // Duplicate launch ids are rejected.
        assert!(!machine.request_launch(1, t0));
        machine.tick(true, t0);
        assert_eq!(machine.state, VrState::InVr);
        // Server keeps running after a dashboard disconnect; a fresh HELLO
        // is the return signal even from InVr.
        machine.on_client_hello();
        assert_eq!(machine.state, VrState::Desktop);
    }

    #[test]
    fn launch_timeout_fails_and_server_exit_returns() {
        let mut machine = VrMachine::new();
        let t0 = Instant::now();
        assert!(machine.request_launch(5, t0));
        machine.tick(false, t0 + Duration::from_secs(31));
        assert_eq!(machine.state, VrState::Failed);
        // A later launch can succeed; server exit moves to Returning.
        assert!(machine.request_launch(6, t0));
        machine.tick(true, t0);
        machine.tick(false, t0);
        assert_eq!(machine.state, VrState::Returning);
        machine.on_client_hello();
        assert_eq!(machine.state, VrState::Desktop);
    }

    #[test]
    fn return_requests_quit_only_while_vr_is_up() {
        let mut machine = VrMachine::new();
        let t0 = Instant::now();
        assert!(!machine.request_return(t0));
        assert_eq!(machine.state, VrState::Desktop);
        machine.vrserver_running = true;
        assert!(machine.request_return(t0));
        assert_eq!(machine.state, VrState::Returning);
    }

    #[test]
    fn desktop_not_paused_and_vr_states_pause() {
        assert!(!VrState::Desktop.pauses_desktop());
        assert!(VrState::InVr.pauses_desktop());
        assert!(VrState::Returning.pauses_desktop());
    }
}
