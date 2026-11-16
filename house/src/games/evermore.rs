//! Crash, the Adit's Evermore (`docs/design/CASINO-GAMES.md`, entry 19; `docs/build/par/evermore.md`):
//! a shared ladder (`Sharing::Ladder`, CASINO-SPEC Revision 3). One stair, any number of books,
//! one tread a block; each tread's survival is drawn from the seed that reveals it; a book leaves
//! at the tread its book names, or by a step-off (`houseAct` 0) that counts at the tread it
//! stands on when it lands, before the next tread's seed exists. Every book of a round is one
//! exposure.
//!
//! - **The law.** Tread `n` (1 to [`TOP`]) is worth `m_n`: 1.03^n to the hundredth, rounded half
//!   up, exactly ([`HUNDREDTHS`]). Write `A_0 = 0.97` and `A_n = m_n`. Tread `n` holds, once tread
//!   `n - 1` has, with chance `A_{n-1} / A_n`: drawn as `Draws::int(100 A_n) < 100 A_{n-1}`. So the
//!   stair reaches tread `n` with chance `0.97 / m_n` exactly (the product telescopes), and a
//!   stake that leaves at tread `n` returns `m_n` times itself with that chance: `0.97` of the
//!   stake in expectation, whatever `n`. Every way to play is a choice of tread made before that
//!   tread's seed (the only thing seen is how far the stair has come), so the expected cost is
//!   `C = 3%` of the manual or automatic stake however the player steps off, fixed at acceptance.
//! - **The top**: tread [`TOP`] (×979.66) is the last whose return is within 1,000 times the stake;
//!   a book still on the stair there steps off there.
//! - **Bets**: bet id `n` (1 to [`TOP`]) steps off automatically at tread `n`; [`MANUAL`] rides
//!   until its own step-off or the end. Five other bets pay on the stair's fall. A manual
//!   step-off leaves the automatic and fall stakes untouched.
//! - **The outcome** a record keeps (`rules::ladder_outcome`): the tread the stair fell at (none
//!   if it had not when the book left), then the tread the book stepped off at by hand (none).

use crate::draw::Draws;
use crate::games::{Bet, EVERMORE};
use crate::rules::{ladder_outcome, ladder_read, Entry, Game, Sharing};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The last tread: its return, ×979.66, is the last within 1,000 times the stake.
pub const TOP: u32 = 233;

/// What each tread is worth, in hundredths of the stake: tread `n` is `HUNDREDTHS[n - 1]`,
/// `103^n / 100^(n-1)` rounded half up (`tests/par_evermore.rs` works it out again from
/// `103^n` in exact decimal).
pub const HUNDREDTHS: [u32; TOP as usize] = [
    103, 106, 109, 113, 116, 119, 123, 127, 130, 134, 138, 143, 147, 151, 156, 160, 165, 170, 175,
    181, 186, 192, 197, 203, 209, 216, 222, 229, 236, 243, 250, 258, 265, 273, 281, 290, 299, 307,
    317, 326, 336, 346, 356, 367, 378, 390, 401, 413, 426, 438, 452, 465, 479, 493, 508, 523, 539,
    555, 572, 589, 607, 625, 644, 663, 683, 703, 725, 746, 769, 792, 816, 840, 865, 891, 918, 945,
    974, 1003, 1033, 1064, 1096, 1129, 1163, 1198, 1234, 1271, 1309, 1348, 1388, 1430, 1473, 1517,
    1563, 1610, 1658, 1708, 1759, 1812, 1866, 1922, 1980, 2039, 2100, 2163, 2228, 2295, 2364, 2435,
    2508, 2583, 2660, 2740, 2822, 2907, 2994, 3084, 3177, 3272, 3370, 3471, 3575, 3682, 3793, 3907,
    4024, 4145, 4269, 4397, 4529, 4665, 4805, 4949, 5097, 5250, 5408, 5570, 5737, 5909, 6087, 6269,
    6457, 6651, 6851, 7056, 7268, 7486, 7710, 7942, 8180, 8425, 8678, 8938, 9207, 9483, 9767,
    10060, 10362, 10673, 10993, 11323, 11663, 12012, 12373, 12744, 13126, 13520, 13926, 14343,
    14774, 15217, 15673, 16144, 16628, 17127, 17641, 18170, 18715, 19276, 19855, 20450, 21064,
    21696, 22347, 23017, 23708, 24419, 25151, 25906, 26683, 27484, 28308, 29157, 30032, 30933,
    31861, 32817, 33801, 34815, 35860, 36936, 38044, 39185, 40361, 41571, 42818, 44103, 45426,
    46789, 48193, 49638, 51127, 52661, 54241, 55868, 57544, 59271, 61049, 62880, 64767, 66710,
    68711, 70772, 72896, 75082, 77335, 79655, 82045, 84506, 87041, 89652, 92342, 95112, 97966,
];

/// What the stair is worth before its first tread, in hundredths: `1 - e`.
pub const ENTRY: u32 = 97;

/// The house's edge on a manual or automatic stake, exactly.
pub const EDGE: Frac = Frac { num: 3, den: 100 };

