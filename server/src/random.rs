//! Tiny dependency-free randomness for mock challenges.
//!
//! The mocks only need a few unpredictable bytes per connection, so a
//! SplitMix64 stream seeded from the clock and the process id is plenty --
//! and it keeps the binaries free of a crypto-RNG dependency.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    // Mix the three sources so two processes started together differ.
    splitmix64(nanos ^ (pid << 32) ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

fn splitmix64(mut state: u64) -> u64 {
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `count` pseudo-random bytes.
pub fn bytes(count: usize) -> Vec<u8> {
    let mut state = seed();
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        state = splitmix64(state);
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(count);
    out
}

/// A 4-byte challenge, the shape the client XORs credentials with.
pub fn challenge() -> [u8; 4] {
    let buf = bytes(4);
    buf.try_into().expect("bytes(4) returns four bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_the_requested_length() {
        assert_eq!(bytes(0).len(), 0);
        assert_eq!(bytes(7).len(), 7);
        assert_eq!(challenge().len(), 4);
    }

    #[test]
    fn consecutive_calls_differ() {
        assert_ne!(bytes(8), bytes(8));
    }
}
