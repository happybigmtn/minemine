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
//! [`MOST`] marks (×1.01). The longest is one mark, ×98: no CALM bet here is a long shot.
//!
//! **The tempers** (`docs/design/MECHANICS.md` 3.9; `docs/design/LIGHTNING.md`). Every side is
//! also offered in two tempers with lightning ([`TEMPERS`]), as bets of their own: id
//! `200 × temper + the calm id` ([`kind_of`], [`bet_of`]).
//!
//! - **CALM** (temper 0): the bets above, untouched by any strike.
//! - **STRUCK** (temper 1, table 0): a round is struck with chance 2/25; a strike carries ×2, ×3,
//!   ×4 or ×5 at weights 10, 6, 3, 1. Its mean over every round is `E = 57/50`, so a side pays
//!   `⌊490000 / (57 n)⌋` hundredths, on 1 to 85 marks.
//! - **STORM** (temper 2, table 1): struck with chance 1/50; ×5, ×10, ×25 or ×50 at weights 12,
//!   5, 2, 1. `E = 119/100`; a side pays `⌊980000 / (119 n)⌋` hundredths, on 5 to 81 marks.
//!
//! A tempered side's C is `1 − (n / 100)(h / 100) E`, exactly. A side stops where its pay would
//! be ×1.00 or less (a return of no more than the stake is not a win, and no strike helps it), and
//! STORM starts at 5 marks because a side of 4 would return ×1,029 at ×50, past the 1,000x cap
//! (`rules::top_struck`). The house layer draws both strikes and applies them
//! (`round::settle_struck`); this module only prices and settles the unstruck return.
//!
//! **The spread** (OFTEN): not a bet but a book, [`spread`]: CALM OVER 24, OVER 49 and OVER 74 at
//! a third of the stake each, C 13/600.

use crate::draw::Draws;
use crate::games::{Bet, LEAST_BET, QUANTUM, VANE};
use crate::rules::{Entry, Game, Lightning};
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

/// The lightning tables, by place: STRUCK, then STORM (`docs/build/par/vane.md`, "The tempers").
pub static TEMPERS: [Lightning; 2] = [
    Lightning {
        chance: (2, 25),
        multiples: &[(2, 10), (3, 6), (4, 3), (5, 1)],
    },
    Lightning {
        chance: (1, 50),
        multiples: &[(5, 12), (10, 5), (25, 2), (50, 1)],
    },
];

/// How far apart the tempers' ids are: a bet's id is `TEMPER_IDS × temper + its calm id`.
pub const TEMPER_IDS: u64 = 200;

/// The temper a side is bet in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Temper {
    /// No strike: the par sheet's first table.
    Calm = 0,
    /// Lightning table 0: struck 2 in 25, ×2 to ×5.
    Struck = 1,
    /// Lightning table 1: struck 1 in 50, ×5 to ×50.
    Storm = 2,
}

impl Temper {
    /// The three, in id order.
    pub const ALL: [Temper; 3] = [Temper::Calm, Temper::Struck, Temper::Storm];

    /// Its place in [`TEMPERS`], or `None` for CALM.
    pub fn table(self) -> Option<usize> {
        match self {
            Temper::Calm => None,
            Temper::Struck => Some(0),
            Temper::Storm => Some(1),
        }
    }

    /// Its table's mean multiple over every round, `E`, as `(num, den)`: 1 for CALM.
    pub fn mean(self) -> (u128, u128) {
        self.table().map_or((1, 1), |t| {
            let m = TEMPERS[t].mean();
            let g = gcd(m.num, m.den);
            (m.num / g, m.den / g)
        })
    }

    /// The sides it is offered on, in marks: those whose pay is above ×1.00, and whose top
    /// return after the largest multiple is inside the cap.
    pub fn sides(self) -> core::ops::RangeInclusive<u128> {
        match self {
            Temper::Calm => 1..=u128::from(MOST),
            Temper::Struck => 1..=85,
            Temper::Storm => 5..=81,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Temper::Calm => "",
            Temper::Struck => " struck",
            Temper::Storm => " storm",
        }
    }
}

/// What a win returns before any strike, in hundredths of the stake, for a side of `n` marks in a
/// temper: the calm pay over the temper's `E`, rounded down, `⌊9800 / (n E)⌋`.
pub fn pay(temper: Temper, n: u128) -> u128 {
    let (e, d) = temper.mean();
    9_800 * d / (n * e)
}

/// C per unit staked on a side of `n` marks in a temper, exactly, in lowest terms:
/// `1 − (n / 100)(pay / 100) E`.
pub fn cost(temper: Temper, n: u128) -> Frac {
    let (e, d) = temper.mean();
    let den = 10_000 * d;
    let num = den - n * pay(temper, n) * e;
    let g = gcd(num, den);
    Frac {
        num: num / g,
        den: den / g,
    }
}

