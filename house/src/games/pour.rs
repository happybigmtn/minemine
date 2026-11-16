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
//!   - 41 to 46, the TRIPLE of `n` (id `40 + n`): 200:1;
//!   - 104 to 117, BRIGHT TOTAL `t` (id `100 + t`; MECHANICS 3.8, bright bands): the total `t`
//!     at a lower plain pay ([`bright_return`]), times its band's multiple when `t` is lit.
//! - **The draw**: three levels, each `Draws::int(6) + 1`, in the order the basins pour.
//! - **Bright bands**: then, from the same step's draws, three distinct totals of 4 to 17 lit,
//!   each with a multiple of [`BANDS`] (x2 10 in 20, x3 6, x5 3, x10 1): [`draw_bands`]. They
//!   are the round's draws 3 to 8 whatever the book holds, so they are independent of the levels
//!   and of the bets, and anyone holding the seed works them out ([`bands_from_seed`]).
//! - **The outcome** a record keeps: the three levels, one byte each, in pour order; and, for a
//!   book holding a BRIGHT TOTAL bet, then the three bands as they were lit, a total and its
//!   multiple, one byte each (nine bytes in all). A book of only the plain bets keeps its three.

use crate::draw::Draws;
use crate::games::{Bet, POUR};
use crate::rules::{Entry, Game, Step};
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
    /// BRIGHT TOTAL `t` (4 to 17): id `100 + t`.
    pub const fn bright(t: u64) -> u64 {
        100 + t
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
    /// BRIGHT TOTAL, 4 to 17: the total, times its band's multiple when it is lit.
    Bright(u8),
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
        104..=117 => Some(Target::Bright((kind - 100) as u8)),
        _ => None,
    }
}

/// Every bet id, in order.
pub fn kinds() -> Vec<u64> {
    (0..=117).filter(|&k| target(k).is_some()).collect()
}

/// The bands' multiples and their weights in [`BAND_WEIGHT`] (MECHANICS 3.8): x2 10 in 20, x3 6,
/// x5 3, x10 1. Each lit band's multiple is drawn alone, so the mean multiple of a lit total is
/// 63/20, and of any total, lit 3 rounds in 14, `11/14 + 3/14 x 63/20 = 409/280`.
pub const BANDS: [(u8, u64); 4] = [(2, 10), (3, 6), (5, 3), (10, 1)];

/// The sum of the bands' weights.
pub const BAND_WEIGHT: u64 = 20;

/// How many totals are lit each round.
pub const LIT: usize = 3;

/// The totals a band may light: 4 to 17, the totals that are bets.
pub const BRIGHT_TOTALS: std::ops::RangeInclusive<u8> = 4..=17;

/// The largest multiple a band carries.
pub const TOP_MULTIPLE: u128 = 10;

/// What BRIGHT TOTAL `t` returns per unit on a plain total, stake included, in hundredths: the
/// plain TOTAL's return divided by 409/280 and floored to the hundredth (MECHANICS 3.8), so the
/// band's mean multiple is paid for by the lower pay. Times the multiple when `t` is lit.
pub fn bright_return(t: u8) -> u128 {
    match t.min(21 - t) {
        4 => 4655,
        5 => 2327,
        6 => 1437,
        7 => 958,
        8 => 684,
        9 => 547,
        _ => 513,
    }
}

/// Three lit bands from the six numbers a round draws for them, in the order they are drawn:
/// the first band's total (the `picks[0]`-th of the fourteen, from 0), its multiple's draw on
/// `[0, 20)`, the second's total among the thirteen left, its multiple, the third's among the
/// twelve left, its multiple. A multiple's draw picks the multiple of [`BANDS`] whose run of
/// weights it falls in. `None` if a number is out of its range. Pure, so the par test enumerates
/// its whole domain.
pub fn bands_from(picks: [u64; 6]) -> Option<[(u8, u8); 3]> {
    let mut left: Vec<u8> = BRIGHT_TOTALS.collect();
    let mut out = [(0u8, 0u8); 3];
    for (i, band) in out.iter_mut().enumerate() {
        let at = usize::try_from(picks[2 * i]).ok()?;
        if at >= left.len() {
            return None;
        }
        let total = left.remove(at);
        let mut w = picks[2 * i + 1];
        if w >= BAND_WEIGHT {
            return None;
        }
        let mut multiple = 0;
        for &(m, weight) in &BANDS {
            if w < weight {
                multiple = m;
                break;
            }
            w -= weight;
        }
        *band = (total, multiple);
    }
    Some(out)
}

