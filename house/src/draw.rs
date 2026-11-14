//! The luck of a house round: draws from the chain's seed of one view, and nothing else
//! (`docs/build/HOUSE-MODE.md`, section 1; `docs/build/HOUSE-API.md`, "The draw").
//!
//! The `i`-th draw of a round from a seed is uniform on `[0, n)`, exactly: a 128-bit word is
//! taken from `keccak256(DOMAIN || seed || round || i || j)` (the round as 8 bytes and `i` and
//! `j` as 4, big-endian; the word is the hash's first 16 bytes, big-endian), and it is accepted
//! if it is below the largest multiple of `n` that fits, else `j` counts up and another is taken.
//! Accepted, the draw is the word modulo `n`.

use mine_core::{keccak256, Hash};

/// The name every draw's hash begins with.
pub const DOMAIN: &[u8] = b"draupnir/house/draw/v1";

/// The index of the draw that gives bet `b`'s last unit (`frac::pay`): far above any game's own
/// draws, which count from zero.
pub const UNIT: u32 = 1_000;

/// The `j`-th 128-bit word of draw `i` of a round from `seed`.
pub fn word(seed: &Hash, round: u64, i: u32, j: u32) -> u128 {
    let mut data = Vec::with_capacity(DOMAIN.len() + 48);
    data.extend_from_slice(DOMAIN);
    data.extend_from_slice(seed);
    data.extend_from_slice(&round.to_be_bytes());
    data.extend_from_slice(&i.to_be_bytes());
    data.extend_from_slice(&j.to_be_bytes());
    let h = keccak256(&data);
    let mut w = [0u8; 16];
    w.copy_from_slice(&h[..16]);
    u128::from_be_bytes(w)
}

/// Draw `i` of a round from `seed`: uniform on `[0, n)`, exactly. `n` must be above zero.
pub fn int(seed: &Hash, round: u64, i: u32, n: u128) -> u128 {
    assert!(n > 0, "a draw needs at least one value");
    // The largest multiple of n that is at most 2^128 - 1; words at or above it are drawn again.
    let zone = (u128::MAX / n) * n;
    let mut j = 0u32;
    loop {
        let w = word(seed, round, i, j);
        if w < zone {
            return w % n;
        }
        j += 1;
    }
}
