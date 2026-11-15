//! Limbo, the Adit's Reach (`docs/design/CASINO-GAMES.md`, entry 20; `docs/build/par/reach.md`): a
//! round of one draw. A bridge of light runs out from a lighthouse and stops at a reach `R`; every
//! island at or below `R` is reached. A bet names an island, a multiple `m` from ×1.01 to ×1,000,
//! and pays `m` times its stake if the bridge reaches it.
//!
//! - **The law.** The reach is counted in hundredths, from 98 (×0.98) to [`TOP`] (×1,000, which
//!   stands for "×1,000 or beyond"), and `P(R >= x) = 98 / x` for every hundredth `x` in that
//!   range. An island at `M` hundredths (`m = M / 100`) is reached with chance `98 / M = 0.98 / m`,
//!   and a stake on it returns `m` times itself: `0.98` of the stake in expectation, whatever the
//!   island. So `C = 2%` of every stake, exactly, credited at acceptance.
//! - **The draw**, exact and from the step's own seed: first whether the bridge reaches the top,
//!   with chance `98 / TOP` (`Draws::int(TOP) < 98`); if not, a search by halves over
//!   `[98, TOP)`. With the reach known to lie in `[lo, hi)`, it lies in `[mid, hi)` with chance
//!   `(98/mid - 98/hi) / (98/lo - 98/hi) = lo (hi - mid) / (mid (hi - lo))`, drawn as
//!   `Draws::int(mid (hi - lo)) < lo (hi - mid)`. Seventeen draws at most; every chance is a whole
//!   fraction, so the law above holds exactly (`tests/par_reach.rs` checks every branch).
//! - **The islands**: [`ISLANDS`], 355 multiples from ×1.01 to ×1,000, each a bet whose `kind` is
//!   its multiple in hundredths (`101` is ×1.01, `100000` is ×1,000). A book may hold several.
//! - **The outcome** a record keeps: the reach in hundredths, four bytes, big-endian.

use crate::draw::Draws;
use crate::games::{Bet, REACH};
use crate::rules::{Entry, Game};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The farthest reach, in hundredths: ×1,000, the house's top return. A bridge at it has reached
/// every island.
pub const TOP: u32 = 100_000;

/// The nearest reach, in hundredths: ×0.98, `1 - e`. A bridge always reaches at least this far.
pub const FLOOR: u32 = 98;

/// The house's edge on every stake, exactly.
pub const EDGE: Frac = Frac { num: 2, den: 100 };

/// The islands a bet may name, in hundredths, nearest first: every hundredth to ×2, then ever
/// wider steps out to ×1,000.
pub static ISLANDS: std::sync::LazyLock<Vec<u32>> = std::sync::LazyLock::new(|| {
    const RUNS: [(u32, u32, u32); 9] = [
        (101, 200, 1),
        (205, 500, 5),
        (510, 1_000, 10),
        (1_050, 2_000, 50),
        (2_100, 5_000, 100),
        (5_200, 10_000, 200),
        (10_500, 20_000, 500),
        (21_000, 50_000, 1_000),
        (52_500, 100_000, 2_500),
    ];
    RUNS.iter()
        .flat_map(|&(a, b, s)| (a..=b).step_by(s as usize))
        .collect()
});

/// Whether `m` hundredths is an island a bet may name.
pub fn is_island(m: u64) -> bool {
    u32::try_from(m).is_ok_and(|m| ISLANDS.binary_search(&m).is_ok())
}

/// The reach an outcome's bytes name, if it is one this game draws.
pub fn reach_of(outcome: &[u8]) -> Option<u32> {
    let b: [u8; 4] = outcome.try_into().ok()?;
    Some(u32::from_be_bytes(b)).filter(|r| (FLOOR..=TOP).contains(r))
}

/// The reach drawn from a step's draws: exactly `P(R >= x) = 98 / x` for `x` in `[98, TOP]`.
pub fn draw_reach(draws: &mut Draws) -> u32 {
    if draws.int(u128::from(TOP)) < u128::from(FLOOR) {
        return TOP;
    }
    let (mut lo, mut hi) = (u128::from(FLOOR), u128::from(TOP));
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if draws.int(mid * (hi - lo)) < lo * (hi - mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo as u32
}

/// The game.
pub struct Reach;

impl Game for Reach {
    fn id(&self) -> GameId {
        REACH
    }

    fn name(&self) -> &'static str {
        "limbo"
    }

    fn catalogue(&self) -> Vec<Entry> {
        ISLANDS
            .iter()
            .map(|&m| {
                let h = u128::from(m);
                let (p, q) = reduce(h - 100, 100);
                Entry {
                    kind: u64::from(m),
                    label: format!("Reach ×{}.{:02}", h / 100, h % 100),
                    mnemonic: format!("x{m}"),
                    wager: "reach",
                    pays: (h - 100).div_ceil(100),
                    ratio: Some((p, q)),
                    half_on_tie: false,
                    edge: EDGE,
                    removable: false,
                }
            })
            .collect()
    }

    /// The bridge stopping just short of the first island, and at each island: what a book's
    /// return can depend on.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        std::iter::once(FLOOR)
            .chain(ISLANDS.iter().copied())
            .map(|r| r.to_be_bytes().to_vec())
            .collect()
    }

    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        draw_reach(draws).to_be_bytes().to_vec()
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let reach = u64::from(reach_of(outcome)?);
        bets.iter()
            .map(|b| {
                if !is_island(b.kind) {
                    return None;
                }
                let back = b.amount.checked_mul(u128::from(b.kind))? / 100;
                Some(if reach >= b.kind { back } else { 0 })
            })
            .collect()
    }
}

fn reduce(a: u128, b: u128) -> (u128, u128) {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    (a / x, b / x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_islands_climb_from_1_01_to_1000() {
        assert_eq!(ISLANDS.len(), 355);
        assert_eq!(ISLANDS[0], 101);
        assert_eq!(*ISLANDS.last().unwrap(), TOP);
        assert!(ISLANDS.windows(2).all(|w| w[1] > w[0]));
        assert!(is_island(250) && !is_island(251) && !is_island(100) && !is_island(u64::MAX));
    }

    #[test]
    fn a_bet_is_paid_its_multiple_when_the_bridge_reaches_its_island() {
        let one = 10u128.pow(18);
        let g = Reach;
        let bets = [
            Bet {
                kind: 200,
                amount: one,
            },
            Bet {
                kind: 101,
                amount: one / 10,
            },
        ];
        let at = |r: u32| r.to_be_bytes().to_vec();
        assert_eq!(
            g.settle(&bets, &at(199)),
            Some(vec![0, one / 10 * 101 / 100])
        );
        assert_eq!(
            g.settle(&bets, &at(200)),
            Some(vec![2 * one, one / 10 * 101 / 100])
        );
        assert_eq!(g.settle(&bets, &at(FLOOR)), Some(vec![0, 0]));
        assert_eq!(g.settle(&bets, &at(97)), None);
        assert_eq!(g.settle(&bets, &at(TOP + 1)), None);
        assert_eq!(
            g.settle(
                &[Bet {
                    kind: 201,
                    amount: one
                }],
                &at(TOP)
            ),
            None,
            "×2.01 is no island"
        );
    }
}
