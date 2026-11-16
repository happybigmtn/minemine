//! American Roulette, 38 pockets (G2), the Adit's Spire: a round of one draw, the engine's
//! targets and payouts (`mine-edge-rules`), and Spire's own kindled windows (MECHANICS 3.1;
//! `docs/build/par/spire.md`). The worked example of a single-draw game in
//! `docs/build/HOUSE-API.md`.
//!
//! **Kindled windows.** Beside the engine's 159 targets, which keep their ids, pays and C, a book
//! may hold KINDLED n for any of the 38 windows: kind [`KINDLED`] + n, n the pocket's index (37 is
//! 00). Each round that holds one kindles three distinct windows, each with a multiple from
//! [`MULTIPLES`] (×50 in 12 of 20, ×100 in 5, ×200 in 2, ×500 in 1). KINDLED n returns
//! [`PLAIN`] (×30.5, the stake included) when the pocket is n and n is not kindled, the window's
//! multiple when the pocket is n and n is kindled, and nothing otherwise. C = 153/2888.
//!
//! **The draw.** The pocket is draw 0 on 38, as it always was, so a seed gives the same pocket
//! whatever the book holds. A book holding a KINDLED bet then draws its three windows (draws 1 to
//! 3: on 38, 37 and 36, each picking among the windows not yet kindled, in index order) and
//! their multiples (draws 4 to 6, on 20 each, in table order). A book without one draws nothing
//! more, and its outcome is the one byte it always was.
//!
//! **The outcome.** One byte, the pocket, for a book with no KINDLED bet. Ten bytes for a book
//! with one: the pocket, then each kindled window in the order drawn as its index and its
//! multiple, two bytes big-endian (`[pocket, w1, m1hi, m1lo, w2, m2hi, m2lo, w3, m3hi, m3lo]`).
//! [`kindled`] reads either.

use crate::draw::Draws;
use crate::games::{Bet, ROULETTE};
use crate::rules::{Entry, Game, Step};
use mine_edge_rules::american_roulette::{Bet as Target, Pocket, Round as Spin};
use mine_edge_rules::law::{self, Frac, Law, Net};
use mine_kernel::GameId;
use std::sync::OnceLock;

/// The engine's 159 targets, in its order: a bet's id is its place.
pub fn roster() -> &'static [Target] {
    static ROSTER: OnceLock<Vec<Target>> = OnceLock::new();
    ROSTER.get_or_init(Target::roster)
}

/// The target a bet id names, if any.
pub fn target(kind: u64) -> Option<Target> {
    roster().get(usize::try_from(kind).ok()?).copied()
}

/// The first KINDLED kind: KINDLED n is `KINDLED + n`, for the pocket of index n (0 to 36, 37
/// for 00). Apart from the engine's ids (0 to 158), which keep their places.
pub const KINDLED: u64 = 200;

/// How many windows a round kindles.
pub const KINDLINGS: usize = 3;

/// The kindling table: each multiple a kindled window may carry and its weight in
/// [`MULTIPLE_WEIGHT`], in draw order. Its mean is exactly 100.
pub const MULTIPLES: [(u16, u32); 4] = [(50, 12), (100, 5), (200, 2), (500, 1)];

/// The sum of the kindling table's weights.
pub const MULTIPLE_WEIGHT: u32 = 20;

/// What a KINDLED bet returns, the stake included, when its window is the pocket but was not
/// kindled: 61/2 of the stake (×30.5, 59 to 2). Every stake is a whole number of hundredths of a
/// MINE (`games::QUANTUM`, an even number of units), so the half is exact.
pub const PLAIN: (u128, u128) = (61, 2);

/// The par-sheet row of every KINDLED bet.
pub const KINDLED_WAGER: &str = "spire.kindled";

/// A KINDLED bet's expected cost per unit, exactly: `1 − (35 × 61/2 + 3 × 100) / 38²`.
pub const KINDLED_EDGE: Frac = Frac {
    num: 153,
    den: 2888,
};

/// The length of an outcome that carries its kindled windows.
pub const KINDLED_OUTCOME: usize = 1 + 3 * KINDLINGS;

