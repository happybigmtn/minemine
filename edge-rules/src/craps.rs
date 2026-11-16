//! Craps: the EDGE engine's rules (`src/craps/demo.rs` at the pinned commit; `VENDOR.md`), as pure
//! functions. A table is the point and the wagers on it; a roll of two dice moves it on, and each
//! wager either stays up, travels to a point, or is decided. Nothing here draws: the dice are given.
//!
//! The original wagers use the engine's rules: Pass and Come win on 7 or 11 and lose on 2, 3 or 12 on
//! their first roll, travel to any other total and then win on it before a 7; Don't Pass and Don't
//! Come mirror them, with 12 a push on their first roll; Place to Win (our YES) wins on its number
//! before a 7, Place to Lose (our NO) on a 7 before its number; a Hard way wins on its double before
//! an easy way or a 7; the Field and the one-roll bets decide on the next roll. Odds ride behind a
//! line contract with a point, at true odds, up to the contract's own stake (1x).
//! Ridge adds the same Win and Lose races on 2, 3, 11 and 12 with its own prices and laws.
//!
//! Profits are rounded down to the unit, as the engine rounds its cents down: a stake here is units
//! of 10^-18 MINE, so what is rounded away is less than one unit a win.

use crate::law::{Frac, Net};

/// The six totals a point can be.
pub const POINTS: [u8; 6] = [4, 5, 6, 8, 9, 10];
/// The other totals with Ridge Win and Lose races.
pub const OUTER_TOTALS: [u8; 4] = [2, 3, 11, 12];
/// The totals with a hard way.
pub const HARD_TOTALS: [u8; 4] = [4, 6, 8, 10];

/// A bet of the engine's catalogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bet {
    /// Pass Line.
    Pass,
    /// Don't Pass.
    DontPass,
    /// Come.
    Come,
    /// Don't Come.
    DontCome,
    /// Place to Win on a total.
    Win(u8),
    /// Place to Lose on a total.
    Lose(u8),
    /// A hard way: 4, 6, 8 or 10.
    Hard(u8),
    /// The Field: one roll.
    Field,
    /// Any Seven: one roll.
    Seven,
    /// Any Craps (2, 3 or 12): one roll.
    Craps,
    /// Two: one roll.
    Two,
    /// Three: one roll.
    Three,
    /// Twelve: one roll.
    Twelve,
    /// Eleven: one roll.
    Eleven,
    /// C and E: one roll.
    Ce,
}

impl Bet {
    /// The engine's target id.
    pub fn target_id(self) -> String {
        let name = match self {
            Self::Pass => "pass".into(),
            Self::DontPass => "dont-pass".into(),
            Self::Come => "come".into(),
            Self::DontCome => "dont-come".into(),
            Self::Win(n) => format!("win.{n}"),
            Self::Lose(n) => format!("lose.{n}"),
            Self::Hard(n) => format!("hardway.{n}"),
            Self::Field => "field".into(),
            Self::Seven => "seven".into(),
            Self::Craps => "craps".into(),
            Self::Two => "two".into(),
            Self::Three => "three".into(),
            Self::Eleven => "eleven".into(),
            Self::Twelve => "twelve".into(),
            Self::Ce => "ce".into(),
        };
        format!("craps.{name}")
    }

    /// The bet a target id names.
    pub fn from_target(id: &str) -> Option<Self> {
        Self::all().into_iter().find(|b| b.target_id() == id)
    }

    /// The engine's catalogue followed by Ridge's additional races.
    pub fn all() -> Vec<Self> {
        let mut bets = vec![
            Self::Pass,
            Self::DontPass,
            Self::Come,
            Self::DontCome,
            Self::Field,
        ];
        bets.extend(POINTS.map(Self::Win));
        bets.extend(POINTS.map(Self::Lose));
        bets.extend(HARD_TOTALS.map(Self::Hard));
        bets.extend([
            Self::Seven,
            Self::Craps,
            Self::Two,
            Self::Three,
            Self::Eleven,
            Self::Twelve,
            Self::Ce,
        ]);
        bets.extend(OUTER_TOTALS.map(Self::Win));
        bets.extend(OUTER_TOTALS.map(Self::Lose));
        bets
    }

    /// Its label, the engine's.
    pub fn label(self) -> String {
        match self {
            Self::Pass => "Pass Line".into(),
            Self::DontPass => "Don't Pass".into(),
            Self::Come => "Come".into(),
            Self::DontCome => "Don't Come".into(),
            Self::Win(n) => format!("Place to Win {n}"),
            Self::Lose(n) => format!("Place to Lose {n}"),
            Self::Hard(n) => format!("Hard {n}"),
            Self::Field => "Field".into(),
            Self::Seven => "Seven".into(),
            Self::Craps => "Craps".into(),
            Self::Two => "Crap 2".into(),
            Self::Three => "Crap 3".into(),
            Self::Twelve => "Crap 12".into(),
            Self::Eleven => "Eleven".into(),
            Self::Ce => "C · E".into(),
        }
    }

