//! RNG sanity checks, independent of any particular RNG source.
//!
//! The handshake MUST refuse to run if the ephemeral-secret source returns
//! an all-zero sample or repeats a sample. These checks are pure so they can
//! be tested on any platform; the OS CSPRNG wiring lives in the host and
//! client crates.

use std::collections::HashSet;

#[derive(Debug, PartialEq, Eq)]
pub enum RngFault {
    /// A sample was all zero (a failed or stubbed RNG).
    AllZero,
    /// Two samples were identical (a stuck or non-random RNG).
    Repeated,
}

pub fn all_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| *b == 0)
}

/// Accepts a set of fresh 32-byte samples only if none is all-zero and all
/// are distinct. A failed OS draw leaves its buffer zeroed, so a dead RNG is
/// caught as `AllZero`.
pub fn healthy(samples: &[[u8; 32]]) -> Result<(), RngFault> {
    let mut seen: HashSet<[u8; 32]> = HashSet::with_capacity(samples.len());
    for sample in samples {
        if all_zero(sample) {
            return Err(RngFault::AllZero);
        }
        if !seen.insert(*sample) {
            return Err(RngFault::Repeated);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_zero_is_detected() {
        assert!(all_zero(&[0u8; 32]));
        assert!(!all_zero(&[0u8, 0, 1]));
    }

    #[test]
    fn healthy_rejects_all_zero_sample() {
        let samples = [[1u8; 32], [0u8; 32], [2u8; 32]];
        assert_eq!(healthy(&samples), Err(RngFault::AllZero));
    }

    #[test]
    fn healthy_rejects_repeated_sample() {
        let samples = [[1u8; 32], [2u8; 32], [1u8; 32]];
        assert_eq!(healthy(&samples), Err(RngFault::Repeated));
    }

    #[test]
    fn healthy_accepts_distinct_nonzero_samples() {
        let samples = [[1u8; 32], [2u8; 32], [3u8; 32]];
        assert_eq!(healthy(&samples), Ok(()));
    }

    #[test]
    fn ten_thousand_distinct_samples_pass_and_a_planted_duplicate_fails() {
        // A deterministic pseudo-random stream stands in for the OS RNG here;
        // the OS RNG itself is exercised by the host/client crates.
        let mut state = 0x243f_6a88_85a3_08d3u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut samples = Vec::with_capacity(10_000);
        for _ in 0..10_000 {
            let mut s = [0u8; 32];
            for chunk in s.chunks_mut(8) {
                chunk.copy_from_slice(&next().to_le_bytes());
            }
            samples.push(s);
        }
        assert_eq!(healthy(&samples), Ok(()));
        let first = samples[0];
        samples.push(first);
        assert_eq!(healthy(&samples), Err(RngFault::Repeated));
    }
}
