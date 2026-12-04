//! Ephemeral-secret source for the session handshake (client side).
//!
//! On the headset (Linux) randomness comes straight from the kernel CSPRNG via
//! `getrandom(2)` through the `libc` crate this crate already uses on that
//! target. `libc` is a Linux-only dependency, so test builds on Windows use
//! the Windows system CSPRNG (`BCryptGenRandom`) instead — the real OS
//! generator on each platform, never a weak or time-based fallback. A startup
//! health check refuses to proceed if the RNG returns all-zero or repeated
//! output.

use framedesktop_protocol::rng_health::{self, RngFault};

/// Fills `buf` from the Linux kernel CSPRNG. Returns false if the syscall did
/// not return the full buffer, in which case `buf` is left as passed in.
#[cfg(target_os = "linux")]
pub fn os_random(buf: &mut [u8]) -> bool {
    let got = unsafe { libc::getrandom(buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };
    got == buf.len() as isize
}

/// Fills `buf` from the Windows system CSPRNG (test builds on Windows, where
/// `libc` is not a dependency). Returns false if the call did not succeed.
#[cfg(not(target_os = "linux"))]
pub fn os_random(buf: &mut [u8]) -> bool {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(h_algorithm: *mut core::ffi::c_void, pb_buffer: *mut u8, cb_buffer: u32, dw_flags: u32) -> i32;
    }
    let status = unsafe {
        BCryptGenRandom(core::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    status == 0
}

/// Draws three samples at startup and rejects an all-zero or repeating RNG.
/// Must pass before the first handshake. A failed draw leaves zeros, which is
/// caught as `AllZero`.
pub fn startup_health_check() -> Result<(), RngFault> {
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];
    let mut c = [0u8; 32];
    os_random(&mut a);
    os_random(&mut b);
    os_random(&mut c);
    rng_health::healthy(&[a, b, c])
}

/// One 32-byte ephemeral secret from the kernel CSPRNG.
#[cfg(test)]
pub fn ephemeral_secret() -> [u8; 32] {
    let mut secret = [0u8; 32];
    os_random(&mut secret);
    secret
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn os_rng_passes_startup_health_check() {
        assert_eq!(startup_health_check(), Ok(()));
    }

    #[test]
    fn ten_thousand_ephemeral_secrets_are_unique() {
        let mut seen: HashSet<[u8; 32]> = HashSet::with_capacity(10_000);
        for _ in 0..10_000 {
            assert!(seen.insert(ephemeral_secret()), "OS RNG repeated a 32-byte secret");
        }
    }
}