    /// Whether it stays up across rolls.
    pub fn multi(self) -> bool {
        matches!(
            self,
            Self::Pass
                | Self::DontPass
                | Self::Come
                | Self::DontCome
                | Self::Win(_)
                | Self::Lose(_)
                | Self::Hard(_)
        )
    }

    /// The dark side: Don't Pass and Don't Come.
    pub fn dark(self) -> bool {
        matches!(self, Self::DontPass | Self::DontCome)
    }

    /// A line contract: Pass, Don't Pass, Come, Don't Come.
    pub fn line(self) -> bool {
        matches!(
            self,
            Self::Pass | Self::DontPass | Self::Come | Self::DontCome
        )
    }

    /// Its profit ratio on a win at `total`, `(n, d)` for `n:d`: the profit, not the return.
    /// The Field and C · E depend on the roll.
    pub fn ratio(self, total: u8) -> (u128, u128) {
        if let Some(law) = ridge_law(self) {
            return (law.max_profit.num, law.max_profit.den);
        }
        match self {
            Self::Win(4 | 10) => (9, 5),
            Self::Win(5 | 9) => (7, 5),
            Self::Win(_) => (7, 6),
            Self::Lose(4 | 10) => (5, 11),
            Self::Lose(5 | 9) => (5, 8),
            Self::Lose(_) => (4, 5),
            Self::Hard(4 | 10) => (7, 1),
            Self::Hard(_) => (9, 1),
            Self::Field if total == 2 || total == 12 => (2, 1),
            Self::Seven => (4, 1),
            Self::Craps => (7, 1),
            Self::Two | Self::Twelve => (30, 1),
            Self::Three | Self::Eleven => (15, 1),
            Self::Ce if total == 11 => (7, 1),
            Self::Ce => (3, 1),
            _ => (1, 1),
        }
    }

    /// Its best profit ratio over every roll.
    pub fn best_ratio(self) -> (u128, u128) {
        match self {
            Self::Field => (2, 1),
            Self::Ce => (7, 1),
            b => b.ratio(0),
        }
    }

    /// Whether the engine lets it be taken down at a table with this contract point: every bet
    /// but an established Pass or Come (`Wager::removable`).
    pub fn removable(self, own_point: Option<u8>) -> bool {
        !(own_point.is_some() && matches!(self, Self::Pass | Self::Come))
    }
}

/// The true odds behind a contract on `point`, `(n, d)` profit for `n:d`: take odds on the light
/// side, lay odds on the dark side.
pub fn odds_ratio(point: u8, dark: bool) -> (u128, u128) {
    let (n, d) = match point {
        4 | 10 => (2, 1),
        5 | 9 => (3, 2),
        _ => (6, 5),
    };
    if dark {
        (d, n)
    } else {
        (n, d)
    }
}

/// What one roll did to a wager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It won: stake, odds and profit come back.
    Win,
    /// It lost: nothing comes back.
    Loss,
    /// It pushed: stake and odds come back.
    Push,
    /// A line contract's first roll set its own point.
    Travel,
    /// It stays up, undecided.
    Unresolved,
    /// It was off for this roll.
    Off,
}

/// A wager on the table: a bet, its stake, the odds behind it, and its own point (a line
/// contract's, once it has travelled).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wager {
    /// The bet.
    pub bet: Bet,
    /// Its stake, in units.
    pub stake: u128,
    /// The odds behind it, in units.
    pub odds: u128,
    /// Its own point.
    pub point: Option<u8>,
}

impl Wager {
    /// The most odds it may carry: its own stake (the engine's 1x).
    pub fn odds_limit(&self) -> u128 {
        self.stake
    }

    /// Whether the engine lets it be taken down now.
    pub fn removable(&self) -> bool {
        self.bet.removable(self.point)
    }

    /// Its profit on a win at `total`, rounded down: the bet's and the odds'. `None` past 128 bits.
    pub fn profit(&self, total: u8) -> Option<u128> {
        let (n, d) = self.bet.ratio(total);
        let mut p = self.stake.checked_mul(n)? / d;
        if let Some(pt) = self.point {
            let (n, d) = odds_ratio(pt, self.bet.dark());
            p = p.checked_add(self.odds.checked_mul(n)? / d)?;
        }
        Some(p)
    }
}