/// A KINDLED bet's law: each net per unit and its exact chance (`view::entry`'s `law`, for the
/// page to show and stage).
pub static KINDLED_LAW: Law = Law {
    wager: KINDLED_WAGER,
    edge: KINDLED_EDGE,
    max_profit: 499,
    outcomes: &[
        // The pocket is the window, not kindled: 1/38 × 35/38.
        (Frac { num: 35, den: 1444 }, Net { num: 59, den: 2 }),
        // The pocket is the window, kindled, at each multiple: 1/38 × 3/38 × weight/20.
        (Frac { num: 9, den: 7220 }, Net { num: 49, den: 1 }),
        (Frac { num: 3, den: 5776 }, Net { num: 99, den: 1 }),
        (Frac { num: 3, den: 14440 }, Net { num: 199, den: 1 }),
        (Frac { num: 3, den: 28880 }, Net { num: 499, den: 1 }),
        // Any other pocket.
        (Frac { num: 37, den: 38 }, Net { num: -1, den: 1 }),
    ],
};

/// A Spire bet's law by its par-sheet row: the KINDLED bets' (the engine's targets have theirs in
/// `mine_edge_rules::law`).
pub fn law(wager: &str) -> Option<&'static Law> {
    (wager == KINDLED_WAGER).then_some(&KINDLED_LAW)
}

/// The window a KINDLED kind names, as a pocket index, if it is one.
pub fn kindled_window(kind: u64) -> Option<u8> {
    let n = kind.checked_sub(KINDLED)?;
    (n < 38).then_some(n as u8)
}

/// The three windows that draws `a` on 38, `b` on 37 and `c` on 36 kindle: `a`, then the `b`-th
/// window not yet kindled, then the `c`-th, counting in index order. A bijection from the
/// 38 × 37 × 36 draws onto the ordered triples of distinct windows. `None` for a draw out of its
/// range.
pub fn windows(a: u128, b: u128, c: u128) -> Option<[u8; KINDLINGS]> {
    if a >= 38 || b >= 37 || c >= 36 {
        return None;
    }
    let mut left: Vec<u8> = (0..38).collect();
    let mut out = [0u8; KINDLINGS];
    for (slot, d) in [a, b, c].into_iter().enumerate() {
        out[slot] = left.remove(d as usize);
    }
    Some(out)
}

/// The multiple a draw on [`MULTIPLE_WEIGHT`] picks: the one whose run of weights, in table
/// order, it falls in. `None` for a draw out of range.
pub fn multiple(d: u128) -> Option<u16> {
    let mut at = 0u128;
    for (m, w) in MULTIPLES {
        at += u128::from(w);
        if d < at {
            return Some(m);
        }
    }
    None
}

/// A round's kindling, drawn after its pocket: three distinct windows, then each one's multiple.
pub fn kindle(draws: &mut Draws) -> [(u8, u16); KINDLINGS] {
    let (a, b, c) = (draws.int(38), draws.int(37), draws.int(36));
    let w = windows(a, b, c).expect("each draw is in its range");
    let mut out = [(0u8, 0u16); KINDLINGS];
    for (slot, window) in w.into_iter().enumerate() {
        let m = multiple(draws.int(u128::from(MULTIPLE_WEIGHT))).expect("a draw on the weight");
        out[slot] = (window, m);
    }
    out
}

/// An outcome with its kindled windows, as a record carries it.
pub fn outcome_of(pocket: u8, kindling: &[(u8, u16); KINDLINGS]) -> Vec<u8> {
    let mut o = Vec::with_capacity(KINDLED_OUTCOME);
    o.push(pocket);
    for (w, m) in kindling {
        o.push(*w);
        o.extend_from_slice(&m.to_be_bytes());
    }
    o
}

/// A round's kindled windows, each with its multiple, in the order drawn.
pub type Kindling = [(u8, u16); KINDLINGS];

