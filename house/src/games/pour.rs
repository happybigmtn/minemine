//! Sic Bo, the Adit's Pour (`docs/design/CASINO-GAMES.md`, entry 7; `docs/build/par/pour.md`): a
//! round of one draw. Three basins each fill to a level from 1 to 6 and pour into one measuring
//! column, whose total runs from 3 to 18. The mechanics are Sic Bo's (bitino's `sic_bo`: bets set,
//! then one roll of three dice); the paytable is ours, authored with a house edge on every bet and
//! proved by enumerating all 216 outcomes (`tests/par_pour.rs`).
//!
//! - **The bets** (bet id: what wins, what it pays):
//!   - 0 SMALL (total 4 to 10) and 1 BIG (11 to 17), 2 ODD and 3 EVEN totals: 1:1, every triple
//!     loses;
//!   - 4 to 17, the TOTAL of that number: 4 and 17 pay 67:1, 5 and 16 33:1, 6 and 15 20:1, 7 and
//!     14 13:1, 8 and 13 9:1, 9 and 12 7:1, 10 and 11 13:2. A total of 3 or of 18 is the triple of
//!     1s or of 6s (ids 41 and 46);
//!   - 21 to 26, ONE number `n` (id `20 + n`) showing: 1:1 on one basin, 2:1 on two, 10:1 on all
//!     three;
//!   - 31 to 36, a DOUBLE of `n` (id `30 + n`): at least two basins at `n`, 12:1;
//!   - 40 ANY TRIPLE: 34:1;
//!   - 41 to 46, the TRIPLE of `n` (id `40 + n`): 200:1.
//! - **The draw**: three levels, each `Draws::int(6) + 1`, in the order the basins pour.
//! - **The outcome** a record keeps: the three levels, one byte each, in pour order.

use crate::draw::Draws;
use crate::games::{Bet, POUR};
use crate::rules::{Entry, Game};
use mine_edge_rules::law::{Frac, Law, Net};
use mine_kernel::GameId;

/// The bet ids.
pub mod sb {
    /// A total of 4 to 10, no triple.
    pub const SMALL: u64 = 0;
    /// A total of 11 to 17, no triple.
    pub const BIG: u64 = 1;
    /// An odd total, no triple.
    pub const ODD: u64 = 2;
    /// An even total, no triple.
    pub const EVEN: u64 = 3;
    /// The total `t` (4 to 17): id `t`.
    pub const fn total(t: u64) -> u64 {
        t
    }
    /// `n` (1 to 6) showing on one basin or more.
    pub const fn one(n: u64) -> u64 {
        20 + n
    }
    /// At least two basins at `n`.
    pub const fn double(n: u64) -> u64 {
        30 + n
    }
    /// Any three basins alike.
    pub const ANY_TRIPLE: u64 = 40;
    /// All three basins at `n`.
    pub const fn triple(n: u64) -> u64 {
        40 + n
    }
}

/// A bet, as the rules read its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// 4 to 10, no triple.
    Small,
    /// 11 to 17, no triple.
    Big,
    /// Odd, no triple.
    Odd,
    /// Even, no triple.
    Even,
    /// A total, 4 to 17.
    Total(u8),
    /// A number on one basin or more.
    One(u8),
    /// A number on two basins or more.
    Double(u8),
    /// Any triple.
    AnyTriple,
    /// One number on all three.
    Triple(u8),
}

/// The target a bet id names, if any.
pub fn target(kind: u64) -> Option<Target> {
    let n = u8::try_from(kind % 10).ok()?;
    match kind {
        sb::SMALL => Some(Target::Small),
        sb::BIG => Some(Target::Big),
        sb::ODD => Some(Target::Odd),
        sb::EVEN => Some(Target::Even),
        4..=17 => Some(Target::Total(kind as u8)),
        21..=26 => Some(Target::One(n)),
        31..=36 => Some(Target::Double(n)),
        sb::ANY_TRIPLE => Some(Target::AnyTriple),
        41..=46 => Some(Target::Triple(n)),
        _ => None,
    }
}