/// What a roll does to a wager: the engine's `outcome`.
pub fn outcome(w: &Wager, dice: [u8; 2]) -> Kind {
    use Kind::*;
    let total = dice[0] + dice[1];
    let wins = match w.bet {
        Bet::Pass | Bet::Come | Bet::DontPass | Bet::DontCome => {
            if let Some(point) = w.point {
                if total != point && total != 7 {
                    return Unresolved;
                }
                (total == 7) == w.bet.dark()
            } else if POINTS.contains(&total) {
                return Travel;
            } else if w.bet.dark() && total == 12 {
                return Push;
            } else if w.bet.dark() {
                total == 2 || total == 3
            } else {
                total == 7 || total == 11
            }
        }
        Bet::Win(n) => {
            if total != n && total != 7 {
                return Unresolved;
            }
            total == n
        }
        Bet::Lose(n) => {
            if total != n && total != 7 {
                return Unresolved;
            }
            total == 7
        }
        Bet::Hard(n) => {
            if total != n && total != 7 {
                return Unresolved;
            }
            total == n && dice[0] == dice[1]
        }
        Bet::Field => [2, 3, 4, 9, 10, 11, 12].contains(&total),
        Bet::Seven => total == 7,
        Bet::Craps => [2, 3, 12].contains(&total),
        Bet::Two => total == 2,
        Bet::Three => total == 3,
        Bet::Twelve => total == 12,
        Bet::Eleven => total == 11,
        Bet::Ce => [2, 3, 11, 12].contains(&total),
    };
    if wins {
        Win
    } else {
        Loss
    }
}

/// What a roll did to one wager, and what came back for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settlement {
    /// The wager as it stood before the roll.
    pub wager: Wager,
    /// What the roll did to it.
    pub kind: Kind,
    /// Its net: profit on a win, minus stake and odds on a loss, else zero.
    pub net: i128,
    /// What came back, the stake and odds included: on a win or a push, else zero.
    pub gross: u128,
}

/// The table's point after a roll of `total` from `point`: the engine's puck.
pub fn next_point(point: Option<u8>, total: u8) -> Option<u8> {
    match point {
        None if POINTS.contains(&total) => Some(total),
        Some(p) if total == p || total == 7 => None,
        other => other,
    }
}

/// One roll at a table: the engine's `DemoTable::roll` without its balance, undo or rebet. Each
/// wager is settled in order; those that stay up (and travel) are returned with the table's next
/// point. `off(bet)` says whether a removable bet sits this roll out. `None` for a die outside 1
/// to 6, or an amount past 128 bits.
pub fn roll(
    point: Option<u8>,
    wagers: &[Wager],
    dice: [u8; 2],
    off: impl Fn(Bet) -> bool,
) -> Option<(Option<u8>, Vec<Wager>, Vec<Settlement>)> {
    if dice.iter().any(|d| !(1..=6).contains(d)) {
        return None;
    }
    let total = dice[0] + dice[1];
    let mut up = Vec::new();
    let mut out = Vec::new();
    for w in wagers {
        let kind = if off(w.bet) && matches!(w.bet, Bet::Win(_) | Bet::Lose(_) | Bet::Hard(_)) {
            Kind::Off
        } else {
            outcome(w, dice)
        };
        let all = w.stake.checked_add(w.odds)?;
        let (net, gross) = match kind {
            Kind::Win => {
                let p = w.profit(total)?;
                (i128::try_from(p).ok()?, all.checked_add(p)?)
            }
            Kind::Loss => (-i128::try_from(all).ok()?, 0),
            Kind::Push => (0, all),
            Kind::Travel => {
                up.push(Wager {
                    point: Some(total),
                    ..*w
                });
                (0, 0)
            }
            Kind::Unresolved | Kind::Off => {
                up.push(*w);
                (0, 0)
            }
        };
        out.push(Settlement {
            wager: *w,
            kind,
            net,
            gross,
        });
    }
    Some((next_point(point, total), up, out))
}

/// One craps wager's exact law, as the engine's par sheet states it: its edge per unit staked over
/// its life (the C of one unit left up until decided), its largest profit per unit, and the
/// distribution of its net per unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrapsLaw {
    /// The engine's wager id.
    pub wager: &'static str,
    /// The house edge per unit over the bet's life.
    pub edge: Frac,
    /// The most a unit can win, net.
    pub max_profit: Frac,
    /// Each net per unit and its probability.
    pub outcomes: &'static [(Frac, Net)],
}

const fn f(num: u128, den: u128) -> Frac {
    Frac { num, den }
}