/// The round's bands, drawn after its levels from the same draws.
pub fn draw_bands(draws: &mut Draws) -> [(u8, u8); 3] {
    let mut picks = [0u64; 6];
    for (i, p) in picks.iter_mut().enumerate() {
        let n = if i % 2 == 0 {
            14 - (i as u128) / 2
        } else {
            u128::from(BAND_WEIGHT)
        };
        *p = draws.int(n) as u64;
    }
    bands_from(picks).expect("every draw is in its range")
}

/// The bands of round `round` from its seed (the seed of the view after its book's block), for
/// any book: what the page lights before the pour, whether or not the book holds a bright bet.
pub fn bands_from_seed(seed: &mine_core::Hash, round: u64) -> [(u8, u8); 3] {
    let mut draws = Draws::new(*seed, round, 0);
    Pour.draw(&mut draws);
    draw_bands(&mut draws)
}

/// A round's three lit bands, each a total and its multiple, in the order they were lit.
pub type Bands = [(u8, u8); 3];

/// A recorded outcome read: its three levels, and its bands where it carries them. `None` if it
/// is not one the game draws: three levels of 1 to 6, then nothing or three bands of distinct
/// totals of 4 to 17, each with a multiple of [`BANDS`].
pub fn read(outcome: &[u8]) -> Option<([u8; 3], Option<Bands>)> {
    let d: [u8; 3] = outcome.get(..3)?.try_into().ok()?;
    if !d.iter().all(|x| (1..=6).contains(x)) {
        return None;
    }
    match outcome.len() {
        3 => Some((d, None)),
        9 => {
            let mut bands = [(0u8, 0u8); 3];
            for (i, b) in bands.iter_mut().enumerate() {
                *b = (outcome[3 + 2 * i], outcome[4 + 2 * i]);
            }
            let ok = bands.iter().enumerate().all(|(i, &(t, m))| {
                BRIGHT_TOTALS.contains(&t)
                    && BANDS.iter().any(|&(x, _)| x == m)
                    && bands[..i].iter().all(|&(u, _)| u != t)
            });
            ok.then_some((d, Some(bands)))
        }
        _ => None,
    }
}

/// The multiple a total carries in a round's bands: 1 if it is not lit.
pub fn multiple_of(bands: &[(u8, u8); 3], total: u8) -> u8 {
    bands
        .iter()
        .find(|&&(t, _)| t == total)
        .map_or(1, |&(_, m)| m)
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
            Target::Bright(t) => format!("Bright total {t}"),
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
            Target::Bright(t) => format!("bt{t}"),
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
        const BRIGHT: [&str; 14] = [
            "pour.bright4",
            "pour.bright5",
            "pour.bright6",
            "pour.bright7",
            "pour.bright8",
            "pour.bright9",
            "pour.bright10",
            "pour.bright11",
            "pour.bright12",
            "pour.bright13",
            "pour.bright14",
            "pour.bright15",
            "pour.bright16",
            "pour.bright17",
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
            Target::Bright(t) => BRIGHT[usize::from(t) - 4],
        }
    }

    /// Its best payout, `(n, d)` for `n:d`, reduced: for BRIGHT TOTAL, its total lit at x10.
    pub fn best(self) -> (u128, u128) {
        match self {
            Target::Bright(t) => reduce(TOP_MULTIPLE * bright_return(t) - 100, 100),
            Target::Small | Target::Big | Target::Odd | Target::Even => (1, 1),
            Target::Total(t) => total_pays(t),
            Target::One(_) => (10, 1),
            Target::Double(_) => (12, 1),
            Target::AnyTriple => (34, 1),
            Target::Triple(_) => (200, 1),
        }
    }

    /// What it pays on three levels with no band lit on the total, `(n, d)` for `n:d` to one
    /// staked, or `None` if it loses: [`Target::pays_with`] at x1.
    pub fn pays_on(self, dice: [u8; 3]) -> Option<(u128, u128)> {
        self.pays_with(dice, 1)
    }

    /// What it pays on three levels whose total carries `multiple` (1 for a total not lit),
    /// `(n, d)` for `n:d` to one staked, reduced, or `None` if it loses. Only BRIGHT TOTAL reads
    /// the multiple.
    pub fn pays_with(self, dice: [u8; 3], multiple: u8) -> Option<(u128, u128)> {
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
            Target::Bright(t) => {
                return (sum == u32::from(t))
                    .then(|| reduce(u128::from(multiple) * bright_return(t) - 100, 100))
            }
        };
        win.then(|| self.best())
    }
}

