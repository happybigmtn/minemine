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

/// The name a look's hash begins with: a draw that moves no money (how far a light overshoots,
/// where a wheel's band stops within its multiple's cells), apart from every paying draw
/// (`docs/design/MECHANICS.md` 2.3, rule 1). The same seed, another domain, so no look can tell
/// anything about the outcome, the strike or the book.
pub const LOOKS: &[u8] = b"draupnir/house/look/v1";

/// The step number a round's lightning is drawn under: apart from every step its game draws, and
/// from the jackpot's (`state::JACKPOT_STEP`, `u32::MAX`). Table `t` of the game's tempers takes
/// draw `2t` (struck or not) and `2t + 1` (which multiple).
pub const STRIKE_STEP: u32 = u32::MAX - 1;

/// The `j`-th 128-bit word of draw `i` of step `step` of a round from `seed`.
pub fn word(seed: &Hash, round: u64, step: u32, i: u32, j: u32) -> u128 {
    word_in(DOMAIN, seed, round, step, i, j)
}

fn word_in(domain: &[u8], seed: &Hash, round: u64, step: u32, i: u32, j: u32) -> u128 {
    let mut data = Vec::with_capacity(domain.len() + 52);
    data.extend_from_slice(domain);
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
    int_in(DOMAIN, seed, round, step, i, n)
}

fn int_in(domain: &[u8], seed: &Hash, round: u64, step: u32, i: u32, n: u128) -> u128 {
    assert!(n > 0, "a draw needs at least one value");
    // The largest multiple of n that is at most 2^128 - 1; words at or above it are drawn again.
    let zone = (u128::MAX / n) * n;
    let mut j = 0u32;
    loop {
        let w = word_in(domain, seed, round, step, i, j);
        if w < zone {
            return w % n;
        }
        j += 1;
    }
}

/// The card at position `x` of an ordered shoe: rank `x mod 13 + 1`, suit `(x div 13) mod 4`.
pub fn card_at(x: u32) -> Card {
    Card {
        rank: (x % 13) as u8 + 1,
        suit: ((x / 13) % 4) as u8,
    }
}

/// The multiple table `t` of a game's tempers strikes a round with, from the round's first seed:
/// 1 if it is not struck. Drawn apart from every draw of the outcome (`STRIKE_STEP`), whatever
/// the book: draw `2t` is uniform on `[0, den)` and strikes below `num`; then draw `2t + 1`,
/// uniform on `[0, the weights' sum)`, picks the multiple whose run of weights it falls in, in
/// the table's order. Anyone holding the seed works it out again.
pub fn strike(seed: &Hash, round: u64, t: u32, table: &crate::rules::Lightning) -> u32 {
    let (q, d) = table.chance;
    if int(seed, round, STRIKE_STEP, 2 * t, u128::from(d.max(1))) >= u128::from(q) {
        return 1;
    }
    let mut x = int(
        seed,
        round,
        STRIKE_STEP,
        2 * t + 1,
        u128::from(table.weight().max(1)),
    );
    for (m, w) in table.multiples {
        if x < u128::from(*w) {
            return *m;
        }
        x -= u128::from(*w);
    }
    1
}

/// Every table's strike for a round of a game: one multiple per table of its tempers, in order;
/// empty for a game with none.
pub fn strikes(seed: &Hash, round: u64, tempers: &[crate::rules::Lightning]) -> Vec<u32> {
    tempers
        .iter()
        .enumerate()
        .map(|(t, l)| strike(seed, round, t as u32, l))
        .collect()
}

/// The draws of one step of one round, in order: what a game's rules call.
#[derive(Clone, Debug)]
pub struct Draws {
    domain: &'static [u8],
    seed: Hash,
    round: u64,
    step: u32,
    next: u32,
    strikes: Vec<u32>,
}

impl Draws {
    /// The draws of step `step` of round `round` from the step's seed.
    pub fn new(seed: Hash, round: u64, step: u32) -> Draws {
        Draws {
            domain: DOMAIN,
            seed,
            round,
            step,
            next: 0,
            strikes: Vec::new(),
        }
    }

    /// The looks of step `step` of round `round` from the step's seed: draws that move no money,
    /// for what the page shows around a result (`LOOKS`). They are taken from the same seed after
    /// the step is drawn, in another domain, so they are independent of the outcome, the strike
    /// and the book, and the page works them out again from the proven seed.
    pub fn looks(seed: Hash, round: u64, step: u32) -> Draws {
        Draws {
            domain: LOOKS,
            seed,
            round,
            step,
            next: 0,
            strikes: Vec::new(),
        }
    }

    /// The same draws, carrying the round's strikes (one multiple per table of the game's
    /// tempers, drawn at its first step): what a round of many steps reads to show or price what a
    /// strike makes of a later choice. The house layer applies the strike to the returns itself.
    pub fn with_strikes(mut self, strikes: &[u32]) -> Draws {
        self.strikes = strikes.to_vec();
        self
    }

    /// The round's strikes: one multiple per table of the game's tempers (1 for a table that did
    /// not strike), or empty for a round with no lightning.
    pub fn strikes(&self) -> &[u32] {
        &self.strikes
    }

    /// The next draw, uniform on `[0, n)`. `n` must be above zero.
    pub fn int(&mut self, n: u128) -> u128 {
        let i = self.next;
        self.next += 1;
        int_in(self.domain, &self.seed, self.round, self.step, i, n)
    }

    /// The next card of a fresh shoe of `decks` decks, dealt after the positions in `shown`
    /// (the cards the round has already shown, from earlier steps or this one): uniform over the
    /// positions not yet dealt. The new position is added to `shown`, and its card returned.
    /// Positions are u32: a shoe of `52 * decks` cards always fits (`decks` is u16).
    pub fn card(&mut self, decks: u16, shown: &mut Vec<u32>) -> Card {
        let size = 52 * u128::from(decks);
        assert!(shown.len() < size as usize, "the shoe is not empty");
        // Below `size`, which is at most 52 * u16::MAX: the cast cannot wrap.
        let mut x = self.int(size - shown.len() as u128) as u32;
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
