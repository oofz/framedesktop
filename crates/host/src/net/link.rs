//! The host's UDP session table: at most one confirmed session and one
//! candidate derived from a newer client HELLO.
//!
//! HELLO is plaintext, so any sender can offer one. A candidate therefore
//! never replaces the confirmed session, its keys, or its replay window
//! until the client's own confirmation tag verifies under the candidate
//! keys, which needs the pairing secret. A relaunched client gets a fresh
//! derivation and a fresh replay window; a forged HELLO only stages a
//! candidate that never confirms.

use framedesktop_protocol::handshake::{
    self, confirmation_tag, ct_eq, directional_keys, Channel, Material, Role,
};
use framedesktop_protocol::x25519::X25519;
use framedesktop_protocol::{open, Hello, Packet, ReplayWindow, Session, SessionKeys, DIR_CLIENT};

/// One derived session, bound to the exact client HELLO it answered.
pub struct Keyed {
    pub udp: Session,
    pub tcp: SessionKeys,
    pub tag: [u8; 32],
    /// The host HELLO frozen for this session; resent verbatim.
    pub host_hello: Hello,
    /// The client HELLO this session answered, applied once it confirms.
    pub client: Hello,
    client_bytes: Vec<u8>,
    replay: ReplayWindow,
}

pub enum HelloSeen {
    /// The confirmed session's own HELLO, resent as a keepalive.
    Keepalive,
    /// A candidate exists for this HELLO; answer the sender with this host HELLO.
    Answer(Hello),
    Rejected(&'static str),
}

pub enum Opened {
    /// A fresh packet under the confirmed session.
    Packet(Packet),
    /// The candidate's confirmation verified; it is now the confirmed session.
    Promoted,
    Replay(u64),
    /// Opened under the candidate keys but not a valid confirmation yet.
    Pending,
    ConfirmMismatch,
    Undecryptable,
}

#[derive(Default)]
pub struct Link {
    pub active: Option<Keyed>,
    candidate: Option<Keyed>,
    #[cfg(test)]
    last_seq: u64,
}

impl Link {
    #[cfg(test)]
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn session(&self) -> Option<Session> {
        self.active.as_ref().map(|keyed| keyed.udp)
    }

    /// `fresh_host` draws a new host ephemeral secret and frozen HELLO; it is
    /// only called when this client HELLO needs a new derivation.
    pub fn on_hello(
        &mut self,
        hello: &Hello,
        hello_bytes: &[u8],
        psk: &[u8; 32],
        fresh_host: impl FnOnce() -> Option<([u8; 32], Hello, Vec<u8>)>,
    ) -> HelloSeen {
        if self.active.as_ref().is_some_and(|keyed| keyed.client_bytes == hello_bytes) {
            return HelloSeen::Keepalive;
        }
        if let Some(candidate) = self.candidate.as_ref().filter(|keyed| keyed.client_bytes == hello_bytes) {
            return HelloSeen::Answer(candidate.host_hello.clone());
        }
        let Some((mut secret, host_hello, host_bytes)) = fresh_host() else {
            return HelloSeen::Rejected("RNG draw failed");
        };
        let Some(secrets) = handshake::derive::<X25519>(
            &Material {
                role: Role::Host,
                peer_public: hello.ephemeral_public,
                host_nonce: &host_hello.nonce,
                client_nonce: &hello.nonce,
                host_hello: &host_bytes,
                client_hello: hello_bytes,
                psk,
            },
            &mut secret,
        ) else {
            return HelloSeen::Rejected("invalid peer ephemeral");
        };
        let (send, recv) = directional_keys(&secrets, Role::Host, Channel::Udp);
        let answer = host_hello.clone();
        self.candidate = Some(Keyed {
            udp: Session { send, recv },
            tcp: SessionKeys {
                host_to_client: secrets.tcp_host_to_client,
                client_to_host: secrets.tcp_client_to_host,
            },
            tag: confirmation_tag(&secrets.confirm_key),
            host_hello,
            client: hello.clone(),
            client_bytes: hello_bytes.to_vec(),
            replay: ReplayWindow::new(),
        });
        HelloSeen::Answer(answer)
    }

    pub fn open(&mut self, datagram: &[u8]) -> Opened {
        if let Some(active) = self.active.as_mut() {
            if let Ok((seq, packet)) = open(&active.udp.recv, DIR_CLIENT, datagram) {
                if !active.replay.check_and_mark(seq) {
                    return Opened::Replay(seq);
                }
                #[cfg(test)]
                {
                    self.last_seq = seq;
                }
                return Opened::Packet(packet);
            }
        }
        let Some(candidate) = self.candidate.as_mut() else {
            return Opened::Undecryptable;
        };
        let Ok((seq, packet)) = open(&candidate.udp.recv, DIR_CLIENT, datagram) else {
            return Opened::Undecryptable;
        };
        if !candidate.replay.check_and_mark(seq) {
            return Opened::Replay(seq);
        }
        match packet {
            Packet::Confirm(tag) if ct_eq(&tag, &candidate.tag) => {
                self.active = self.candidate.take();
                Opened::Promoted
            }
            Packet::Confirm(_) => Opened::ConfirmMismatch,
            _ => Opened::Pending,
        }
    }
}
