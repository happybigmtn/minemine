//! The draw interface: the only source of luck any game's rules may use (`docs/build/HOUSE-API.md`,
//! "The draw").
//!
//! A game's rules never hold randomness of their own and never store an outcome before it is
//! shown. Each step of a round is drawn when its seed arrives, from that seed alone: the chain's
//! seed of the view after the block that made the step's call, unknown when the call landed. The
//! rules take a [`Draws`] for the step and pull exactly what the step reveals, so that no future
//! outcome ever sits in readable state; a later step that needs more cards deals them from the
//! same fresh shoe, conditional on the cards already shown.
//!
//! The `i`-th draw of step `s` of round `r` from a seed is uniform on `[0, n)`, exactly: a 128-bit
//! word is taken from `keccak256(DOMAIN || seed || r || s || i || j)` (the round as 8 bytes, `s`,
//! `i` and `j` as 4, big-endian; the word is the hash's first 16 bytes, big-endian), and it is
//! accepted if it is below the largest multiple of `n` that fits, else `j` counts up and another
//! is taken. Accepted, the draw is the word modulo `n`.

use mine_core::{keccak256, Hash};
use mine_edge_rules::card::Card;

/// The name every draw's hash begins with.
pub const DOMAIN: &[u8] = b"draupnir/house/draw/v2";

/// The `j`-th 128-bit word of draw `i` of step `step` of a round from `seed`.
pub fn word(seed: &Hash, round: u64, step: u32, i: u32, j: u32) -> u128 {
    let mut data = Vec::with_capacity(DOMAIN.len() + 52);
    data.extend_from_slice(DOMAIN);
    data.extend_from_slice(seed);
    data.extend_from_slice(&round.to_be_bytes());
    data.extend_from_slice(&step.to_be_bytes());
    data.extend_from_slice(&i.to_be_bytes());
    data.extend_from_slice(&j.to_be_bytes());
    let h = keccak256(&data);
    let mut w = [0u8; 16];
    w.copy_from_slice(&h[..16]);
    u128::from_be_bytes(w)
}

/// Draw `i` of step `step` of a round from `seed`: uniform on `[0, n)`, exactly. `n` must be
/// above zero.
pub fn int(seed: &Hash, round: u64, step: u32, i: u32, n: u128) -> u128 {
    assert!(n > 0, "a draw needs at least one value");
    // The largest multiple of n that is at most 2^128 - 1; words at or above it are drawn again.
    let zone = (u128::MAX / n) * n;
    let mut j = 0u32;
    loop {
        let w = word(seed, round, step, i, j);
        if w < zone {
            return w % n;
        }
        j += 1;
    }
}

/// The card at position `x` of an ordered shoe: rank `x mod 13 + 1`, suit `(x div 13) mod 4`.
pub fn card_at(x: u16) -> Card {
    Card {
        rank: (x % 13) as u8 + 1,
        suit: ((x / 13) % 4) as u8,
    }
}

/// The draws of one step of one round, in order: what a game's rules call.
#[derive(Clone, Debug)]
pub struct Draws {
    seed: Hash,
    round: u64,
    step: u32,
    next: u32,
}

impl Draws {
    /// The draws of step `step` of round `round` from the step's seed.
    pub fn new(seed: Hash, round: u64, step: u32) -> Draws {
        Draws {
            seed,
            round,
            step,
            next: 0,
        }
    }

    /// The next draw, uniform on `[0, n)`. `n` must be above zero.
    pub fn int(&mut self, n: u128) -> u128 {
        let i = self.next;
        self.next += 1;
        int(&self.seed, self.round, self.step, i, n)
    }

    /// The next card of a fresh shoe of `decks` decks, dealt after the positions in `shown`
    /// (the cards the round has already shown, from earlier steps or this one): uniform over the
    /// positions not yet dealt. The new position is added to `shown`, and its card returned.
    pub fn card(&mut self, decks: u16, shown: &mut Vec<u16>) -> Card {
        let size = 52 * u128::from(decks);
        assert!(shown.len() < size as usize, "the shoe is not empty");
        let mut x = self.int(size - shown.len() as u128) as u16;
        // The x-th free position: step over every dealt one at or below it, smallest first.
        let mut dealt = shown.clone();
        dealt.sort_unstable();
        for t in dealt {
            if t <= x {
                x += 1;
            }
        }
        shown.push(x);
        card_at(x)
    }
}