/// Every bet id, in order.
pub fn kinds() -> Vec<u64> {
    (0..=46).filter(|&k| target(k).is_some()).collect()
}

/// What a total pays, `(n, d)` for `n:d`: ours, each with a house edge (`docs/build/par/pour.md`).
pub fn total_pays(t: u8) -> (u128, u128) {
    match t.min(21 - t) {
        4 => (67, 1),
        5 => (33, 1),
        6 => (20, 1),
        7 => (13, 1),
        8 => (9, 1),
        9 => (7, 1),
        _ => (13, 2),
    }
}

impl Target {
    /// Its label.
    pub fn label(self) -> String {
        match self {
            Target::Small => "Small".into(),
            Target::Big => "Big".into(),
            Target::Odd => "Odd".into(),
            Target::Even => "Even".into(),
            Target::Total(t) => format!("Total {t}"),
            Target::One(n) => format!("One {n}"),
            Target::Double(n) => format!("Double {n}"),
            Target::AnyTriple => "Any triple".into(),
            Target::Triple(n) => format!("Triple {n}"),
        }
    }

    /// Its short name.
    pub fn mnemonic(self) -> String {
        match self {
            Target::Small => "s".into(),
            Target::Big => "b".into(),
            Target::Odd => "o".into(),
            Target::Even => "e".into(),
            Target::Total(t) => format!("t{t}"),
            Target::One(n) => format!("n{n}"),
            Target::Double(n) => format!("d{n}"),
            Target::AnyTriple => "at".into(),
            Target::Triple(n) => format!("tr{n}"),
        }
    }

    /// Its par-sheet row.
    pub fn wager(self) -> &'static str {
        const TOTALS: [&str; 14] = [
            "pour.total4",
            "pour.total5",
            "pour.total6",
            "pour.total7",
            "pour.total8",
            "pour.total9",
            "pour.total10",
            "pour.total11",
            "pour.total12",
            "pour.total13",
            "pour.total14",
            "pour.total15",
            "pour.total16",
            "pour.total17",
        ];
        match self {
            Target::Small => "pour.small",
            Target::Big => "pour.big",
            Target::Odd => "pour.odd",
            Target::Even => "pour.even",
            Target::Total(t) => TOTALS[usize::from(t) - 4],
            Target::One(_) => "pour.one",
            Target::Double(_) => "pour.double",
            Target::AnyTriple => "pour.any-triple",
            Target::Triple(_) => "pour.triple",
        }
    }

    /// Its best payout, `(n, d)` for `n:d`.
    pub fn best(self) -> (u128, u128) {
        match self {
            Target::Small | Target::Big | Target::Odd | Target::Even => (1, 1),
            Target::Total(t) => total_pays(t),
            Target::One(_) => (10, 1),
            Target::Double(_) => (12, 1),
            Target::AnyTriple => (34, 1),
            Target::Triple(_) => (200, 1),
        }
    }

    /// What it pays on three levels, `(n, d)` for `n:d` to one staked, or `None` if it loses.
    pub fn pays_on(self, dice: [u8; 3]) -> Option<(u128, u128)> {
        let sum = dice.iter().map(|&d| u32::from(d)).sum::<u32>();
        let triple = dice[0] == dice[1] && dice[1] == dice[2];
        let count = |n: u8| dice.iter().filter(|&&d| d == n).count();
        let win = match self {
            Target::Small => !triple && (4..=10).contains(&sum),
            Target::Big => !triple && (11..=17).contains(&sum),
            Target::Odd => !triple && sum % 2 == 1,
            Target::Even => !triple && sum % 2 == 0,
            Target::Total(t) => sum == u32::from(t),
            Target::One(n) => {
                return match count(n) {
                    0 => None,
                    1 => Some((1, 1)),
                    2 => Some((2, 1)),
                    _ => Some((10, 1)),
                }
            }
            Target::Double(n) => count(n) >= 2,
            Target::AnyTriple => triple,
            Target::Triple(n) => triple && dice[0] == n,
        };
        win.then(|| self.best())
    }
}

