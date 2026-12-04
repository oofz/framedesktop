//! Step view model and modal gating rules for the headset installer wizard.

use super::{
    ClientPresence, Operation, Step, Surface, BUSY_INSTALL, BUSY_REMOVE, BUSY_UPDATE, PAIR_HINT,
};

pub fn modal_required(surface: Surface, presence: ClientPresence) -> bool {
    surface == Surface::Standalone && presence != ClientPresence::Compatible
}

#[cfg(test)]
pub fn settings_reachable(surface: Surface, presence: ClientPresence) -> bool {
    !modal_required(surface, presence)
}

#[cfg(test)]
pub fn headset_file_required(surface: Surface) -> bool {
    surface == Surface::Standalone
}

pub struct StepView {
    pub index: u32,
    pub count: u32,
    pub step_label: Option<&'static str>,
    pub title: &'static str,
    pub body: String,
    pub body_is_error: bool,
    pub button: &'static str,
    pub pair_code: String,
    pub pair_hint: Option<&'static str>,
    pub field: bool,
    pub aux: Option<&'static str>,
    pub verb: Option<&'static str>,
    pub cancel: Option<&'static str>,
}

impl StepView {
    pub fn step_count(&self) -> String {
        if let Some(label) = self.step_label {
            label.to_string()
        } else {
            format!("{} of {}", self.index, self.count)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn step_view(
    step: Step,
    operation: Operation,
    presence: ClientPresence,
    candidate_count: usize,
    notice: &str,
    notice_is_error: bool,
    pending_trust: bool,
    busy: bool,
    pair_code: &str,
    shortcut_in_steam: bool,
    paired_waiting_connect: bool,
    quick_update: bool,
    dismissible: bool,
    address: &str,
) -> StepView {
    let target = if address.trim().is_empty() { "your headset" } else { address.trim() };
    let (index, step_label, title, default_body, field) = match step {
        Step::DeveloperMode => (
            1,
            None,
            "Enable developer mode",
            "On the headset, open Steam Settings, System, and turn on Enable Developer Mode.".to_string(),
            false,
        ),
        Step::HeadsetPassword => (
            2,
            None,
            "Set a headset password",
            "In Settings, scroll down to Developer, scroll to User Password, and select Set User Password.".to_string(),
            false,
        ),
        Step::ConfirmAddress => (
            3,
            quick_update.then_some(if presence == ClientPresence::Compatible {
                "Headset app"
            } else {
                "Update available"
            }),
            "Confirm the address",
            "Keep the address this PC found, or type the one on the headset.".to_string(),
            true,
        ),
        Step::TypePassword if quick_update => {
            let label = if presence == ClientPresence::Compatible { "Headset app" } else { "Update available" };
            let (title, body) = match (operation, presence) {
                (Operation::Remove, _) => (
                    "Remove headset app",
                    format!("Enter your headset password to remove Frame Desktop from {target}."),
                ),
                (_, ClientPresence::Compatible) => (
                    "Headset app",
                    format!("Up to date on {target}. Enter your password to reinstall."),
                ),
                _ => (
                    "Update headset app",
                    format!("New version ready for {target}. Enter your headset password to update."),
                ),
            };
            (4, Some(label), title, body, true)
        }
        Step::TypePassword => (
            4,
            None,
            "Headset password",
            "Used once for this step, then forgotten.".to_string(),
            true,
        ),
        Step::LaunchAndPair => {
            let body = launch_body(pair_code, shortcut_in_steam, paired_waiting_connect).to_string();
            let label = quick_update.then_some("Updated");
            (5, label, "Open on your headset", body, false)
        }
    };
    let button = if busy {
        "Working..."
    } else if step == Step::LaunchAndPair {
        "Done"
    } else if step == Step::TypePassword {
        match (operation, presence, pending_trust) {
            (Operation::Install, _, false) => "Install",
            (Operation::Update, ClientPresence::Compatible, false) => "Reinstall",
            (Operation::Update, _, false) => "Update",
            (Operation::Remove, _, false) => "Remove",
            (Operation::Install, _, true) => "Trust and install",
            (Operation::Update, ClientPresence::Compatible, true) => "Trust and reinstall",
            (Operation::Update, _, true) => "Trust and update",
            (Operation::Remove, _, true) => "Trust and remove",
        }
    } else {
        "Continue"
    };
    let aux = match step {
        Step::TypePassword => Some("Change address"),
        Step::ConfirmAddress if quick_update => Some("Setup guide"),
        _ => None,
    };
    let verb = match step {
        Step::ConfirmAddress if candidate_count > 1 => Some("Next address"),
        Step::TypePassword => Some(match operation {
            Operation::Remove => match presence {
                ClientPresence::Compatible => "Reinstall",
                ClientPresence::Mismatch => "Update",
                ClientPresence::Absent => "Install",
            },
            _ => "Remove",
        }),
        _ => None,
    };
    let cancel = if dismissible && !busy && step != Step::LaunchAndPair {
        Some("Cancel")
    } else {
        None
    };
    let busy_text = match operation {
        Operation::Install => BUSY_INSTALL,
        Operation::Update => BUSY_UPDATE,
        Operation::Remove => BUSY_REMOVE,
    };
    let (body, body_is_error) = if busy {
        (busy_text.to_string(), false)
    } else if notice.is_empty() {
        (default_body, false)
    } else {
        (notice.to_string(), notice_is_error)
    };
    let shown_code = if step == Step::LaunchAndPair { pair_code.to_string() } else { String::new() };
    let pair_hint = if !shown_code.is_empty() { Some(PAIR_HINT) } else { None };
    StepView {
        index,
        count: Step::ALL.len() as u32,
        step_label,
        title,
        body,
        body_is_error,
        button,
        pair_code: shown_code,
        pair_hint,
        field,
        aux,
        verb,
        cancel,
    }
}

fn launch_body(pair_code: &str, shortcut_in_steam: bool, paired_waiting_connect: bool) -> &'static str {
    if !pair_code.is_empty() {
        if shortcut_in_steam {
            "1. On the headset, open Library, Non-Steam, and launch Frame Desktop.\n\
             2. Select this PC on the headset.\n\
             3. Enter this code on the headset:"
        } else {
            "1. On the headset, open Steam Library, Non-Steam, or run ~/framedesktop-run.sh in Desktop Mode.\n\
             2. Select this PC on the headset.\n\
             3. Enter this code on the headset:"
        }
    } else if paired_waiting_connect {
        "Paired with your headset. Connecting to the desktop stream now..."
    } else if shortcut_in_steam {
        "1. On the headset, open Library, Non-Steam, and launch Frame Desktop.\n\
         2. It will reconnect to this PC automatically."
    } else {
        "1. On the headset, open Steam Library, Non-Steam, or run ~/framedesktop-run.sh in Desktop Mode.\n\
         2. It will reconnect to this PC automatically."
    }
}
