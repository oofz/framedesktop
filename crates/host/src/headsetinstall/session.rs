//! Interactive state machine for the standalone headset installer wizard.

use super::{
    address_ok, step_view, Candidate, ClientPresence, HostKeyPolicy, InstallError, InstallOutcome,
    MemoryPassword, Operation, Step, StepView, NOTICE_ADDRESS, NOTICE_PASSWORD, NOTICE_REMOVED,
};

pub struct Session {
    pub step: Step,
    pub candidates: Vec<Candidate>,
    pub typed_address: String,
    pub password: MemoryPassword,
    pub operation: Operation,
    pub presence: ClientPresence,
    pub notice: String,
    pub notice_is_error: bool,
    pub pending_trust_fingerprint: Option<String>,
    pub shortcut_in_steam: bool,
    pub saw_pairing_required: bool,
    pub paired_waiting_connect: bool,
    pub busy: bool,
    pub finished: bool,
    pub quick_update: bool,
    pub dismissible: bool,
}

impl Session {
    pub fn start(candidates: Vec<Candidate>, presence: ClientPresence) -> Self {
        let quick_update = presence != ClientPresence::Absent;
        let operation = if quick_update { Operation::Update } else { Operation::Install };
        let typed_address = candidates.first().map(|candidate| candidate.address.clone()).unwrap_or_default();
        let step = if !quick_update {
            Step::DeveloperMode
        } else if address_ok(&typed_address) {
            Step::TypePassword
        } else {
            Step::ConfirmAddress
        };
        Self {
            step,
            candidates,
            typed_address,
            password: MemoryPassword::default(),
            operation,
            presence,
            notice: String::new(),
            notice_is_error: false,
            pending_trust_fingerprint: None,
            shortcut_in_steam: true,
            saw_pairing_required: false,
            paired_waiting_connect: false,
            busy: false,
            finished: false,
            quick_update,
            dismissible: presence == ClientPresence::Compatible,
        }
    }

    /// Starts the overlay on demand from Settings -> Headset app so users can
    /// reinstall, remove, or walk through setup again, with a Cancel button.
    pub fn start_manual(candidates: Vec<Candidate>, presence: ClientPresence) -> Self {
        let mut session = Self::start(candidates, presence);
        session.dismissible = true;
        session
    }

    pub fn view(&self, pair_code: &str) -> StepView {
        step_view(
            self.step,
            self.operation,
            self.presence,
            self.candidates.len(),
            &self.notice,
            self.notice_is_error,
            self.pending_trust_fingerprint.is_some(),
            self.busy,
            pair_code,
            self.shortcut_in_steam,
            self.paired_waiting_connect,
            self.quick_update,
            self.dismissible,
            &self.typed_address,
        )
    }

    pub fn host_key_policy(&self) -> HostKeyPolicy {
        match &self.pending_trust_fingerprint {
            Some(fp) => HostKeyPolicy::TrustNewKey { expected_fingerprint: fp.clone() },
            None => HostKeyPolicy::AcceptNew,
        }
    }

    pub fn set_address(&mut self, address: &str) {
        let trimmed = address.trim().to_string();
        if trimmed != self.typed_address {
            self.pending_trust_fingerprint = None;
            self.typed_address = trimmed;
        }
    }

    pub fn set_password(&mut self, password: &str) {
        self.password.set(password);
    }

    pub fn cycle_address(&mut self) {
        if self.candidates.is_empty() {
            return;
        }
        let next = self
            .candidates
            .iter()
            .position(|candidate| candidate.address == self.typed_address)
            .map(|index| (index + 1) % self.candidates.len())
            .unwrap_or(0);
        self.typed_address = self.candidates[next].address.clone();
        self.pending_trust_fingerprint = None;
    }

    /// Secondary navigation action: "Change address" on the password step, or
    /// "Setup guide" on the address step to walk through Steps 1-2 if needed.
    pub fn aux_action(&mut self) {
        self.notice.clear();
        self.notice_is_error = false;
        self.pending_trust_fingerprint = None;
        match self.step {
            Step::TypePassword => {
                self.step = Step::ConfirmAddress;
            }
            Step::ConfirmAddress => {
                self.quick_update = false;
                self.step = Step::DeveloperMode;
            }
            _ => {}
        }
    }