/// The three levels an outcome's bytes name, if the outcome is one the game draws ([`read`]).
pub fn dice_of(outcome: &[u8]) -> Option<[u8; 3]> {
    read(outcome).map(|(d, _)| d)
}

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

fn reduce(n: u128, d: u128) -> (u128, u128) {
    let g = gcd(n, d).max(1);
    (n / g, d / g)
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
    // BRIGHT TOTAL: plain, then lit at x2, x3, x5 and x10, then a loss. A total is lit 3 rounds
    // in 14, and a lit total's multiple is x2 10 in 20, x3 6, x5 3, x10 1, apart from the levels.
    Law {
        wager: "pour.bright4",
        edge: f(3203, 57600),
        max_profit: 465,
        outcomes: &[
            (f(11, 1008), n(911, 20)),
            (f(1, 672), n(921, 10)),
            (f(1, 1120), n(2773, 20)),
            (f(1, 2240), n(927, 4)),
            (f(1, 6720), n(929, 2)),
            (f(71, 72), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright5",
        edge: f(56257, 1008000),
        max_profit: 232,
        outcomes: &[
            (f(11, 504), n(2227, 100)),
            (f(1, 336), n(2277, 50)),
            (f(1, 560), n(6881, 100)),
            (f(1, 1120), n(2307, 20)),
            (f(1, 3360), n(2317, 10)),
            (f(35, 36), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright6",
        edge: f(5689, 201600),
        max_profit: 143,
        outcomes: &[
            (f(55, 1512), n(1337, 100)),
            (f(5, 1008), n(1387, 50)),
            (f(1, 336), n(4211, 100)),
            (f(1, 672), n(1417, 20)),
            (f(1, 2016), n(1427, 10)),
            (f(103, 108), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright7",
        edge: f(5689, 201600),
        max_profit: 95,
        outcomes: &[
            (f(55, 1008), n(429, 50)),
            (f(5, 672), n(454, 25)),
            (f(1, 224), n(1387, 50)),
            (f(1, 448), n(469, 10)),
            (f(1, 1344), n(474, 5)),
            (f(67, 72), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright8",
        edge: f(229, 8000),
        max_profit: 68,
        outcomes: &[
            (f(11, 144), n(146, 25)),
            (f(1, 96), n(317, 25)),
            (f(1, 160), n(488, 25)),
            (f(1, 320), n(166, 5)),
            (f(1, 960), n(337, 5)),
            (f(65, 72), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright9",
        edge: f(18197, 241920),
        max_profit: 54,
        outcomes: &[
            (f(275, 3024), n(447, 100)),
            (f(25, 2016), n(497, 50)),
            (f(5, 672), n(1541, 100)),
            (f(5, 1344), n(527, 20)),
            (f(5, 4032), n(537, 10)),
            (f(191, 216), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright10",
        edge: f(14183, 224000),
        max_profit: 51,
        outcomes: &[
            (f(11, 112), n(413, 100)),
            (f(3, 224), n(463, 50)),
            (f(9, 1120), n(1439, 100)),
            (f(9, 2240), n(493, 20)),
            (f(3, 2240), n(503, 10)),
            (f(7, 8), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright11",
        edge: f(14183, 224000),
        max_profit: 51,
        outcomes: &[
            (f(11, 112), n(413, 100)),
            (f(3, 224), n(463, 50)),
            (f(9, 1120), n(1439, 100)),
            (f(9, 2240), n(493, 20)),
            (f(3, 2240), n(503, 10)),
            (f(7, 8), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright12",
        edge: f(18197, 241920),
        max_profit: 54,
        outcomes: &[
            (f(275, 3024), n(447, 100)),
            (f(25, 2016), n(497, 50)),
            (f(5, 672), n(1541, 100)),
            (f(5, 1344), n(527, 20)),
            (f(5, 4032), n(537, 10)),
            (f(191, 216), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright13",
        edge: f(229, 8000),
        max_profit: 68,
        outcomes: &[
            (f(11, 144), n(146, 25)),
            (f(1, 96), n(317, 25)),
            (f(1, 160), n(488, 25)),
            (f(1, 320), n(166, 5)),
            (f(1, 960), n(337, 5)),
            (f(65, 72), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright14",
        edge: f(5689, 201600),
        max_profit: 95,
        outcomes: &[
            (f(55, 1008), n(429, 50)),
            (f(5, 672), n(454, 25)),
            (f(1, 224), n(1387, 50)),
            (f(1, 448), n(469, 10)),
            (f(1, 1344), n(474, 5)),
            (f(67, 72), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright15",
        edge: f(5689, 201600),
        max_profit: 143,
        outcomes: &[
            (f(55, 1512), n(1337, 100)),
            (f(5, 1008), n(1387, 50)),
            (f(1, 336), n(4211, 100)),
            (f(1, 672), n(1417, 20)),
            (f(1, 2016), n(1427, 10)),
            (f(103, 108), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright16",
        edge: f(56257, 1008000),
        max_profit: 232,
        outcomes: &[
            (f(11, 504), n(2227, 100)),
            (f(1, 336), n(2277, 50)),
            (f(1, 560), n(6881, 100)),
            (f(1, 1120), n(2307, 20)),
            (f(1, 3360), n(2317, 10)),
            (f(35, 36), n(-1, 1)),
        ],
    },
    Law {
        wager: "pour.bright17",
        edge: f(3203, 57600),
        max_profit: 465,
        outcomes: &[
            (f(11, 1008), n(911, 20)),
            (f(1, 672), n(921, 10)),
            (f(1, 1120), n(2773, 20)),
            (f(1, 2240), n(927, 4)),
            (f(1, 6720), n(929, 2)),
            (f(71, 72), n(-1, 1)),
        ],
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

    /// Every class of outcome a book's return can depend on: the 56 pours up to their order, each
    /// with its total not lit, and each of the 54 whose total is 4 to 17 with its total lit at
    /// each of the four multiples (272 in all). Each carries bands: three lit totals, the pour's
    /// own first where it is lit, the others the least totals that are not it, at x2. A bet on
    /// any other total loses on the pour whatever its band, so these are all a book can come to.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::with_capacity(272);
        for a in 1..=6u8 {
            for b in a..=6 {
                for c in b..=6 {
                    let sum = a + b + c;
                    let mut lits = vec![None];
                    if BRIGHT_TOTALS.contains(&sum) {
                        lits.extend(BANDS.iter().map(|&(m, _)| Some(m)));
                    }
                    for lit in lits {
                        let mut o = vec![a, b, c];
                        let mut n = 0;
                        if let Some(m) = lit {
                            o.extend([sum, m]);
                            n += 1;
                        }
                        for t in BRIGHT_TOTALS.filter(|&t| t != sum).take(LIT - n) {
                            o.extend([t, 2]);
                        }
                        out.push(o);
                    }
                }
            }
        }
        out
    }

    /// The three basins, in the order they pour.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        (0..3).map(|_| draws.int(6) as u8 + 1).collect()
    }

    /// The levels, then, for a book holding a BRIGHT TOTAL bet, the bands drawn after them from
    /// the same draws ([`draw_bands`]). The bands are the same draws whatever the book; a book
    /// without a bright bet does not keep them, so its record is the three levels it always was.
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let mut outcome = self.draw(draws);
        if bets
            .iter()
            .any(|b| matches!(target(b.kind), Some(Target::Bright(_))))
        {
            for (t, m) in draw_bands(draws) {
                outcome.extend([t, m]);
            }
        }
        let returns = self.settle(bets, &outcome)?;
        Some(Step::Done { outcome, returns })
    }

    /// Each bet on the levels; a BRIGHT TOTAL bet also on its total's band, so a book holding one
    /// settles only on an outcome that carries the bands.
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (dice, bands) = read(outcome)?;
        let sum = dice.iter().sum::<u8>();
        bets.iter()
            .map(|b| {
                let t = target(b.kind)?;
                let (p, q) = t.best();
                // The best win must fit, whatever the outcome.
                b.amount.checked_mul(p + q)?;
                let multiple = match t {
                    Target::Bright(_) => multiple_of(bands.as_ref()?, sum),
                    _ => 1,
                };
                Some(match t.pays_with(dice, multiple) {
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
        assert_eq!(ids.len(), 4 + 14 + 6 + 6 + 1 + 6 + 14);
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

    #[test]
    fn a_bright_total_pays_its_plain_figure_times_its_band() {
        let one = 10u128.pow(18);
        let bets = [
            Bet {
                kind: sb::bright(10),
                amount: one,
            },
            Bet {
                kind: sb::bright(4),
                amount: one / 10,
            },
            Bet {
                kind: sb::SMALL,
                amount: one,
            },
        ];
        // 3 3 4 is 10: lit at x5, BRIGHT TOTAL 10 returns 5 x 5.13; 4 loses whatever its band.
        let lit = [3, 3, 4, 10, 5, 4, 10, 17, 2];
        assert_eq!(
            Pour.settle(&bets, &lit),
            Some(vec![5 * 513 * one / 100, 0, 2 * one])
        );
        // Not lit: the plain 5.13.
        assert_eq!(
            Pour.settle(&bets, &[3, 3, 4, 9, 10, 4, 2, 17, 3]),
            Some(vec![513 * one / 100, 0, 2 * one])
        );
        // 1 1 2 is 4, lit at x10: 465.5 times 0.1, 46.55.
        assert_eq!(
            Pour.settle(&bets, &[1, 1, 2, 9, 2, 4, 10, 17, 3]),
            Some(vec![0, 4655 * one / 100, 2 * one])
        );
        // A bright bet needs the bands; a band twice, a total of 3 or a multiple not drawn is no
        // outcome of the game.
        assert_eq!(Pour.settle(&bets, &[3, 3, 4]), None);
        assert_eq!(Pour.settle(&bets, &[3, 3, 4, 10, 5, 10, 2, 17, 2]), None);
        assert_eq!(Pour.settle(&bets, &[3, 3, 4, 3, 5, 4, 2, 17, 2]), None);
        assert_eq!(Pour.settle(&bets, &[3, 3, 4, 10, 4, 4, 2, 17, 2]), None);
        // The plain bets read only the levels, with or without the bands.
        assert_eq!(Pour.settle(&bets[2..], &lit), Some(vec![2 * one]));
        assert_eq!(dice_of(&lit), Some([3, 3, 4]));
    }

    #[test]
    fn the_bands_come_from_their_draws_in_order() {
        assert_eq!(
            bands_from([0, 0, 0, 10, 0, 16]),
            Some([(4, 2), (5, 3), (6, 5)])
        );
        assert_eq!(
            bands_from([13, 19, 12, 9, 11, 15]),
            Some([(17, 10), (16, 2), (15, 3)])
        );
        assert_eq!(bands_from([14, 0, 0, 0, 0, 0]), None);
        assert_eq!(bands_from([0, 20, 0, 0, 0, 0]), None);
        assert_eq!(bands_from([0, 0, 0, 0, 12, 0]), None);
    }
}