/// A bet's id: `TEMPER_IDS × temper + the side's calm id`.
pub fn kind_of(temper: Temper, side: Side) -> u64 {
    TEMPER_IDS * temper as u64 + side.kind()
}

/// The temper and side a bet id names, if it is one of the catalogue's.
pub fn bet_of(kind: u64) -> Option<(Temper, Side)> {
    let temper = *Temper::ALL.get(usize::try_from(kind / TEMPER_IDS).ok()?)?;
    let side = Side::of(kind % TEMPER_IDS)?;
    temper
        .sides()
        .contains(&side.marks())
        .then_some((temper, side))
}

/// The spread's three rings, as CALM bets: OVER 24, OVER 49 and OVER 74.
pub const SPREAD: [u64; 3] = [OVER + 24, OVER + 49, OVER + 74];

/// The spread (OFTEN, MECHANICS 3.9): a book of [`SPREAD`] at a third of `stake` each. `None`
/// unless each third is a whole number of 0.01 MINE from 0.1 MINE: a stake of a whole number of
/// 0.03 MINE from 0.30 MINE.
pub fn spread(stake: u128) -> Option<[Bet; 3]> {
    let third = stake / 3;
    (stake.is_multiple_of(3 * QUANTUM) && third >= LEAST_BET).then_some(SPREAD.map(|kind| Bet {
        kind,
        amount: third,
    }))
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
        Temper::ALL
            .iter()
            .flat_map(|&temper| {
                let unders = (1..=MOST).map(|t| Side::Under(t as u8));
                let overs = (99 - MOST..=98).map(|t| Side::Over(t as u8));
                unders
                    .chain(overs)
                    .filter(move |s| temper.sides().contains(&s.marks()))
                    .map(move |s| entry(temper, s))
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
                let (temper, s) = bet_of(b.kind)?;
                if !s.wins(r) {
                    return Some(0);
                }
                // Every stake is a whole number of 0.01 MINE, so this divides exactly. A strike
                // is the house layer's to apply (`round::settle_struck`).
                b.amount
                    .checked_mul(pay(temper, s.marks()))
                    .map(|x| x / 100)
            })
            .collect()
    }

    fn tempers(&self) -> &'static [Lightning] {
        &TEMPERS
    }

    fn temper(&self, kind: u64) -> Option<usize> {
        bet_of(kind).and_then(|(t, _)| t.table())
    }
}

/// A side's catalogue row in a temper.
fn entry(temper: Temper, s: Side) -> Entry {
    let n = s.marks();
    let h = pay(temper, n);
    let (word, short, t) = match s {
        Side::Under(t) => ("Under", "u", t),
        Side::Over(t) => ("Over", "o", t),
    };
    let (p, q) = reduce(h - 100, 100);
    let mnemonic = match temper {
        Temper::Calm => format!("{short}{t}"),
        _ => format!("{short}{t}-{}", temper.word().trim()),
    };
    Entry {
        kind: kind_of(temper, s),
        label: format!("{word} {t}{} (×{}.{:02})", temper.word(), h / 100, h % 100),
        mnemonic,
        wager: "vane",
        pays: (h - 100).div_ceil(100),
        ratio: Some((p, q)),
        half_on_tie: false,
        edge: if temper == Temper::Calm {
            edge(n)
        } else {
            cost(temper, n)
        },
        removable: false,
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
        let cat: Vec<Entry> = Vane
            .catalogue()
            .into_iter()
            .filter(|e| Vane.temper(e.kind).is_none())
            .collect();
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

    #[test]
    fn a_tempered_win_returns_its_unstruck_pay_and_the_house_strikes_it() {
        let one = 10u128.pow(18);
        let bets = [
            Bet {
                kind: kind_of(Temper::Struck, Side::Under(50)),
                amount: one,
            },
            Bet {
                kind: kind_of(Temper::Storm, Side::Over(49)),
                amount: one,
            },
        ];
        assert_eq!((bets[0].kind, bets[1].kind), (250, 549));
        assert_eq!(Vane.settle(&bets, &[49]), Some(vec![one * 171 / 100, 0]));
        assert_eq!(Vane.settle(&bets, &[50]), Some(vec![0, one * 164 / 100]));
        assert_eq!(Vane.temper(250), Some(0));
        assert_eq!(Vane.temper(549), Some(1));
        assert_eq!(Vane.temper(50), None);
        // Past each temper's sides: not bets.
        for kind in [286, 313, 404, 482, 517, 595, 300, 600] {
            assert_eq!(bet_of(kind), None, "{kind}");
            assert_eq!(Vane.settle(&[Bet { kind, amount: one }], &[0]), None);
        }
        assert_eq!(Temper::Struck.mean(), (57, 50));
        assert_eq!(Temper::Storm.mean(), (119, 100));
        assert_eq!(pay(Temper::Calm, 50), hundredths(50));
        assert_eq!(cost(Temper::Calm, 86), edge(86));
    }
}