    pub fn toggle_operation(&mut self) {
        self.operation = match self.operation {
            Operation::Remove => {
                if self.presence == ClientPresence::Absent {
                    Operation::Install
                } else {
                    Operation::Update
                }
            }
            _ => Operation::Remove,
        };
    }

    /// True when the filled button should run install, update, or remove.
    /// On the final LaunchAndPair step, clicking Done marks `self.finished`.
    pub fn advance(&mut self) -> bool {
        self.notice.clear();
        self.notice_is_error = false;
        match self.step {
            Step::DeveloperMode => {
                self.step = Step::HeadsetPassword;
                false
            }
            Step::HeadsetPassword => {
                self.step = Step::ConfirmAddress;
                false
            }
            Step::ConfirmAddress => {
                if !address_ok(&self.typed_address) {
                    self.notice = NOTICE_ADDRESS.to_string();
                    self.notice_is_error = true;
                    return false;
                }
                self.step = Step::TypePassword;
                false
            }
            Step::TypePassword => {
                if self.password.expose().is_none() {
                    self.notice = NOTICE_PASSWORD.to_string();
                    self.notice_is_error = true;
                    return false;
                }
                true
            }
            Step::LaunchAndPair => {
                self.finished = true;
                false
            }
        }
    }

    /// Applies the outcome of an async SSH install, update, or remove operation.
    /// Install and Update advance to Step 5 (LaunchAndPair) so the user sees
    /// where to open the app on the headset and enter the pairing code.
    pub fn apply_result(&mut self, result: &Result<InstallOutcome, InstallError>) -> bool {
        self.busy = false;
        self.password.wipe();
        match result {
            Ok(outcome) if self.operation != Operation::Remove => {
                self.pending_trust_fingerprint = None;
                self.notice.clear();
                self.notice_is_error = false;
                self.shortcut_in_steam = outcome.shortcut_in_steam;
                self.presence = ClientPresence::Compatible;
                self.step = Step::LaunchAndPair;
                false
            }
            Ok(_) => {
                self.pending_trust_fingerprint = None;
                self.presence = ClientPresence::Absent;
                self.operation = Operation::Install;
                self.notice = NOTICE_REMOVED.to_string();
                self.notice_is_error = false;
                false
            }
            Err(err) => {
                self.notice = err.notice(self.operation);
                self.notice_is_error = true;
                self.pending_trust_fingerprint = match err {
                    InstallError::HostKeyChanged { actual, .. } => Some(actual.clone()),
                    _ => None,
                };
                false
            }
        }
    }

