//! Dice, the Adit's Vane (`docs/design/CASINO-GAMES.md`, entry 5; `docs/build/par/vane.md`): a
//! round of one draw. A dial of 100 marks, 0 to 99; the vane comes to rest on one of them, drawn
//! uniformly (`Draws::int(100)`). The player sets a line on the dial and takes a side of it:
//!
//! - **UNDER t** (bet id `t`, 1 to [`MOST`]): wins when the vane rests below the line, on 0 to
//!   `t - 1`: `t` marks of 100.
//! - **OVER t** (bet id `100 + t`, `99 - MOST` to 98): wins when it rests above the line, on
//!   `t + 1` to 99: `99 - t` marks of 100.
//!
//! The mechanics are bitino's `dice` (a roll of 0 to 99 under or over a target); the payouts are
//! ours. A side of `n` marks (a chance of `n / 100`) returns `x_n` hundredths of its stake,
//! `x_n = ⌊9800 / n⌋`: 0.98 / p to the hundredth, rounded down, so the figure on the dial is the
//! exact return. C per unit is `1 − n · x_n / 10,000`, exactly: 2% where 9,800 is a multiple of
//! `n`, and never more than 2.82% (`n = 86`). Every stake is a whole number of 0.01 MINE, so every
//! return is a whole number of units and nothing is rounded away.
//!
//! A side of 98 marks would return ×1.00, the stake and nothing more, so the widest side is
//! [`MOST`] marks (×1.01). The longest is one mark, ×98: no bet here is a long shot.

use crate::draw::Draws;
use crate::games::{Bet, VANE};
use crate::rules::{Entry, Game};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The marks on the dial: the vane rests on 0 to 99.
pub const MARKS: u128 = 100;

/// The widest side, in marks: 97 of 100 (×1.01).
pub const MOST: u64 = 97;

/// OVER t is bet id `OVER + t`.
pub const OVER: u64 = 100;

/// Which side a bet takes, and of which line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Below the line: the vane on 0 to `t - 1`.
    Under(u8),
    /// Above the line: the vane on `t + 1` to 99.
    Over(u8),
}

impl Side {
    /// The side a bet id names, if any.
    pub fn of(kind: u64) -> Option<Side> {
        match kind {
            1..=MOST => Some(Side::Under(kind as u8)),
            k if (OVER + 99 - MOST..=OVER + 98).contains(&k) => Some(Side::Over((k - OVER) as u8)),
            _ => None,
        }
    }

    /// Its bet id.
    pub fn kind(self) -> u64 {
        match self {
            Side::Under(t) => u64::from(t),
            Side::Over(t) => OVER + u64::from(t),
        }
    }

    /// How many of the 100 marks it wins on.
    pub fn marks(self) -> u128 {
        match self {
            Side::Under(t) => u128::from(t),
            Side::Over(t) => 99 - u128::from(t),
        }
    }

    /// Whether the vane at `r` wins it.
    pub fn wins(self, r: u8) -> bool {
        match self {
            Side::Under(t) => r < t,
            Side::Over(t) => r > t,
        }
    }
}

/// What a win returns, in hundredths of the stake, for a side of `n` marks: `⌊9800 / n⌋`.
pub fn hundredths(n: u128) -> u128 {
    9_800 / n
}

/// C per unit staked on a side of `n` marks, exactly, in lowest terms.
pub fn edge(n: u128) -> Frac {
    let num = 10_000 - n * hundredths(n);
    let g = gcd(num, 10_000);
    Frac {
        num: num / g,
        den: 10_000 / g,
    }
}

/// The game.
pub struct Vane;

impl Game for Vane {
    fn id(&self) -> GameId {
        VANE
    }

    fn name(&self) -> &'static str {
        "dice"
    }

    fn catalogue(&self) -> Vec<Entry> {
        let unders = (1..=MOST).map(|t| Side::Under(t as u8));
        let overs = (99 - MOST..=98).map(|t| Side::Over(t as u8));
        unders
            .chain(overs)
            .map(|s| {
                let n = s.marks();
                let h = hundredths(n);
                let (word, t) = match s {
                    Side::Under(t) => ("Under", t),
                    Side::Over(t) => ("Over", t),
                };
                let (p, q) = reduce(h - 100, 100);
                Entry {
                    kind: s.kind(),
                    label: format!("{word} {t} (×{}.{:02})", h / 100, h % 100),
                    mnemonic: format!("{}{t}", if word == "Under" { "u" } else { "o" }),
                    wager: "vane",
                    pays: (h - 100).div_ceil(100),
                    ratio: Some((p, q)),
                    half_on_tie: false,
                    edge: edge(n),
                    removable: false,
                }
            })
            .collect()
    }

    /// The 100 marks the vane can rest on.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        (0..MARKS as u8).map(|r| vec![r]).collect()
    }

    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(MARKS) as u8]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [r] = *outcome else {
            return None;
        };
        if u128::from(r) >= MARKS {
            return None;
        }
        bets.iter()
            .map(|b| {
                let s = Side::of(b.kind)?;
                if !s.wins(r) {
                    return Some(0);
                }
                // Every stake is a whole number of 0.01 MINE, so this divides exactly.
                b.amount.checked_mul(hundredths(s.marks())).map(|x| x / 100)
            })
            .collect()
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn reduce(a: u128, b: u128) -> (u128, u128) {
    let g = gcd(a, b).max(1);
    (a / g, b / g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_side_has_its_marks_and_a_c_from_two_to_under_three_percent() {
        let cat = Vane.catalogue();
        assert_eq!(cat.len(), 2 * MOST as usize);
        for e in &cat {
            let s = Side::of(e.kind).unwrap();
            assert_eq!(s.kind(), e.kind);
            let wins = (0..100u8).filter(|r| s.wins(*r)).count() as u128;
            assert_eq!(wins, s.marks());
            assert!(e.edge.num * 50 >= e.edge.den, "C at least 2%");
            assert!(e.edge.num * 100 < 3 * e.edge.den, "C under 3%");
        }
        assert_eq!(Side::of(0), None);
        assert_eq!(Side::of(98), None);
        assert_eq!(Side::of(101), None);
        assert_eq!(Side::of(199), None);
    }

    #[test]
    fn a_win_returns_its_hundredths_and_a_loss_nothing() {
        let one = 10u128.pow(18);
        let bets = [
            Bet {
                kind: 50,
                amount: one,
            },
            Bet {
                kind: OVER + 75,
                amount: one,
            },
        ];
        assert_eq!(Vane.settle(&bets, &[49]), Some(vec![one * 196 / 100, 0]));
        assert_eq!(Vane.settle(&bets, &[50]), Some(vec![0, 0]));
        assert_eq!(Vane.settle(&bets, &[76]), Some(vec![0, one * 408 / 100]));
        assert_eq!(Vane.settle(&bets, &[100]), None);
    }
}
