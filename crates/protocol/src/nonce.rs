//! AEAD nonce sequencing for Frame Desktop session keys.
//!
//! A 96-bit nonce is `salt (4 bytes) || counter (8 bytes, little-endian)`.
//! The first salt byte is the direction and the second is the channel
//! (`CHANNEL_UDP` or `CHANNEL_TCP`), so the UDP stream and the TCP control
//! channel occupy disjoint nonce spaces even before their keys differ. The
//! counter MUST NOT repeat under one key, and `next` refuses to wrap: reaching
//! the final counter value requires a rekey (a new session key), never a
//! wrapped counter.

pub const NONCE_LEN: usize = 12;
pub const SALT_LEN: usize = 4;

/// Channel ids placed in the second salt byte so UDP and TCP nonces differ.
pub const CHANNEL_UDP: u8 = 0;
pub const CHANNEL_TCP: u8 = 1;

#[derive(Debug, PartialEq, Eq)]
pub enum NonceError {
    /// The counter reached its maximum; a rekey is required before more packets.
    Exhausted,
}

/// Builds a 96-bit nonce from a per-session salt and a counter value.
pub fn compose(salt: [u8; SALT_LEN], counter: u64) -> [u8; NONCE_LEN] {
    let mut out = [0u8; NONCE_LEN];
    out[..SALT_LEN].copy_from_slice(&salt);
    out[SALT_LEN..].copy_from_slice(&counter.to_le_bytes());
    out
}

/// Monotonic nonce source for one direction of one session.
#[derive(Clone, Debug)]
pub struct NonceSequence {
    salt: [u8; SALT_LEN],
    counter: u64,
}

impl NonceSequence {
    pub fn new(salt: [u8; SALT_LEN]) -> Self {
        Self { salt, counter: 0 }
    }

    pub fn salt(&self) -> [u8; SALT_LEN] {
        self.salt
    }

    /// Current counter value not yet emitted.
    pub fn position(&self) -> u64 {
        self.counter
    }

    /// Returns the next nonce and advances. Refuses to emit the final
    /// counter value so the counter can never wrap under one key.
    pub fn next(&mut self) -> Result<[u8; NONCE_LEN], NonceError> {
        if self.counter == u64::MAX {
            return Err(NonceError::Exhausted);
        }
        let nonce = compose(self.salt, self.counter);
        self.counter += 1;
        Ok(nonce)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_layout_is_salt_then_le_counter() {
        let nonce = compose([1, 2, 3, 4], 0x0807_0605_0403_0201);
        assert_eq!(nonce, [1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn counter_advances_and_never_repeats_within_a_session() {
        let mut seq = NonceSequence::new([9, 9, 9, 9]);
        let a = seq.next().unwrap();
        let b = seq.next().unwrap();
        let c = seq.next().unwrap();
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_eq!(a, compose([9, 9, 9, 9], 0));
        assert_eq!(c, compose([9, 9, 9, 9], 2));
    }

    #[test]
    fn counter_refuses_to_wrap() {
        let mut seq = NonceSequence::new([0, 0, 0, 0]);
        seq.counter = u64::MAX - 1;
        assert!(seq.next().is_ok());
        assert_eq!(seq.next(), Err(NonceError::Exhausted));
        assert_eq!(seq.next(), Err(NonceError::Exhausted));
    }
}