/// A stake that rides by hand independently of the automatic treads.
pub const MANUAL: u64 = 239;
/// The stair falls before ×1.5.
pub const FALL_BEFORE_1_5: u64 = 234;
/// The stair falls before ×2.
pub const FALL_BEFORE_2: u64 = 235;
/// The stair ends between ×2 and ×5.
pub const FALL_2_TO_5: u64 = 236;
/// The stair ends between ×5 and ×10.
pub const FALL_5_TO_10: u64 = 237;
/// The stair ends between ×10 and ×100.
pub const FALL_10_TO_100: u64 = 238;

#[derive(Clone, Copy)]
struct Fall {
    kind: u64,
    label: &'static str,
    mnemonic: &'static str,
    lo: u32,
    hi: u32,
    back: u128,
    edge: Frac,
}

const FALLS: [Fall; 5] = [
    Fall {
        kind: FALL_BEFORE_1_5,
        label: "Falls before ×1.5",
        mnemonic: "fall-1.5",
        lo: 0,
        hi: 14,
        back: 271,
        edge: Frac {
            num: 233,
            den: 7_550,
        },
    },
    Fall {
        kind: FALL_BEFORE_2,
        label: "Falls before ×2",
        mnemonic: "fall-2",
        lo: 0,
        hi: 24,
        back: 185,
        edge: Frac {
            num: 69,
            den: 2_030,
        },
    },
    Fall {
        kind: FALL_2_TO_5,
        label: "Ends between ×2 and ×5",
        mnemonic: "fall-2-5",
        lo: 24,
        hi: 55,
        back: 338,
        edge: Frac {
            num: 31_267,
            den: 1_031_240,
        },
    },
    Fall {
        kind: FALL_5_TO_10,
        label: "Ends between ×5 and ×10",
        mnemonic: "fall-5-10",
        lo: 55,
        hi: 78,
        back: 1_029,
        edge: Frac {
            num: 308_993,
            den: 10_190_480,
        },
    },
    Fall {
        kind: FALL_10_TO_100,
        label: "Ends between ×10 and ×100",
        mnemonic: "fall-10-100",
        lo: 78,
        hi: 156,
        back: 1_114,
        edge: Frac {
            num: 15_168_347,
            den: 504_509_000,
        },
    },
];

/// How long the next window lasts after a stair ends.
pub const WINDOW_MS: u64 = 15_000;
/// How long an empty window lasts after its first book.
pub const IDLE_MS: u64 = 5_000;

/// A choice: step off now.
pub const STEP_OFF: u8 = 0;

/// Tread `n`'s worth in hundredths; `A_0` (0.97) for `n = 0`.
pub fn worth(n: u32) -> Option<u32> {
    match n {
        0 => Some(ENTRY),
        1..=TOP => Some(HUNDREDTHS[n as usize - 1]),
        _ => None,
    }
}

/// The exact chance that a fall bet wins.
pub fn fall_chance(kind: u64) -> Option<Frac> {
    let f = FALLS.iter().find(|f| f.kind == kind)?;
    let hi = u128::from(worth(f.hi)?);
    let (num, den) = if f.lo == 0 {
        (hi - u128::from(ENTRY), hi)
    } else {
        let lo = u128::from(worth(f.lo)?);
        (u128::from(ENTRY) * (hi - lo), lo * hi)
    };
    let (num, den) = reduce(num, den);
    Some(Frac { num, den })
}

/// Whether tread `n` holds for one draw on its exact integer range.
pub fn holds(n: u32, draw: u32) -> Option<bool> {
    let (below, here) = (worth(n.checked_sub(1)?)?, worth(n)?);
    (draw < here).then_some(draw < below)
}

/// The game.
pub struct Evermore;

/// What a stake returns leaving at `leave` with the stair fallen at `fell`.
fn back(amount: u128, leave: u32, fell: Option<u32>) -> Option<u128> {
    if leave == 0 || fell.is_some_and(|f| leave >= f) {
        return Some(0);
    }
    amount
        .checked_mul(u128::from(worth(leave)?))
        .map(|x| x / 100)
}

impl Game for Evermore {
    fn id(&self) -> GameId {
        EVERMORE
    }