    /// Live poll hook while Step 5 is visible. Returns `true` once the headset
    /// has connected and the wizard can automatically close to reveal settings.
    pub fn on_connection_update(&mut self, connected: bool, pairing_required: bool) -> bool {
        if self.step != Step::LaunchAndPair {
            return false;
        }
        if pairing_required {
            self.saw_pairing_required = true;
        } else if self.saw_pairing_required {
            self.paired_waiting_connect = true;
        }
        if connected {
            self.finished = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headsetinstall::{merge_saved_address, Source, NOTICE_AUTH_FAILED};

    #[test]
    fn session_tracks_host_key_trust_and_advances_to_launch_and_pair_step() {
        let mut session = Session::start(
            vec![
                Candidate { address: "10.35.78.1".to_string(), source: Source::DongleSubnet },
                Candidate { address: "frame".to_string(), source: Source::Hostname },
            ],
            ClientPresence::Absent,
        );
        session.step = Step::TypePassword;
        assert_eq!(session.host_key_policy(), HostKeyPolicy::AcceptNew);

        let hk_err = InstallError::HostKeyChanged {
            host: "10.35.78.1".to_string(),
            expected: "SHA256:oldkey1234567890".to_string(),
            actual: "SHA256:qVyDqo6Xp8APU0vs8kYOwQQWEiQ2uww3izHQpjkxEy0".to_string(),
        };
        assert!(!session.apply_result(&Err(hk_err)));
        assert!(session.notice_is_error);
        assert_eq!(
            session.host_key_policy(),
            HostKeyPolicy::TrustNewKey {
                expected_fingerprint: "SHA256:qVyDqo6Xp8APU0vs8kYOwQQWEiQ2uww3izHQpjkxEy0".to_string(),
            }
        );
        let view = session.view("");
        assert_eq!(view.button, "Trust and install");
        assert!(view.body_is_error);

        // Changing the address clears pending trust.
        session.set_address("frame");
        assert_eq!(session.host_key_policy(), HostKeyPolicy::AcceptNew);

        // Auth failure after trusting clears pending trust too.
        session.pending_trust_fingerprint = Some("SHA256:abc".to_string());
        assert!(!session.apply_result(&Err(InstallError::AuthFailed)));
        assert_eq!(session.host_key_policy(), HostKeyPolicy::AcceptNew);
        assert_eq!(session.notice, NOTICE_AUTH_FAILED);

        // Success moves into Step 5 (LaunchAndPair) instead of abruptly closing.
        assert!(!session.apply_result(&Ok(InstallOutcome { shortcut_in_steam: true })));
        assert_eq!(session.step, Step::LaunchAndPair);
        assert!(!session.finished);
        assert!(!session.notice_is_error);
        assert_eq!(session.presence, ClientPresence::Compatible);
        let launch_view = session.view("482915");
        assert_eq!(launch_view.index, 5);
        assert_eq!(launch_view.count, 5);
        assert_eq!(launch_view.pair_code, "482915");
        assert_eq!(launch_view.button, "Done");
        assert!(launch_view.body.contains("Non-Steam"));
        assert!(launch_view.body.contains("Frame Desktop"));

        // Pairing completing transitions status; headset connecting auto-finishes.
        assert!(!session.on_connection_update(false, true));
        assert!(!session.paired_waiting_connect);
        assert!(!session.on_connection_update(false, false));
        assert!(session.paired_waiting_connect);
        assert!(session.on_connection_update(true, false));
        assert!(session.finished);
    }

    #[test]
    fn returning_users_jump_directly_to_one_step_update_with_escape_hatches() {
        let candidates = merge_saved_address(
            vec![
                Candidate { address: "10.35.78.1".to_string(), source: Source::DongleSubnet },
                Candidate { address: "frame".to_string(), source: Source::Hostname },
            ],
            Some("192.168.1.42"),
        );
        assert_eq!(candidates[0].address, "192.168.1.42");
        assert_eq!(candidates[1].address, "10.35.78.1");

        // Mismatch with a known address skips Steps 1-3 and lands directly on the Update password card.
        let mut session = Session::start(candidates.clone(), ClientPresence::Mismatch);
        assert_eq!(session.step, Step::TypePassword);
        assert!(session.quick_update);
        assert!(!session.dismissible);
        assert_eq!(session.operation, Operation::Update);
        let view = session.view("");
        assert_eq!(view.step_count(), "Update available");
        assert_eq!(view.title, "Update headset app");
        assert_eq!(view.button, "Update");
        assert_eq!(view.aux, Some("Change address"));
        assert_eq!(view.verb, Some("Remove"));
        assert_eq!(view.cancel, None);
        assert!(view.body.contains("192.168.1.42"));

        // Clicking "Change address" moves to ConfirmAddress with a "Setup guide" escape hatch.
        session.aux_action();
        assert_eq!(session.step, Step::ConfirmAddress);
        let addr_view = session.view("");
        assert_eq!(addr_view.aux, Some("Setup guide"));
        assert_eq!(addr_view.verb, Some("Next address"));

        // Clicking "Setup guide" drops back to Step 1 of the full guided walkthrough.
        session.aux_action();
        assert_eq!(session.step, Step::DeveloperMode);
        assert!(!session.quick_update);
        assert_eq!(session.view("").step_count(), "1 of 5");

        // Manual open from Settings when already Compatible starts on Reinstall with Cancel.
        let mut manual = Session::start_manual(candidates, ClientPresence::Compatible);
        assert_eq!(manual.step, Step::TypePassword);
        assert!(manual.quick_update);
        assert!(manual.dismissible);
        let manual_view = manual.view("");
        assert_eq!(manual_view.step_count(), "Headset app");
        assert_eq!(manual_view.button, "Reinstall");
        assert_eq!(manual_view.verb, Some("Remove"));
        assert_eq!(manual_view.cancel, Some("Cancel"));
        manual.toggle_operation();
        assert_eq!(manual.operation, Operation::Remove);
        assert_eq!(manual.view("").button, "Remove");
        assert_eq!(manual.view("").verb, Some("Reinstall"));
    }
}