const fn n(num: i128, den: u128) -> Net {
    Net { num, den }
}

/// Every craps wager of the engine's par sheet (`wager-params-v2.json`, the rows whose game is
/// `craps`, copied unchanged into `vendor/wager-params-v2.craps.json`).
pub const LAWS: &[CrapsLaw] = &[
    CrapsLaw {
        wager: "craps.pass_come",
        edge: f(7, 495),
        max_profit: f(1, 1),
        outcomes: &[(f(251, 495), n(-1, 1)), (f(244, 495), n(1, 1))],
    },
    CrapsLaw {
        wager: "craps.dont_pass_come",
        edge: f(3, 220),
        max_profit: f(1, 1),
        outcomes: &[
            (f(244, 495), n(-1, 1)),
            (f(1, 36), n(0, 1)),
            (f(949, 1980), n(1, 1)),
        ],
    },
    CrapsLaw {
        wager: "craps.place_win.4",
        edge: f(1, 15),
        max_profit: f(9, 5),
        outcomes: &[(f(2, 3), n(-1, 1)), (f(1, 3), n(9, 5))],
    },
    CrapsLaw {
        wager: "craps.place_win.5",
        edge: f(1, 25),
        max_profit: f(7, 5),
        outcomes: &[(f(3, 5), n(-1, 1)), (f(2, 5), n(7, 5))],
    },
    CrapsLaw {
        wager: "craps.place_win.6",
        edge: f(1, 66),
        max_profit: f(7, 6),
        outcomes: &[(f(6, 11), n(-1, 1)), (f(5, 11), n(7, 6))],
    },
    CrapsLaw {
        wager: "craps.place_lose.4",
        edge: f(1, 33),
        max_profit: f(5, 11),
        outcomes: &[(f(1, 3), n(-1, 1)), (f(2, 3), n(5, 11))],
    },
    CrapsLaw {
        wager: "craps.place_lose.5",
        edge: f(1, 40),
        max_profit: f(5, 8),
        outcomes: &[(f(2, 5), n(-1, 1)), (f(3, 5), n(5, 8))],
    },
    CrapsLaw {
        wager: "craps.place_lose.6",
        edge: f(1, 55),
        max_profit: f(4, 5),
        outcomes: &[(f(5, 11), n(-1, 1)), (f(6, 11), n(4, 5))],
    },
    CrapsLaw {
        wager: "craps.hard.4",
        edge: f(1, 9),
        max_profit: f(7, 1),
        outcomes: &[(f(8, 9), n(-1, 1)), (f(1, 9), n(7, 1))],
    },
    CrapsLaw {
        wager: "craps.hard.6",
        edge: f(1, 11),
        max_profit: f(9, 1),
        outcomes: &[(f(10, 11), n(-1, 1)), (f(1, 11), n(9, 1))],
    },
    CrapsLaw {
        wager: "craps.field",
        edge: f(1, 18),
        max_profit: f(2, 1),
        outcomes: &[
            (f(5, 9), n(-1, 1)),
            (f(7, 18), n(1, 1)),
            (f(1, 18), n(2, 1)),
        ],
    },
    CrapsLaw {
        wager: "craps.seven",
        edge: f(1, 6),
        max_profit: f(4, 1),
        outcomes: &[(f(5, 6), n(-1, 1)), (f(1, 6), n(4, 1))],
    },
    CrapsLaw {
        wager: "craps.any_craps",
        edge: f(1, 9),
        max_profit: f(7, 1),
        outcomes: &[(f(8, 9), n(-1, 1)), (f(1, 9), n(7, 1))],
    },
    CrapsLaw {
        wager: "craps.two_twelve",
        edge: f(5, 36),
        max_profit: f(30, 1),
        outcomes: &[(f(35, 36), n(-1, 1)), (f(1, 36), n(30, 1))],
    },
    CrapsLaw {
        wager: "craps.three_eleven",
        edge: f(1, 9),
        max_profit: f(15, 1),
        outcomes: &[(f(17, 18), n(-1, 1)), (f(1, 18), n(15, 1))],
    },
    CrapsLaw {
        wager: "craps.ce",
        edge: f(1, 9),
        max_profit: f(7, 1),
        outcomes: &[(f(5, 6), n(-1, 1)), (f(1, 9), n(3, 1)), (f(1, 18), n(7, 1))],
    },
    CrapsLaw {
        wager: "craps.take_odds.4",
        edge: f(0, 1),
        max_profit: f(2, 1),
        outcomes: &[(f(2, 3), n(-1, 1)), (f(1, 3), n(2, 1))],
    },
    CrapsLaw {
        wager: "craps.lay_odds.4",
        edge: f(0, 1),
        max_profit: f(1, 2),
        outcomes: &[(f(1, 3), n(-1, 1)), (f(2, 3), n(1, 2))],
    },
    CrapsLaw {
        wager: "craps.take_odds.5",
        edge: f(0, 1),
        max_profit: f(3, 2),
        outcomes: &[(f(3, 5), n(-1, 1)), (f(2, 5), n(3, 2))],
    },
    CrapsLaw {
        wager: "craps.lay_odds.5",
        edge: f(0, 1),
        max_profit: f(2, 3),
        outcomes: &[(f(2, 5), n(-1, 1)), (f(3, 5), n(2, 3))],
    },
    CrapsLaw {
        wager: "craps.take_odds.6",
        edge: f(0, 1),
        max_profit: f(6, 5),
        outcomes: &[(f(6, 11), n(-1, 1)), (f(5, 11), n(6, 5))],
    },
    CrapsLaw {
        wager: "craps.lay_odds.6",
        edge: f(0, 1),
        max_profit: f(5, 6),
        outcomes: &[(f(5, 11), n(-1, 1)), (f(6, 11), n(5, 6))],
    },
];