/// An outcome read back: the pocket and, for a round that kindled, its windows with their
/// multiples in the order drawn. `None` for bytes no Spire round draws: a pocket or window past
/// 00, two windows alike, a multiple not in the table, or a length other than 1 or 10.
pub fn kindled(outcome: &[u8]) -> Option<(u8, Option<Kindling>)> {
    let (&pocket, rest) = outcome.split_first()?;
    if pocket >= 38 {
        return None;
    }
    if rest.is_empty() {
        return Some((pocket, None));
    }
    if rest.len() != 3 * KINDLINGS {
        return None;
    }
    let mut out = [(0u8, 0u16); KINDLINGS];
    for (slot, c) in rest.chunks_exact(3).enumerate() {
        let (w, m) = (c[0], u16::from_be_bytes([c[1], c[2]]));
        if w >= 38 || out[..slot].iter().any(|(x, _)| *x == w) {
            return None;
        }
        if !MULTIPLES.iter().any(|(x, _)| *x == m) {
            return None;
        }
        out[slot] = (w, m);
    }
    Some((pocket, Some(out)))
}

/// The game.
pub struct Roulette;

impl Game for Roulette {
    fn id(&self) -> GameId {
        ROULETTE
    }

    fn name(&self) -> &'static str {
        "roulette"
    }

    fn catalogue(&self) -> Vec<Entry> {
        let classic = roster().iter().enumerate().map(|(i, b)| {
            let l = law::law(law::roulette_wager(*b)).expect("every vendored target has a law");
            Entry {
                kind: i as u64,
                label: b.label(),
                mnemonic: b.mnemonic(),
                wager: l.wager,
                pays: u128::from(b.profit_ratio()),
                ratio: None,
                half_on_tie: false,
                edge: l.edge,
                removable: false,
            }
        });
        let kindled = (0u8..38).map(|n| {
            let p = Pocket::from_index(n);
            Entry {
                kind: KINDLED + u64::from(n),
                label: format!("Kindled {}", p.label()),
                mnemonic: format!("k{}", p.label()),
                wager: KINDLED_WAGER,
                // Its best win: the window kindled at ×500.
                pays: u128::from(MULTIPLES[MULTIPLES.len() - 1].0) - 1,
                ratio: None,
                half_on_tie: false,
                edge: KINDLED_EDGE,
                removable: false,
            }
        });
        classic.chain(kindled).collect()
    }

    /// The 38 pockets with nothing kindled: index 0 to 36, then 37 for 00. Then, for a book with
    /// KINDLED bets, each pocket kindled at each multiple (with two other windows beside it at
    /// ×50): what a KINDLED bet's return depends on is only whether its window is the pocket,
    /// and if so whether it is kindled and at what.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        let mut all: Vec<Vec<u8>> = (0..38).map(|i| vec![i]).collect();
        for p in 0u8..38 {
            for (m, _) in MULTIPLES {
                let other = |d: u8| ((p + d) % 38, MULTIPLES[0].0);
                all.push(outcome_of(p, &[(p, m), other(1), other(2)]));
            }
        }
        all
    }

    /// The pocket: draw 0 on 38.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(38) as u8]
    }

    /// The pocket, then, for a book that holds a KINDLED bet, the round's kindling.
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let pocket = self.draw(draws);
        let outcome = if bets.iter().any(|b| kindled_window(b.kind).is_some()) {
            outcome_of(pocket[0], &kindle(draws))
        } else {
            pocket
        };
        let returns = self.settle(bets, &outcome)?;
        Some(Step::Done { outcome, returns })
    }

    /// The engine's return for each of its targets, on the pocket; a KINDLED bet's by its
    /// window's kindling. On a one-byte outcome (nothing kindled, as a screen asks to light a
    /// bet's pockets) a KINDLED bet on the pocket returns ×30.5.
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (p, kindling) = kindled(outcome)?;
        let spin = Spin {
            number: Pocket::from_index(p),
        };
        bets.iter()
            .map(|b| {
                if let Some(n) = kindled_window(b.kind) {
                    if n != p {
                        return Some(0);
                    }
                    return match kindling.iter().flatten().find(|(w, _)| *w == n) {
                        Some((_, m)) => b.amount.checked_mul(u128::from(*m)),
                        None => Some(b.amount.checked_mul(PLAIN.0)? / PLAIN.1),
                    };
                }
                b.amount
                    .checked_mul(u128::from(spin.return_multiple(target(b.kind)?)))
            })
            .collect()
    }
}