    fn name(&self) -> &'static str {
        "crash"
    }

    fn catalogue(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = (1..=TOP)
            .map(|n| {
                let h = u128::from(HUNDREDTHS[n as usize - 1]);
                let (p, q) = reduce(h - 100, 100);
                Entry {
                    kind: u64::from(n),
                    label: format!("Step off at ×{}.{:02}", h / 100, h % 100),
                    mnemonic: format!("t{n}"),
                    wager: "evermore",
                    pays: (h - 100).div_ceil(100),
                    ratio: Some((p, q)),
                    half_on_tie: false,
                    edge: EDGE,
                    removable: false,
                }
            })
            .collect();
        entries.extend(FALLS.iter().map(|f| Entry {
            kind: f.kind,
            label: f.label.into(),
            mnemonic: f.mnemonic.into(),
            wager: "evermore-fall",
            pays: (f.back - 100).div_ceil(100),
            ratio: Some(reduce(f.back - 100, 100)),
            half_on_tie: false,
            edge: f.edge,
            removable: false,
        }));
        let top = u128::from(HUNDREDTHS[TOP as usize - 1]);
        entries.push(Entry {
            kind: MANUAL,
            label: "Manual step off".into(),
            mnemonic: "manual".into(),
            wager: "evermore-manual",
            pays: (top - 100).div_ceil(100),
            ratio: Some(reduce(top - 100, 100)),
            half_on_tie: false,
            edge: EDGE,
            removable: false,
        });
        entries
    }

    fn sharing(&self) -> Sharing {
        Sharing::Ladder {
            window_ms: WINDOW_MS,
            idle_ms: IDLE_MS,
        }
    }

    /// The stair's ends: it falls at tread `e` (1 to the top), each with the book stepping off by
    /// hand at `e - 1`, the best it can do there; or it reaches the top.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        (1..=TOP)
            .map(|e| ladder_outcome(Some(e), Some(e - 1)))
            .chain(std::iter::once(ladder_outcome(None, Some(TOP))))
            .collect()
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (fell, off) = ladder_read(outcome)?;
        if fell.is_some_and(|f| f == 0 || f > TOP) || off.is_some_and(|o| o > TOP) {
            return None;
        }
        bets.iter()
            .map(|b| {
                if b.kind == MANUAL {
                    return match off {
                        Some(n) => back(b.amount, n, fell),
                        None if fell.is_none() => back(b.amount, TOP, None),
                        None => Some(0),
                    };
                }
                if let Ok(rung @ 1..=TOP) = u32::try_from(b.kind) {
                    return back(b.amount, rung, fell);
                }
                let fall = FALLS.iter().find(|f| f.kind == b.kind)?;
                if fell.is_some_and(|n| n > fall.lo && n <= fall.hi) {
                    b.amount.checked_mul(fall.back).map(|x| x / 100)
                } else {
                    Some(0)
                }
            })
            .collect()
    }

    fn rung(&self, n: u32, draws: &mut Draws) -> Option<bool> {
        let here = worth(n)?;
        holds(n, draws.int(u128::from(here)) as u32)
    }

    fn top(&self) -> u32 {
        TOP
    }

    fn leaves_at(&self, bets: &[Bet]) -> u32 {
        self.leaves_after(bets, None)
    }

    fn can_step_off(&self, bets: &[Bet]) -> bool {
        bets.iter().any(|b| b.kind == MANUAL)
    }

    fn leaves_after(&self, bets: &[Bet], off: Option<u32>) -> u32 {
        bets.iter()
            .map(|b| match b.kind {
                MANUAL => {
                    if off.is_some() {
                        0
                    } else {
                        TOP
                    }
                }
                n if n <= u64::from(TOP) => n as u32,
                n => FALLS.iter().find(|f| f.kind == n).map_or(TOP, |f| f.hi),
            })
            .max()
            .unwrap_or(TOP)
    }

    fn shared_prefix_returns(&self, bets: &[Bet]) -> Option<Vec<u128>> {
        let stake = bets
            .iter()
            .try_fold(0u128, |sum, b| sum.checked_add(b.amount))?;
        let manual = self.can_step_off(bets);
        (1..=TOP)
            .map(|n| {
                let off = manual.then_some(n);
                if self.leaves_after(bets, off) > n {
                    return Some(stake);
                }
                let gross = self
                    .settle(bets, &ladder_outcome(None, off))?
                    .into_iter()
                    .try_fold(0u128, |sum, x| sum.checked_add(x))?;
                Some(if manual && n < TOP {
                    gross.max(stake)
                } else {
                    gross
                })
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
    fn the_treads_climb_and_stay_within_the_top_return() {
        assert!(HUNDREDTHS.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(HUNDREDTHS[0], 103);
        assert!(HUNDREDTHS[TOP as usize - 1] < 100_000);
    }

    #[test]
    fn an_automatic_bet_leaves_at_its_tread_and_loses_to_a_fall() {
        let one = 10u128.pow(18);
        let bets = [Bet {
            kind: 10,
            amount: one,
        }];
        let g = Evermore;
        assert_eq!(
            g.settle(&bets, &ladder_outcome(None, Some(TOP))),
            Some(vec![one * 134 / 100])
        );
        assert_eq!(
            g.settle(&bets, &ladder_outcome(Some(11), None)),
            Some(vec![one * 134 / 100])
        );
        assert_eq!(
            g.settle(&bets, &ladder_outcome(Some(10), None)),
            Some(vec![0])
        );
        assert_eq!(
            g.settle(&bets, &ladder_outcome(None, Some(3))),
            Some(vec![one * 134 / 100])
        );
        assert_eq!(
            g.settle(&bets, &ladder_outcome(Some(1), Some(0))),
            Some(vec![0])
        );
        assert_eq!(
            g.settle(
                &[Bet {
                    kind: 0,
                    amount: one
                }],
                &ladder_outcome(None, Some(1))
            ),
            None
        );
    }
}
