//! Host picker, pairing-code entry, auto-join, and automatic reconnect state.

/// Find the current beacon address for a previously connected `saved_addr` by
/// matching its IP portion (ignoring changing ports).
pub(crate) fn match_host_ip<'a>(
    saved_addr: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let ip = saved_addr.split(':').next().unwrap_or("");
    if ip.is_empty() {
        return None;
    }
    candidates.into_iter().find(|addr| addr.split(':').next() == Some(ip))
}

#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use openxr as xr;

    use super::match_host_ip;
    use crate::autojoin;
    use crate::clientnet::{self, HostSight, Out, Shared};
    use crate::devlog;
    use crate::grab::{Hand, Screen};
    use crate::pair;
    use crate::uipanel;
    use crate::ux;
    use crate::xr_setup::Actions;

    /// The saved PC is still advertising. Returns the address the beacon is using now.
    pub(crate) fn listed_host(saved: &(String, [u8; 32]), hosts: &[HostSight]) -> Option<(String, [u8; 32])> {
        let addr = match_host_ip(&saved.0, hosts.iter().map(|sight| sight.addr.as_str()))?;
        Some((addr.to_string(), saved.1))
    }

    pub(crate) struct PickerState {
        pub(crate) picking: bool,
        pub(crate) auto_join: autojoin::AutoJoin,
        pub(crate) phase: u8,
        pub(crate) index: usize,
        pub(crate) digits: String,
        pub(crate) status: String,
        logged: String,
        prev_stick: f32,
        prev_triggers: [bool; 2],
        pub(crate) input: ux::picker::PickerInput,
        pair_tx: Sender<(String, String, Option<[u8; 32]>)>,
        pair_rx: Receiver<(String, String, Option<[u8; 32]>)>,
    }

    impl PickerState {
        pub(crate) fn new(picking: bool, stored: Option<&pair::TrustedHost>, host_arg_absent: bool) -> Self {
            // A launch with a trusted PC rejoins it as soon as its beacon arrives.
            let auto_join = match stored {
                Some(_) if picking && host_arg_absent => autojoin::AutoJoin::start(Instant::now()),
                _ => autojoin::AutoJoin::off(),
            };
            let auto_join_ip = stored
                .map(|saved| saved.addr.split(':').next().unwrap_or("").to_string())
                .unwrap_or_default();
            let phase = if auto_join.active() { uipanel::PICKER_AUTO_JOIN } else { 0u8 };
            let status = if auto_join.active() {
                autojoin::status(&auto_join_ip)
            } else {
                String::from("Select a PC")
            };
            let (pair_tx, pair_rx) = channel();
            Self {
                picking,
                auto_join,
                phase,
                index: 0,
                digits: String::new(),
                status,
                logged: String::new(),
                prev_stick: 0.0,
                prev_triggers: [false; 2],
                input: ux::picker::PickerInput::default(),
                pair_tx,
                pair_rx,
            }
        }

        /// Handle a dropped stream: either restart immediately when the PC is
        /// still advertising, or return to the PC picker.
        pub(crate) fn check_disconnect(
            &mut self,
            shared: &Arc<Shared>,
            sights: &Arc<Mutex<Vec<HostSight>>>,
            resume: &Option<(String, [u8; 32])>,
            last_restart: &mut Instant,
            input_tx: &mut Sender<Out>,
            stop: &Arc<AtomicBool>,
        ) {
            if self.picking || shared.link.load(Ordering::Relaxed) != 2 {
                return;
            }
            let hosts = sights.lock().unwrap().clone();
            let listed = resume.as_ref().and_then(|saved| listed_host(saved, &hosts));
            if let Some((addr, secret)) = listed {
                if last_restart.elapsed() >= Duration::from_secs(2) {
                    *last_restart = Instant::now();
                    devlog::action(format!("pc still listed, stream restarting {addr}"));
                    *input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                }
            } else {
                shared.link.store(0, Ordering::Relaxed);
                self.picking = true;
                self.phase = 0;
                self.digits.clear();
                self.status = if shared.incompatible.swap(false, Ordering::Relaxed) {
                    "Update Frame Desktop on the PC and headset to match".into()
                } else {
                    "Select a PC".into()
                };
                devlog::action("pc gone, back at the PC list");
            }
        }

        /// Advance picker ray hits, keypad input, auto-join, and pairing replies.
        #[allow(clippy::too_many_arguments)]
        pub(crate) fn step(
            &mut self,
            hands: &[Hand; 2],
            screen: &Screen,
            session: &xr::Session<xr::Vulkan>,
            session_state: xr::SessionState,
            actions: &Actions,
            stored: Option<&pair::TrustedHost>,
            shared: &Arc<Shared>,
            sights: &Arc<Mutex<Vec<HostSight>>>,
            resume: &mut Option<(String, [u8; 32])>,
            last_restart: &mut Instant,
            input_tx: &mut Sender<Out>,
            stop: &Arc<AtomicBool>,
        ) -> [Option<ux::picker::PickerRayHit>; 2] {
            let mut picker_hits: [Option<ux::picker::PickerRayHit>; 2] = [None; 2];
            if !self.picking {
                return picker_hits;
            }
            if let Ok((addr, id, secret)) = self.pair_rx.try_recv() {
                match secret {
                    Some(secret) => match pair::store(&addr, &id, &secret) {
                        Ok(()) => {
                            *resume = Some((addr.clone(), secret));
                            *input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                            self.picking = false;
                            self.input.reset();
                            devlog::action("paired, stream starting");
                        }
                        Err(err) => {
                            self.status = format!("Could not store the secret: {err}");
                            self.phase = 1;
                            self.digits.clear();
                        }
                    },
                    None => {
                        self.status = "Code was not accepted".into();
                        self.phase = 1;
                        self.digits.clear();
                    }
                }
            }
            let hosts = sights.lock().unwrap().clone();
            let summary = hosts
                .iter()
                .map(|sight| format!("{} {}", sight.name, sight.addr))
                .collect::<Vec<_>>()
                .join(", ");
            if summary != self.logged {
                if summary.is_empty() {
                    devlog::action("picker list empty");
                } else {
                    devlog::action(format!("picker list {summary}"));
                }
                self.logged = summary;
            }
            if hosts.is_empty() {
                self.index = 0;
            } else if self.index >= hosts.len() {
                self.index = hosts.len() - 1;
            }
            let stick = hands[1].stick_y;
            let stick_up = stick > 0.6 && self.prev_stick <= 0.6;
            let stick_down = stick < -0.6 && self.prev_stick >= -0.6;
            self.prev_stick = stick;
            let triggers = [hands[0].trigger, hands[1].trigger];
            let was_triggers = self.prev_triggers;
            self.prev_triggers = triggers;
            let plane = ux::picker::plane(screen);
            for (h, hand) in hands.iter().enumerate() {
                if hand.active {
                    picker_hits[h] =
                        ux::picker::ray_hit(&plane, self.phase, hosts.len(), self.index, hand.origin, hand.dir);
                }
            }
            let targets = [
                picker_hits[0].and_then(|hit| hit.target),
                picker_hits[1].and_then(|hit| hit.target),
            ];
            for h in 0..2 {
                if targets[h].is_some() && targets[h] != self.input.hover[h] {
                    actions.tick(session, h);
                }
            }
            let events = self.input.update(targets, triggers, was_triggers);
            if self.auto_join.active() {
                let found = stored.and_then(|saved| {
                    autojoin::target(
                        &saved.id,
                        &saved.addr,
                        hosts.iter().map(|sight| (sight.id.as_str(), sight.addr.as_str())),
                    )
                });
                let answered = shared.link.load(Ordering::Relaxed) == 1;
                match self.auto_join.poll(Instant::now(), found, answered) {
                    autojoin::Step::Join(index) => {
                        let sight = &hosts[index];
                        let secret = stored.expect("auto-join needs a trusted PC").secret;
                        let name = if sight.name.is_empty() { sight.addr.as_str() } else { sight.name.as_str() };
                        self.status = autojoin::status(name);
                        *resume = Some((sight.addr.clone(), secret));
                        *last_restart = Instant::now();
                        *input_tx =
                            clientnet::spawn_stream(Some(sight.addr.clone()), secret, shared.clone(), stop.clone());
                        devlog::action(format!("auto-join {} {}", sight.name, sight.addr));
                    }
                    autojoin::Step::Done => {
                        self.picking = false;
                        self.phase = 0;
                        self.input.reset();
                        devlog::action(format!("auto-join done answered={answered}"));
                    }
                    autojoin::Step::GiveUp => {
                        self.phase = 0;
                        devlog::action("auto-join: trusted PC not seen, showing the list");
                    }
                    autojoin::Step::Idle | autojoin::Step::Waiting | autojoin::Step::Connecting => {}
                }
            } else if self.phase == 0 {
                let rejoining = resume
                    .as_ref()
                    .and_then(|saved| listed_host(saved, &hosts))
                    .filter(|_| last_restart.elapsed() >= Duration::from_secs(2));
                if let Some((addr, secret)) = rejoining {
                    *last_restart = Instant::now();
                    if session_state == xr::SessionState::FOCUSED
                        && shared.steamvr_active.swap(false, Ordering::Relaxed)
                    {
                        shared.want_local_keyframe.store(true, Ordering::Relaxed);
                        devlog::action("pc returned while focused, desktop resume requested");
                    }
                    devlog::action(format!("pc returned, stream restarting {addr}"));
                    *input_tx = clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                    self.picking = false;
                    self.input.reset();
                } else {
                    self.status = if hosts.is_empty() { "Waiting for a PC".into() } else { "Select a PC".into() };
                    if stick_up {
                        self.index = self.index.saturating_sub(1);
                    }
                    if stick_down && !hosts.is_empty() {
                        self.index = (self.index + 1).min(hosts.len() - 1);
                    }
                    let mut chosen: Option<usize> = None;
                    for event in events {
                        match event {
                            ux::picker::PickerEvent::Tick(hand) => actions.tick(session, hand),
                            ux::picker::PickerEvent::SelectHost(index) => chosen = Some(index),
                            _ => {}
                        }
                    }
                    // Stick-only fallback when right hand is not pointing at a row.
                    if chosen.is_none() && targets[1].is_none() && triggers[1] && !was_triggers[1] && !hosts.is_empty()
                    {
                        actions.tick(session, 1);
                        chosen = Some(self.index);
                    }
                    if let Some(index) = chosen {
                        if let Some(sight) = hosts.get(index) {
                            self.index = index;
                            devlog::action(format!("picker select {} {}", sight.name, sight.addr));
                            if let Some(saved) = stored.filter(|saved| pair::same_host(saved, &sight.id, &sight.addr)) {
                                let secret = saved.secret;
                                let addr = sight.addr.clone();
                                *resume = Some((addr.clone(), secret));
                                *input_tx =
                                    clientnet::spawn_stream(Some(addr), secret, shared.clone(), stop.clone());
                                self.picking = false;
                                self.input.reset();
                                devlog::action("trusted host selected");
                            } else {
                                self.phase = 1;
                                self.digits.clear();
                                self.status = "Enter the code on the PC".into();
                            }
                        }
                    }
                }
            } else if self.phase == 1 {
                for event in events {
                    match event {
                        ux::picker::PickerEvent::Tick(hand) => actions.tick(session, hand),
                        ux::picker::PickerEvent::Digit(d) => {
                            if self.digits.len() < ux::picker::CODE_DIGITS {
                                self.digits.push(char::from(b'0' + d));
                                if self.digits.len() == ux::picker::CODE_DIGITS {
                                    if let Some(sight) = hosts.get(self.index) {
                                        let addr = sight.addr.clone();
                                        let id = sight.id.clone();
                                        let code = self.digits.clone();
                                        let tx = self.pair_tx.clone();
                                        self.phase = 2;
                                        self.status = "Connecting".into();
                                        std::thread::spawn(move || {
                                            let secret = pair::pair_with_host(&addr, &code);
                                            let _ = tx.send((addr, id, secret));
                                        });
                                    }
                                }
                            }
                        }
                        ux::picker::PickerEvent::Backspace => {
                            self.digits.pop();
                        }
                        ux::picker::PickerEvent::Back => {
                            self.phase = 0;
                            self.digits.clear();
                            self.status = if hosts.is_empty() {
                                "Waiting for a PC".into()
                            } else {
                                "Select a PC".into()
                            };
                        }
                        ux::picker::PickerEvent::SelectHost(_) => {}
                    }
                }
            }
            picker_hits
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_host_ip_matches_same_ip_across_port_changes() {
        let hosts = ["192.168.1.10:9000", "192.168.1.25:9901"];
        assert_eq!(match_host_ip("192.168.1.25:9900", hosts), Some("192.168.1.25:9901"));
        assert_eq!(match_host_ip("10.0.0.1:9900", hosts), None);
        assert_eq!(match_host_ip("", hosts), None);
    }
}