/// The three levels an outcome's bytes name, if each is 1 to 6.
pub fn dice_of(outcome: &[u8]) -> Option<[u8; 3]> {
    let d: [u8; 3] = outcome.try_into().ok()?;
    d.iter().all(|x| (1..=6).contains(x)).then_some(d)
}

const fn f(num: u128, den: u128) -> Frac {
    Frac { num, den }
}
const fn n(num: i128, den: u128) -> Net {
    Net { num, den }
}

/// Every row's law: each net per unit staked and its exact chance in 216, reduced. Held equal to
/// an enumeration of the 216 outcomes through the rules (`tests/par_pour.rs`).
pub const LAWS: &[Law] = &[
    Law {
        wager: "pour.small",
        edge: f(1, 36),
        max_profit: 1,
        outcomes: &[(f(35, 72), n(1, 1)), (f(37, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.big",
        edge: f(1, 36),
        max_profit: 1,
        outcomes: &[(f(35, 72), n(1, 1)), (f(37, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.odd",
        edge: f(1, 36),
        max_profit: 1,
        outcomes: &[(f(35, 72), n(1, 1)), (f(37, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.even",
        edge: f(1, 36),
        max_profit: 1,
        outcomes: &[(f(35, 72), n(1, 1)), (f(37, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.total4",
        edge: f(1, 18),
        max_profit: 67,
        outcomes: &[(f(1, 72), n(67, 1)), (f(71, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.total5",
        edge: f(1, 18),
        max_profit: 33,
        outcomes: &[(f(1, 36), n(33, 1)), (f(35, 36), n(-1, 1))],
    },
    Law {
        wager: "pour.total6",
        edge: f(1, 36),
        max_profit: 20,
        outcomes: &[(f(5, 108), n(20, 1)), (f(103, 108), n(-1, 1))],
    },
    Law {
        wager: "pour.total7",
        edge: f(1, 36),
        max_profit: 13,
        outcomes: &[(f(5, 72), n(13, 1)), (f(67, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.total8",
        edge: f(1, 36),
        max_profit: 9,
        outcomes: &[(f(7, 72), n(9, 1)), (f(65, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.total9",
        edge: f(2, 27),
        max_profit: 7,
        outcomes: &[(f(25, 216), n(7, 1)), (f(191, 216), n(-1, 1))],
    },
    Law {
        wager: "pour.total10",
        edge: f(1, 16),
        max_profit: 7,
        outcomes: &[(f(1, 8), n(13, 2)), (f(7, 8), n(-1, 1))],
    },
    Law {
        wager: "pour.total11",
        edge: f(1, 16),
        max_profit: 7,
        outcomes: &[(f(1, 8), n(13, 2)), (f(7, 8), n(-1, 1))],
    },
    Law {
        wager: "pour.total12",
        edge: f(2, 27),
        max_profit: 7,
        outcomes: &[(f(25, 216), n(7, 1)), (f(191, 216), n(-1, 1))],
    },
    Law {
        wager: "pour.total13",
        edge: f(1, 36),
        max_profit: 9,
        outcomes: &[(f(7, 72), n(9, 1)), (f(65, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.total14",
        edge: f(1, 36),
        max_profit: 13,
        outcomes: &[(f(5, 72), n(13, 1)), (f(67, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.total15",
        edge: f(1, 36),
        max_profit: 20,
        outcomes: &[(f(5, 108), n(20, 1)), (f(103, 108), n(-1, 1))],
    },
    Law {
        wager: "pour.total16",
        edge: f(1, 18),
        max_profit: 33,
        outcomes: &[(f(1, 36), n(33, 1)), (f(35, 36), n(-1, 1))],
    },
    Law {
        wager: "pour.total17",
        edge: f(1, 18),
        max_profit: 67,
        outcomes: &[(f(1, 72), n(67, 1)), (f(71, 72), n(-1, 1))],
    },
    Law {
        wager: "pour.one",
        edge: f(5, 108),
        max_profit: 10,
        outcomes: &[
            (f(25, 72), n(1, 1)),
            (f(5, 72), n(2, 1)),
            (f(1, 216), n(10, 1)),
            (f(125, 216), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.double",
        edge: f(1, 27),
        max_profit: 12,
        outcomes: &[(f(2, 27), n(12, 1)), (f(25, 27), n(-1, 1))],
    },
    Law {
        wager: "pour.any-triple",
        edge: f(1, 36),
        max_profit: 34,
        outcomes: &[(f(1, 36), n(34, 1)), (f(35, 36), n(-1, 1))],
    },
    Law {
        wager: "pour.triple",
        edge: f(5, 72),
        max_profit: 200,
        outcomes: &[(f(1, 216), n(200, 1)), (f(215, 216), n(-1, 1))],
    },
];

/// A row's law, by its par-sheet name.
pub fn law(wager: &str) -> Option<&'static Law> {
    LAWS.iter().find(|l| l.wager == wager)
}

/// The game.
pub struct Pour;

impl Game for Pour {
    fn id(&self) -> GameId {
        POUR
    }

    fn name(&self) -> &'static str {
        "sic-bo"
    }

    fn catalogue(&self) -> Vec<Entry> {
        kinds()
            .into_iter()
            .filter_map(|kind| {
                let t = target(kind)?;
                let l = law(t.wager()).expect("every bet has a law");
                let (p, q) = t.best();
                Some(Entry {
                    kind,
                    label: t.label(),
                    mnemonic: t.mnemonic(),
                    wager: l.wager,
                    pays: p.div_ceil(q),
                    ratio: (q != 1).then_some((p, q)),
                    half_on_tie: false,
                    edge: l.edge,
                    removable: false,
                })
            })
            .collect()
    }

    /// Every outcome of three levels up to their order: the 56 a book's return can depend on.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::with_capacity(56);
        for a in 1..=6u8 {
            for b in a..=6 {
                for c in b..=6 {
                    out.push(vec![a, b, c]);
                }
            }
        }
        out
    }

    /// The three basins, in the order they pour.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        (0..3).map(|_| draws.int(6) as u8 + 1).collect()
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let dice = dice_of(outcome)?;
        bets.iter()
            .map(|b| {
                let t = target(b.kind)?;
                let (p, q) = t.best();
                // The best win must fit, whatever the outcome.
                b.amount.checked_mul(p + q)?;
                Some(match t.pays_on(dice) {
                    Some((p, q)) => b.amount + b.amount * p / q,
                    None => 0,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_has_every_bet_once() {
        let ids = kinds();
        assert_eq!(ids.len(), 4 + 14 + 6 + 6 + 1 + 6);
        assert_eq!(Pour.catalogue().len(), ids.len());
        assert!(target(18).is_none() && target(3).is_some() && target(47).is_none());
    }

    #[test]
    fn a_few_pours_settle_as_the_table_says() {
        let one = 10u128.pow(18);
        let bets = [
            Bet {
                kind: sb::SMALL,
                amount: one,
            },
            Bet {
                kind: sb::total(10),
                amount: 2 * one,
            },
            Bet {
                kind: sb::one(3),
                amount: one,
            },
            Bet {
                kind: sb::double(3),
                amount: one,
            },
            Bet {
                kind: sb::triple(3),
                amount: one,
            },
        ];
        assert_eq!(
            Pour.settle(&bets, &[3, 3, 4]),
            Some(vec![2 * one, 2 * one + 13 * one, 3 * one, 13 * one, 0])
        );
        assert_eq!(
            Pour.settle(&bets, &[3, 3, 3]),
            Some(vec![0, 0, 11 * one, 13 * one, 201 * one])
        );
        assert_eq!(Pour.settle(&bets, &[3, 3, 7]), None);
        assert_eq!(Pour.settle(&bets, &[3, 3]), None);
    }
}