/// Ridge's added races, separate from the engine's unchanged par-sheet rows.
pub const RIDGE_LAWS: &[CrapsLaw] = &[
    CrapsLaw {
        wager: "ridge.yes.2",
        edge: f(1, 28),
        max_profit: f(23, 4),
        outcomes: &[(f(6, 7), n(-1, 1)), (f(1, 7), n(23, 4))],
    },
    CrapsLaw {
        wager: "ridge.yes.3",
        edge: f(1, 20),
        max_profit: f(14, 5),
        outcomes: &[(f(3, 4), n(-1, 1)), (f(1, 4), n(14, 5))],
    },
    CrapsLaw {
        wager: "ridge.no.2",
        edge: f(4, 175),
        max_profit: f(7, 50),
        outcomes: &[(f(1, 7), n(-1, 1)), (f(6, 7), n(7, 50))],
    },
    CrapsLaw {
        wager: "ridge.no.3",
        edge: f(1, 40),
        max_profit: f(3, 10),
        outcomes: &[(f(1, 4), n(-1, 1)), (f(3, 4), n(3, 10))],
    },
];

fn ridge_law(bet: Bet) -> Option<&'static CrapsLaw> {
    match bet {
        Bet::Win(2 | 12) => Some(&RIDGE_LAWS[0]),
        Bet::Win(3 | 11) => Some(&RIDGE_LAWS[1]),
        Bet::Lose(2 | 12) => Some(&RIDGE_LAWS[2]),
        Bet::Lose(3 | 11) => Some(&RIDGE_LAWS[3]),
        _ => None,
    }
}

/// The law row the engine prices a bet under.
pub fn law_row(bet: Bet) -> &'static str {
    if let Some(law) = ridge_law(bet) {
        return law.wager;
    }
    match bet {
        Bet::Pass | Bet::Come => "craps.pass_come",
        Bet::DontPass | Bet::DontCome => "craps.dont_pass_come",
        Bet::Win(4 | 10) => "craps.place_win.4",
        Bet::Win(5 | 9) => "craps.place_win.5",
        Bet::Win(_) => "craps.place_win.6",
        Bet::Lose(4 | 10) => "craps.place_lose.4",
        Bet::Lose(5 | 9) => "craps.place_lose.5",
        Bet::Lose(_) => "craps.place_lose.6",
        Bet::Hard(4 | 10) => "craps.hard.4",
        Bet::Hard(_) => "craps.hard.6",
        Bet::Field => "craps.field",
        Bet::Seven => "craps.seven",
        Bet::Craps => "craps.any_craps",
        Bet::Two | Bet::Twelve => "craps.two_twelve",
        Bet::Three | Bet::Eleven => "craps.three_eleven",
        Bet::Ce => "craps.ce",
    }
}

/// The law row of the odds behind a contract on `point`.
pub fn odds_row(point: u8, dark: bool) -> &'static str {
    match (point, dark) {
        (4 | 10, false) => "craps.take_odds.4",
        (4 | 10, true) => "craps.lay_odds.4",
        (5 | 9, false) => "craps.take_odds.5",
        (5 | 9, true) => "craps.lay_odds.5",
        (_, false) => "craps.take_odds.6",
        (_, true) => "craps.lay_odds.6",
    }
}

/// The law of a craps wager id.
pub fn law(wager: &str) -> Option<&'static CrapsLaw> {
    LAWS.iter().chain(RIDGE_LAWS).find(|l| l.wager == wager)
}
