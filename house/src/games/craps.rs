//! Craps, the Adit's Ridge (`docs/design/CASINO-GAMES.md`, entry 6; `docs/build/par/ridge.md`): a
//! round of many steps on the EDGE engine's rules (`mine_edge_rules::craps`), with Ridge's own
//! one-roll bets on every total and its bonus bets over a shooter's hand. A book is the bets the
//! player sets before the round's first roll; every roll is the player's own (`houseAct` with
//! [`ROLL`]), drawn from the seed of the view after the choice's block; bets stay up across rolls
//! until each is decided, and the round settles once every bet is.
//!
//! - **The round's state** is what it has shown: one byte per event, in order. A roll is its two
//!   dice as `6 (a - 1) + (b - 1)`, 0 to 35; a take-down of bet `i` is [`TAKE`]` + i`; odds behind
//!   bet `i` are [`ODDS`]` + i`. No future roll is in it: each roll is drawn at its own step.
//!   Everything else (the puck, each bet's own point, odds, progress, fate and return) is replayed
//!   from the book and the events by the rules ([`replay`]). A settled record's outcome is the
//!   events with [`SETTLE`] after them.
//! - **The table**: every round starts on a come-out roll with the puck off, the start of a
//!   shooter's hand; the puck then moves by the engine's rule, whatever is bet. Pass Line and Don't
//!   Pass work from the first roll. Come and Don't Come wait at the near edge while the puck is off
//!   and work from the first roll made with it on: a lamp that walks to its level. YES (the
//!   engine's Place to Win), NO (Place to Lose) and the Hard ways work on every roll until
//!   decided; YES and NO are on every total except 7. The Field and NEXT on any total
//!   (the engine's Two, Three, Seven, Eleven and Twelve, and Ridge's own on 4, 5, 6, 8, 9, 10) are
//!   decided by the first roll.
//! - **The bonus bets** ([`Bonus`]) ride the hand from its first roll and cannot come down: LOW
//!   STEPS, HIGH STEPS and WHOLE RIDGE light the levels a roll lands on and win the moment their
//!   set is whole, or lose on any 7; BEACONS lights a beacon for each different point made and
//!   pays at the seven-out by how many are lit (at once on the sixth); CAIRN lays a stone for each
//!   Pass Line win of the hand (the puck's, whatever is bet) and pays at the seven-out by how many
//!   stones stand (at once on the eleventh). Their paytables are [`ladder`]s.
//! - **Choices** between rolls: [`ROLL`]; [`TAKE`]` + i`, a YES, NO or Hard way that is up, or a
//!   Come or Don't Come still waiting, comes down whole; [`ODDS`]` + i`, odds equal to the
//!   contract's stake (the engine's 1x) behind a line contract with its own point, once, added to
//!   the round's stake. A line contract that is working cannot be taken down, nor can a bonus bet.
//!   [`IDLE`] takes every bet still waiting at the near edge down at once: the timeout rule makes
//!   it once a round has stood [`IDLE_MS`] with one waiting, so that a bet charged nothing never
//!   holds the house's exposure for long (the money path review, finding 1).
//! - **C, exactly, per working roll** (CASINO-SPEC G17, G18): each roll's step credits, on what was
//!   at risk on that roll, a line contract's and a bonus bet's whole C on its first working roll
//!   (its par row over its life: it can no longer come down), a YES, NO or Hard way's one-roll C on
//!   every roll it works, a one-roll bet's C on its roll, and nothing on odds. A bonus bet's C is
//!   credited as whole units and the rest in 10^-18 of a unit (`wide::split`), so that BEACONS'
//!   148-bit fraction is exact and a step's charges always sum. A take-down before a roll is never
//!   charged for that roll: C is credited for a roll only once the roll is drawn. So the roll that
//!   decides the last bet leaves the round open for one more step, [`SETTLE`], which the game's
//!   timeout rule makes for the player at once, and which returns every bet.
//! - **The worst case** reserved at acceptance: the stake and 1x odds on every line contract, and
//!   every bet's best win, odds included, summed.

use crate::draw::Draws;
use crate::games::{Bet, CRAPS};
use crate::round;
use crate::rules::{Charge, Entry, Game, Step, Timeout, Worst};
use crate::wide::{self, Wide};
use mine_edge_rules::craps::{self as engine, Bet as E, Kind};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The bet ids.
pub mod k {
    /// Pass Line: even money, priced over its life; odds behind it at 2:1, 3:2 or 6:5.
    pub const PASS: u64 = 0;
    /// Don't Pass: even money, 12 a push on the come-out; lay odds behind it.
    pub const DONT_PASS: u64 = 1;
    /// Come: a Pass Line bet that waits for the puck.
    pub const COME: u64 = 2;
    /// Don't Come: a Don't Pass bet that waits for the puck.
    pub const DONT_COME: u64 = 3;
    /// The Field: one roll; 3, 4, 9, 10, 11 even money, 2 and 12 two to one.
    pub const FIELD: u64 = 4;
    /// YES on 4, 5, 6, 8, 9, 10: that total before a 7 (the engine's Place to Win), 5 to 10.
    pub const YES: u64 = 5;
    /// NO on 4, 5, 6, 8, 9, 10: a 7 before that total (Place to Lose), 11 to 16.
    pub const NO: u64 = 11;
    /// The Hard ways 4, 6, 8, 10: the double before an easy way or a 7, 17 to 20.
    pub const HARD: u64 = 17;
    /// NEXT 2, one roll, 30:1.
    pub const TWO: u64 = 21;
    /// NEXT 3, one roll, 15:1.
    pub const THREE: u64 = 22;
    /// NEXT 7, one roll, 4:1.
    pub const SEVEN: u64 = 23;
    /// NEXT 11, one roll, 15:1.
    pub const ELEVEN: u64 = 24;
    /// NEXT 12, one roll, 30:1.
    pub const TWELVE: u64 = 25;
    /// NEXT on 4, 5, 6, 8, 9, 10 (Ridge's own): that total on the next roll, 26 to 31.
    pub const NEXT: u64 = 26;
    /// Retired Any Craps id, kept only to replay existing rounds.
    pub const ANY_CRAPS: u64 = 32;
    /// LOW STEPS: every total from 2 to 6 before a 7.
    pub const LOW: u64 = 33;
    /// HIGH STEPS: every total from 8 to 12 before a 7.
    pub const HIGH: u64 = 34;
    /// WHOLE RIDGE: every total but the 7 before a 7.
    pub const WHOLE: u64 = 35;
    /// BEACONS: different points made before the seven-out.
    pub const BEACONS: u64 = 36;
    /// CAIRN: Pass Line wins before the seven-out.
    pub const CAIRN: u64 = 37;
    /// YES on 2, 3, 11, 12, in that order: ids 38 to 41.
    pub const YES_OUTER: u64 = 38;
    /// NO on 2, 3, 11, 12, in that order: ids 42 to 45.
    pub const NO_OUTER: u64 = 42;
    /// YES PRESSING on 4, 5, 6, 8, 9, 10: a YES that may be pressed ([`super::PRESS`]), ids 46 to
    /// 51. It pays and costs as the YES on its total; it reserves its presses.
    pub const PRESSING: u64 = 46;
    /// YES PRESSING on 2, 3, 11, 12, in that order: ids 52 to 55.
    pub const PRESSING_OUTER: u64 = 52;
    /// The exclusive upper bound on assigned ids, including the retired id.
    pub const END: u64 = 56;
    /// The number of bets in the catalogue.
    pub const COUNT: u64 = 55;
}

/// A choice: roll the dice.
pub const ROLL: u8 = 0;
/// A choice: take down bet `i` of the book, `TAKE + i`.
pub const TAKE: u8 = 0x40;
/// A choice: odds behind bet `i` of the book, `ODDS + i`.
pub const ODDS: u8 = 0x80;
/// A choice: PRESS a YES PRESSING, bet `i` of the book, that won on the hand's latest roll,
/// `PRESS + i`: its stake and winnings go back up on its total, at most [`PRESS_CAP`] times its
/// first stake, the rest kept for it until the round settles.
pub const PRESS: u8 = 0xB0;
/// The end of the PRESS choices: `PRESS + i` for `i` below `games::MOST_BETS`.
const PRESS_END: u8 = PRESS + crate::games::MOST_BETS as u8;
/// The first event of a book that joined a hand in progress, and the event after the rolls the
/// hand had thrown before it joined: `JOIN`, those rolls, `JOIN`, then the book's own events.
/// The rolls between move the puck and touch none of its bets.
pub const JOIN: u8 = 0xFD;
/// A YES PRESSING is pressed to at most this many times its first stake.
pub const PRESS_CAP: u128 = 4;
/// How long a round whose bets are all decided waits before it settles while a YES PRESSING in
/// it that won on the latest roll may still be pressed. The page shows PRESS for 1.2 s.
pub const PRESS_MS: u64 = 3_000;
/// The last step, once every bet is decided: the round settles. The timeout rule makes it.
pub const SETTLE: u8 = 0xFF;
/// A choice the timeout rule makes once a round has stood [`IDLE_MS`] with a Come or Don't Come
/// still waiting at the near edge: every waiting bet comes down whole (CASINO-GRILL, the money
/// path review, finding 1). A waiting bet is charged nothing and risks nothing, so it must not
/// hold the house's exposure for longer than a short wait. If nothing is left up, the round
/// settles at once.
pub const IDLE: u8 = 0xFE;
/// How long a round with a bet waiting at the near edge waits for the player's next choice
/// before [`IDLE`] takes the waiting bets down: Span's 30 seconds a decision (G31).
pub const IDLE_MS: u64 = 30_000;

/// The point totals, in order of the YES, NO bet ids.
pub const POINTS: [u8; 6] = engine::POINTS;
/// The additional YES and NO totals, in order of their bet ids.
pub const OUTER_TOTALS: [u8; 4] = engine::OUTER_TOTALS;
/// The hard totals, in order of the Hard bet ids.
pub const HARDS: [u8; 4] = engine::HARD_TOTALS;

/// A bonus bet over the shooter's hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bonus {
    /// Every total from 2 to 6 before a 7.
    Low,
    /// Every total from 8 to 12 before a 7.
    High,
    /// Every total but the 7 before a 7.
    Whole,
    /// Different points made before the seven-out: 3, 4, 5 or 6 lit pay.
    Beacons,
    /// Pass Line wins before the seven-out: 3 to 11 stones pay.
    Cairn,
}

/// A bet of Ridge's catalogue: one of the engine's, a NEXT on a total the engine has no one-roll
/// bet for, or a bonus bet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ridge {
    /// The engine's bet, settled by the engine's rules.
    Engine(E),
    /// That total on the next roll: 4, 5, 6, 8, 9 or 10.
    Next(u8),
    /// A bonus bet.
    Bonus(Bonus),
    /// YES PRESSING on a total: the engine's YES (Place to Win) on it, settled by the engine's
    /// rules, which may be pressed after it wins ([`PRESS`]).
    Press(u8),
}

impl Ridge {
    /// The engine's bet it is settled as, if any: a YES PRESSING is the engine's YES.
    pub fn engine(self) -> Option<E> {
        match self {
            Ridge::Engine(b) => Some(b),
            Ridge::Press(t) => Some(E::Win(t)),
            Ridge::Next(_) | Ridge::Bonus(_) => None,
        }
    }

    /// A line contract: Pass, Don't Pass, Come, Don't Come.
    pub fn line(self) -> bool {
        matches!(self, Ridge::Engine(b) if b.line())
    }

    /// The dark side: Don't Pass and Don't Come.
    pub fn dark(self) -> bool {
        matches!(self, Ridge::Engine(b) if b.dark())
    }

    /// Decided by the next roll it works.
    pub fn one_roll(self) -> bool {
        match self {
            Ridge::Engine(b) => !b.multi(),
            Ridge::Next(_) => true,
            Ridge::Bonus(_) | Ridge::Press(_) => false,
        }
    }

    /// A YES, NO or Hard way: up until decided, and removable while up.
    pub fn standing(self) -> bool {
        matches!(
            self,
            Ridge::Engine(E::Win(_) | E::Lose(_) | E::Hard(_)) | Ridge::Press(_)
        )
    }

    /// Its best profit ratio on one win, `(n, d)` for `n:d`, odds and presses not included.
    pub fn best_ratio(self) -> (u128, u128) {
        match self {
            Ridge::Engine(b) => b.best_ratio(),
            Ridge::Press(t) => E::Win(t).best_ratio(),
            Ridge::Next(t) => next_ratio(t),
            Ridge::Bonus(b) => ladder(b).last().map_or((0, 1), |r| r.pays),
        }
    }

    /// A bonus bet: placed only in the book that opens a hand, before its first roll.
    pub fn bonus(self) -> bool {
        matches!(self, Ridge::Bonus(_))
    }
}

/// The pay of a NEXT on a total the engine has none for: 19:2 on 4 and 10, 7:1 on 5 and 9, 11:2
/// on 6 and 8 (C 1/8, 1/9 and 7/72).
pub fn next_ratio(t: u8) -> (u128, u128) {
    match t {
        4 | 10 => (19, 2),
        5 | 9 => (7, 1),
        _ => (11, 2),
    }
}

/// The bet a bet id names.
pub fn bet_of(kind: u64) -> Option<Ridge> {
    Some(match kind {
        k::PASS => Ridge::Engine(E::Pass),
        k::DONT_PASS => Ridge::Engine(E::DontPass),
        k::COME => Ridge::Engine(E::Come),
        k::DONT_COME => Ridge::Engine(E::DontCome),
        k::FIELD => Ridge::Engine(E::Field),
        5..=10 => Ridge::Engine(E::Win(POINTS[(kind - k::YES) as usize])),
        11..=16 => Ridge::Engine(E::Lose(POINTS[(kind - k::NO) as usize])),
        17..=20 => Ridge::Engine(E::Hard(HARDS[(kind - k::HARD) as usize])),
        k::TWO => Ridge::Engine(E::Two),
        k::THREE => Ridge::Engine(E::Three),
        k::SEVEN => Ridge::Engine(E::Seven),
        k::ELEVEN => Ridge::Engine(E::Eleven),
        k::TWELVE => Ridge::Engine(E::Twelve),
        26..=31 => Ridge::Next(POINTS[(kind - k::NEXT) as usize]),
        k::ANY_CRAPS => Ridge::Engine(E::Craps),
        k::LOW => Ridge::Bonus(Bonus::Low),
        k::HIGH => Ridge::Bonus(Bonus::High),
        k::WHOLE => Ridge::Bonus(Bonus::Whole),
        k::BEACONS => Ridge::Bonus(Bonus::Beacons),
        k::CAIRN => Ridge::Bonus(Bonus::Cairn),
        38..=41 => Ridge::Engine(E::Win(OUTER_TOTALS[(kind - k::YES_OUTER) as usize])),
        42..=45 => Ridge::Engine(E::Lose(OUTER_TOTALS[(kind - k::NO_OUTER) as usize])),
        46..=51 => Ridge::Press(POINTS[(kind - k::PRESSING) as usize]),
        52..=55 => Ridge::Press(OUTER_TOTALS[(kind - k::PRESSING_OUTER) as usize]),
        _ => return None,
    })
}

/// A bet's label and short name on the ridge.
fn names(b: Ridge) -> (String, String) {
    let one = |t: u8, s: &str| (format!("NEXT {t}: a {t} on the next roll"), s.to_string());
    match b {
        Ridge::Engine(e) => match e {
            E::Pass => ("Pass Line".into(), "pass".into()),
            E::DontPass => ("Don't Pass".into(), "dont".into()),
            E::Come => ("Come".into(), "come".into()),
            E::DontCome => ("Don't Come".into(), "dontcome".into()),
            E::Field => ("Field".into(), "field".into()),
            E::Win(n) => (format!("YES {n}: {n} before a 7"), format!("y{n}")),
            E::Lose(n) => (format!("NO {n}: a 7 before {n}"), format!("n{n}")),
            E::Hard(n) => (
                format!(
                    "Hard {n}: {} and {} before a 7 or an easy {n}",
                    n / 2,
                    n / 2
                ),
                format!("h{n}"),
            ),
            E::Two => one(2, "two"),
            E::Three => one(3, "three"),
            E::Seven => one(7, "seven"),
            E::Eleven => one(11, "eleven"),
            E::Twelve => one(12, "twelve"),
            E::Craps => (
                "Any Craps: 2, 3 or 12 on the next roll".into(),
                "craps".into(),
            ),
            E::Ce => (e.label(), e.target_id()),
        },
        Ridge::Press(n) => (
            format!("YES {n} PRESSING: {n} before a 7, and may be pressed after it wins"),
            format!("p{n}"),
        ),
        Ridge::Next(t) => one(
            t,
            match t {
                4 => "four",
                5 => "five",
                6 => "six",
                8 => "eight",
                9 => "nine",
                _ => "ten",
            },
        ),
        Ridge::Bonus(b) => match b {
            Bonus::Low => (
                "Low steps: every total from 2 to 6 before a 7".into(),
                "low".into(),
            ),
            Bonus::High => (
                "High steps: every total from 8 to 12 before a 7".into(),
                "high".into(),
            ),
            Bonus::Whole => (
                "Whole ridge: every total but 7 before a 7".into(),
                "whole".into(),
            ),
            Bonus::Beacons => (
                "Beacons: a beacon for each different point made, paid at the seven-out".into(),
                "beacons".into(),
            ),
            Bonus::Cairn => (
                "Cairn: a stone for each Pass Line win, paid at the seven-out".into(),
                "cairn".into(),
            ),
        },
    }
}

/// A bet's par-sheet row.
pub fn row(b: Ridge) -> &'static str {
    match b {
        Ridge::Engine(e) => engine::law_row(e),
        Ridge::Press(t) => engine::law_row(E::Win(t)),
        Ridge::Next(4 | 10) => "ridge.next.4",
        Ridge::Next(5 | 9) => "ridge.next.5",
        Ridge::Next(_) => "ridge.next.6",
        Ridge::Bonus(Bonus::Low | Bonus::High) => "ridge.steps",
        Ridge::Bonus(Bonus::Whole) => "ridge.whole",
        Ridge::Bonus(Bonus::Beacons) => "ridge.beacons",
        Ridge::Bonus(Bonus::Cairn) => "ridge.cairn",
    }
}

/// One rung of a bonus bet's paytable: what it pays once `at` levels, beacons or stones are lit,
/// and its exact chance from a fresh hand, `"num/den"` (the chance a hand ends there; for the top
/// rung, that it reaches it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rung {
    /// Levels lit (LOW, HIGH, WHOLE), beacons lit (BEACONS) or stones standing (CAIRN).
    pub at: u8,
    /// What it pays, `(n, d)` for `n:d`.
    pub pays: (u128, u128),
    /// Its exact chance from a fresh hand, as a decimal fraction (BEACONS' pass 128 bits).
    pub chance: &'static str,
}

const STEPS: &[Rung] = &[Rung {
    at: 5,
    pays: (33, 1),
    chance: "20049/760760",
}];
const WHOLE: &[Rung] = &[Rung {
    at: 10,
    pays: (170, 1),
    chance: "126538525259/24067258815600",
}];
const BEACONS: &[Rung] = &[
    Rung {
        at: 3,
        pays: (2, 1),
        chance: "1308430294936495236340268/39134473632501557375602251",
    },
    Rung {
        at: 4,
        pays: (25, 1),
        chance: "397827275553303559561275300153332123/45217004661600798293395811871070645620",
    },
    Rung {
        at: 5,
        pays: (250, 1),
        chance: "205475014116867547145317940818694649261505/125294750887234054523299013860064832861616986",
    },
    Rung {
        at: 6,
        pays: (999, 1),
        chance: "3700403899126040038831518494284887738125/22780863797678919004236184338193605974839452",
    },
];
const CAIRN: &[Rung] = &[
    Rung {
        at: 3,
        pays: (1, 1),
        chance: "11122069/146410000",
    },
    Rung {
        at: 4,
        pays: (2, 1),
        chance: "678446209/16105100000",
    },
    Rung {
        at: 5,
        pays: (4, 1),
        chance: "41385218749/1771561000000",
    },
    Rung {
        at: 6,
        pays: (6, 1),
        chance: "2524498343689/194871710000000",
    },
    Rung {
        at: 7,
        pays: (10, 1),
        chance: "153994398965029/21435888100000000",
    },
    Rung {
        at: 8,
        pays: (15, 1),
        chance: "9393658336866769/2357947691000000000",
    },
    Rung {
        at: 9,
        pays: (25, 1),
        chance: "573013158548872909/259374246010000000000",
    },
    Rung {
        at: 10,
        pays: (50, 1),
        chance: "34953802671481247449/28531167061100000000000",
    },
    Rung {
        at: 11,
        pays: (100, 1),
        chance: "43513917611435838661/28531167061100000000000",
    },
];

/// A bonus bet's paytable, lowest rung first.
pub fn ladder(b: Bonus) -> &'static [Rung] {
    match b {
        Bonus::Low | Bonus::High => STEPS,
        Bonus::Whole => WHOLE,
        Bonus::Beacons => BEACONS,
        Bonus::Cairn => CAIRN,
    }
}

/// The paytable of a par-sheet row, if it is a bonus bet's.
pub fn ladder_of(row: &str) -> Option<&'static [Rung]> {
    Some(ladder(match row {
        "ridge.steps" => Bonus::Low,
        "ridge.whole" => Bonus::Whole,
        "ridge.beacons" => Bonus::Beacons,
        "ridge.cairn" => Bonus::Cairn,
        _ => return None,
    }))
}

/// The totals a LOW, HIGH or WHOLE collects, as a mask of bit `t`.
fn set_of(b: Bonus) -> u16 {
    let bits = |ts: &[u8]| ts.iter().fold(0u16, |m, t| m | (1 << t));
    match b {
        Bonus::Low => bits(&[2, 3, 4, 5, 6]),
        Bonus::High => bits(&[8, 9, 10, 11, 12]),
        _ => bits(&[2, 3, 4, 5, 6, 8, 9, 10, 11, 12]),
    }
}

/// BEACONS' C per unit, exactly, as decimal strings: its numerator.
pub const BEACONS_NUM: &str = "30348505164459050180506808061582201846680894";
/// Its denominator.
pub const BEACONS_DEN: &str = "313236877218085136308247534650162082154042465";
/// [`BEACONS_NUM`] and [`BEACONS_DEN`] as limbs, least significant first.
const B_NUM: Wide = [0x23da05c5516ecd3e, 0x3dae5cbb7d402c8f, 0x15c62, 0, 0, 0];
const B_DEN: Wide = [0x774a3afd3c305461, 0x72f810d921cb754a, 0xe0bc8, 0, 0, 0];
/// The nearest fraction to BEACONS' C with a 63-bit denominator, within 1.6 × 10^-38: what the
/// catalogue shows. Every credit uses the exact figure.
pub const BEACONS_SHOWN: Frac = Frac {
    num: 535485415392054814,
    den: 5526920630992672389,
};

/// A bet's C over its life per unit: the engine's par row, Ridge's own exact figure for NEXT on
/// 4 to 10 and the bonus bets, and for BEACONS the nearest 63-bit fraction ([`BEACONS_SHOWN`];
/// [`life_charges`] credits the exact one).
pub fn life(b: Ridge) -> Frac {
    let f = |num, den| Frac { num, den };
    match b {
        Ridge::Engine(e) => {
            engine::law(engine::law_row(e))
                .expect("every Ridge bet has its engine row")
                .edge
        }
        Ridge::Press(t) => life(Ridge::Engine(E::Win(t))),
        Ridge::Next(4 | 10) => f(1, 8),
        Ridge::Next(5 | 9) => f(1, 9),
        Ridge::Next(_) => f(7, 72),
        Ridge::Bonus(Bonus::Low | Bonus::High) => f(39547, 380380),
        Ridge::Bonus(Bonus::Whole) => f(14205678341, 140744203600),
        Ridge::Bonus(Bonus::Beacons) => BEACONS_SHOWN,
        Ridge::Bonus(Bonus::Cairn) => f(13906138852966960791, 142655835305500000000),
    }
}

/// A bet's exact C over its life per unit, as decimal strings (BEACONS' passes 128 bits).
pub fn life_exact(b: Ridge) -> (String, String) {
    match b {
        Ridge::Bonus(Bonus::Beacons) => (BEACONS_NUM.into(), BEACONS_DEN.into()),
        _ => {
            let f = life(b);
            (f.num.to_string(), f.den.to_string())
        }
    }
}

/// The charges that credit a bet's whole life's C on `stake`: at its fraction, or for a bonus bet
/// exactly as whole units and the rest in 10^-18 of a unit.
pub fn life_charges(b: Ridge, stake: u128) -> Option<Vec<Charge>> {
    match b {
        Ridge::Bonus(Bonus::Beacons) => wide::charges(stake, &B_NUM, &B_DEN),
        Ridge::Bonus(_) => {
            let (whole, frac) = round::cost_of(&[Charge {
                amount: stake,
                edge: life(b),
            }])?;
            Some(wide::split(whole, frac))
        }
        _ => Some(vec![Charge {
            amount: stake,
            edge: life(b),
        }]),
    }
}

/// The most odds can win per unit of the contract's stake: 2:1 on 4 and 10 behind the light
/// side, 5:6 on 6 and 8 behind the dark side.
fn best_odds(dark: bool) -> (u128, u128) {
    if dark {
        (5, 6)
    } else {
        (2, 1)
    }
}

/// A pressed stake: what comes back (`back`, stake and winnings), up to `cap`, down to a whole
/// number of 0.01 MINE, as a book's stakes are. What is not pressed is kept for the bet.
pub fn pressed(back: u128, cap: u128) -> u128 {
    let at = back.min(cap);
    at - at % crate::games::QUANTUM
}

/// The most a YES PRESSING of `stake` on `t` can win over its whole life: it wins, is pressed
/// back up (stake and winnings, at most [`PRESS_CAP`] times its first stake), wins again, until it
/// stands at the cap and wins once more. A bet at the cap cannot be pressed again, so the chain
/// is finite: every win more than doubles what is up. Each win's profit is rounded down as the
/// engine pays it.
pub fn press_chain(t: u8, stake: u128) -> Option<u128> {
    let (n, d) = E::Win(t).best_ratio();
    let cap = stake.checked_mul(PRESS_CAP)?;
    let (mut at, mut profit) = (stake, 0u128);
    for _ in 0..16 {
        let p = at.checked_mul(n)? / d;
        profit = profit.checked_add(p)?;
        let next = pressed(at.checked_add(p)?, cap);
        if at >= cap || next <= at {
            return Some(profit);
        }
        at = next;
    }
    None
}

/// The most a bet of `stake` can win, odds and presses included, rounded down as it is paid.
pub fn best_win(b: Ridge, stake: u128) -> Option<u128> {
    if let Ridge::Press(t) = b {
        return press_chain(t, stake);
    }
    let (n, d) = b.best_ratio();
    let mut p = stake.checked_mul(n)? / d;
    if b.line() {
        let (n, d) = best_odds(b.dark());
        p = p.checked_add(stake.checked_mul(n)? / d)?;
    }
    Some(p)
}

/// A YES, NO or Hard way's C for one roll it works, per unit: minus its mean net on a roll, each
/// roll that decides nothing returning the stake to stand again. `ways` of its own total (the
/// double alone for a Hard way), `against` the ways it loses on. `None` for every other bet.
pub fn per_roll(b: Ridge) -> Option<Frac> {
    let ways = |t: u8| u128::from(6 - (7i16 - i16::from(t)).unsigned_abs() as u8);
    let e = match b {
        Ridge::Engine(e) => e,
        Ridge::Press(t) => E::Win(t),
        _ => return None,
    };
    let (win, lose) = match e {
        E::Win(t) => (ways(t), 6),
        E::Lose(t) => (6, ways(t)),
        // The double wins; the easy ways and the 7 lose.
        E::Hard(t) => (1, ways(t) - 1 + 6),
        _ => return None,
    };
    let (n, d) = e.ratio(0);
    // Per roll, over 36: win × n/d − lose, negated: (lose·d − win·n) / (36 d).
    let num = lose * d - win * n;
    let den = 36 * d;
    let g = gcd(num, den);
    Some(Frac {
        num: num / g,
        den: den / g,
    })
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// The C credited for one roll a bet works on: the whole life's for a line contract and a bonus
/// bet on its first working roll and for a one-roll bet, the one-roll figure for a YES, NO or
/// Hard way.
fn roll_charges(b: Ridge, stake: u128, first: bool) -> Option<Vec<Charge>> {
    if b.standing() {
        Some(vec![Charge {
            amount: stake,
            edge: per_roll(b)?,
        }])
    } else if first {
        life_charges(b, stake)
    } else {
        Some(Vec::new())
    }
}

/// Where one bet of the book stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// A Come or Don't Come at the near edge, waiting for the puck: not working.
    Waiting,
    /// Up and working.
    Up,
    /// Won: its return is stake, odds and profit.
    Won,
    /// Lost.
    Lost,
    /// Pushed: stake and odds back.
    Push,
    /// Taken down whole.
    Down,
}

impl Fate {
    /// Whether it is decided: it will not move again.
    pub fn decided(self) -> bool {
        !matches!(self, Fate::Waiting | Fate::Up)
    }
}

/// One bet of the book on the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lamp {
    /// The bet.
    pub bet: Ridge,
    /// Its stake, in units.
    pub stake: u128,
    /// The odds behind it, in units.
    pub odds: u128,
    /// Its own point: a line contract's, once it has travelled.
    pub point: Option<u8>,
    /// Where it stands.
    pub fate: Fate,
    /// What it returns, the stake included, once decided.
    pub back: u128,
    /// The rolls it has worked.
    pub rolls: u32,
    /// What the last roll did to it, if it worked it.
    pub last: Option<Kind>,
    /// A bonus bet's progress: the totals lit (bit `t`: LOW, HIGH, WHOLE), or the points made
    /// (bit `p`: BEACONS).
    pub marks: u16,
    /// CAIRN's stones: the Pass Line wins of the hand so far.
    pub stones: u8,
    /// Its stake as booked: what a YES PRESSING's presses are capped against.
    pub first: u128,
    /// What its presses left aside: the part of a win not pressed back up, returned with the bet
    /// whatever then becomes of it.
    pub banked: u128,
    /// The roll it won on, counted from the round's first roll, while a press may still follow.
    pub won_at: Option<usize>,
    /// How many times it was pressed.
    pub presses: u8,
}

impl Lamp {
    /// The engine's wager, for one of the engine's bets (a YES PRESSING is the engine's YES).
    pub fn wager(&self) -> Option<engine::Wager> {
        self.bet.engine().map(|bet| engine::Wager {
            bet,
            stake: self.stake,
            odds: self.odds,
            point: self.point,
        })
    }

    /// What it returns, the stake included, once decided: its own return and what its presses
    /// kept aside.
    pub fn gross(&self) -> Option<u128> {
        self.back.checked_add(self.banked)
    }

    /// How far a bonus bet has come: levels lit, beacons lit or stones standing.
    pub fn progress(&self) -> u8 {
        match self.bet {
            Ridge::Bonus(Bonus::Cairn) => self.stones,
            Ridge::Bonus(_) => self.marks.count_ones() as u8,
            _ => 0,
        }
    }

    fn pay(&mut self, n: u128, d: u128) -> Option<()> {
        self.fate = Fate::Won;
        self.back = self.stake.checked_add(self.stake.checked_mul(n)? / d)?;
        self.last = Some(Kind::Win);
        Some(())
    }

    fn lose(&mut self) {
        self.fate = Fate::Lost;
        self.back = 0;
        self.last = Some(Kind::Loss);
    }

    /// A bonus bet's ladder paid at the end of the hand: the highest rung reached, or lost.
    fn pay_at(&mut self, b: Bonus) -> Option<()> {
        let got = self.progress();
        match ladder(b).iter().rev().find(|r| r.at <= got) {
            Some(r) => self.pay(r.pays.0, r.pays.1),
            None => {
                self.lose();
                Some(())
            }
        }
    }

    /// What a roll of `dice` with the puck at `puck` does to a NEXT or a bonus bet that is up.
    fn own_roll(&mut self, puck: Option<u8>, dice: [u8; 2]) -> Option<()> {
        let t = dice[0] + dice[1];
        self.last = Some(Kind::Unresolved);
        match self.bet {
            Ridge::Next(n) => {
                if t == n {
                    let (p, q) = next_ratio(n);
                    self.pay(p, q)?;
                } else {
                    self.lose();
                }
            }
            Ridge::Bonus(b @ (Bonus::Low | Bonus::High | Bonus::Whole)) => {
                let set = set_of(b);
                if t == 7 {
                    self.lose();
                } else {
                    self.marks |= set & (1 << t);
                    if self.marks == set {
                        let r = ladder(b)[0];
                        self.pay(r.pays.0, r.pays.1)?;
                    }
                }
            }
            Ridge::Bonus(Bonus::Beacons) => match puck {
                Some(p) if t == p => {
                    self.marks |= 1 << p;
                    if self.marks.count_ones() == 6 {
                        self.pay_at(Bonus::Beacons)?;
                    }
                }
                Some(_) if t == 7 => self.pay_at(Bonus::Beacons)?,
                _ => {}
            },
            Ridge::Bonus(Bonus::Cairn) => {
                let won = match puck {
                    None => t == 7 || t == 11,
                    Some(p) => t == p,
                };
                if won {
                    self.stones += 1;
                    if self.stones >= CAIRN[CAIRN.len() - 1].at {
                        self.pay_at(Bonus::Cairn)?;
                    }
                } else if puck.is_some() && t == 7 {
                    self.pay_at(Bonus::Cairn)?;
                }
            }
            Ridge::Engine(_) | Ridge::Press(_) => return None,
        }
        Some(())
    }
}

/// The round on the table, replayed from its book and events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// The book's bets, in its order.
    pub lamps: Vec<Lamp>,
    /// The puck: the table's point, or off.
    pub puck: Option<u8>,
    /// The rolls so far.
    pub rolls: Vec<[u8; 2]>,
    /// C credited for the last event (a roll's charges; nothing for a choice).
    pub charges: Vec<Charge>,
    /// Every event so far.
    pub events: Vec<u8>,
    /// For a book that joined a hand in progress, the rolls the hand had thrown before it joined
    /// (they are the first of `rolls`); `None` for a book that opened its hand.
    pub joined: Option<usize>,
    /// Whether the rolls before the book joined are still being replayed: its bets are not yet
    /// on the table.
    pub before: bool,
}

/// The dice a roll's byte names.
pub fn dice_of(byte: u8) -> Option<[u8; 2]> {
    (byte < 36).then(|| [byte / 6 + 1, byte % 6 + 1])
}

impl Table {
    /// A new round's table: the book's bets, nothing rolled, the puck off.
    pub fn new(bets: &[Bet]) -> Option<Table> {
        let lamps = bets
            .iter()
            .map(|b| {
                let bet = bet_of(b.kind)?;
                Some(Lamp {
                    bet,
                    stake: b.amount,
                    odds: 0,
                    point: None,
                    fate: if matches!(bet, Ridge::Engine(E::Come | E::DontCome)) {
                        Fate::Waiting
                    } else {
                        Fate::Up
                    },
                    back: 0,
                    rolls: 0,
                    last: None,
                    marks: 0,
                    stones: 0,
                    first: b.amount,
                    banked: 0,
                    won_at: None,
                    presses: 0,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Table {
            lamps,
            puck: None,
            rolls: Vec::new(),
            charges: Vec::new(),
            events: Vec::new(),
            joined: None,
            before: false,
        })
    }

    /// Whether every bet is decided: the round waits only for [`SETTLE`].
    pub fn done(&self) -> bool {
        !self.before && self.lamps.iter().all(|l| l.fate.decided())
    }

    /// Whether a YES PRESSING that won on the latest roll may be pressed now.
    pub fn pressable(&self) -> bool {
        (0..self.lamps.len()).any(|i| self.press_of(i).is_some())
    }

    /// What PRESS would put back up on bet `i` now, if it may be pressed: a YES PRESSING that won
    /// on the hand's latest roll, standing below its cap, whose stake and winnings come to more
    /// than it stands at.
    fn press_of(&self, i: usize) -> Option<u128> {
        let l = self.lamps.get(i)?;
        let latest = self.rolls.len().checked_sub(1)?;
        if !matches!(l.bet, Ridge::Press(_)) || l.fate != Fate::Won || l.won_at != Some(latest) {
            return None;
        }
        let cap = l.first.checked_mul(PRESS_CAP)?;
        let at = pressed(l.back, cap);
        (l.stake < cap && at > l.stake).then_some(at)
    }

    /// Whether a bet waits at the near edge, not working: a Come or Don't Come before its first
    /// roll with the puck on.
    pub fn waiting(&self) -> bool {
        self.lamps.iter().any(|l| l.fate == Fate::Waiting)
    }

    /// What a choice adds to the stake, or why it is not allowed now.
    pub fn allows(&self, choice: u8) -> Result<u128, &'static str> {
        let lamp = |i: u8| self.lamps.get(usize::from(i)).ok_or("house/not-now");
        if self.before {
            return Err("house/not-now");
        }
        match choice {
            ROLL if !self.done() => Ok(0),
            SETTLE if self.done() => Ok(0),
            IDLE if self.waiting() => Ok(0),
            c if (TAKE..ODDS).contains(&c) => {
                let l = lamp(c - TAKE)?;
                let removable = match l.fate {
                    Fate::Waiting => true,
                    Fate::Up => l.bet.standing(),
                    _ => false,
                };
                if removable {
                    Ok(0)
                } else {
                    Err("house/not-now")
                }
            }
            c if (ODDS..PRESS).contains(&c) => {
                let l = lamp(c - ODDS)?;
                if l.fate == Fate::Up && l.bet.line() && l.point.is_some() && l.odds == 0 {
                    Ok(l.stake)
                } else {
                    Err("house/not-now")
                }
            }
            // A press adds nothing to the round's stake: what goes back up is the bet's own
            // stake and winnings, which the round's worst case reserved.
            c if (PRESS..PRESS_END).contains(&c) => self
                .press_of(usize::from(c - PRESS))
                .map(|_| 0)
                .ok_or("house/not-now"),
            _ => Err("house/not-now"),
        }
    }

    /// Applies one event; `None` if it is not one the table allows now.
    pub fn apply(&mut self, event: u8) -> Option<()> {
        self.charges.clear();
        if event == JOIN {
            if self.events.is_empty() {
                self.before = true;
            } else if self.before && !self.rolls.is_empty() {
                joinable(&self.lamps, self.puck).ok()?;
                self.before = false;
                self.joined = Some(self.rolls.len());
            } else {
                return None;
            }
        } else if self.before {
            // A roll of the hand before this book joined: the puck moves, no bet is touched.
            let dice = dice_of(event)?;
            self.puck = engine::next_point(self.puck, dice[0] + dice[1]);
            self.rolls.push(dice);
        } else if let Some(dice) = dice_of(event) {
            self.allows(ROLL).ok()?;
            self.roll(dice)?;
        } else {
            self.allows(event).ok()?;
            match event {
                IDLE => {
                    for l in self.lamps.iter_mut().filter(|l| l.fate == Fate::Waiting) {
                        l.fate = Fate::Down;
                        l.back = l.stake.checked_add(l.odds)?;
                        l.last = None;
                    }
                }
                c if (TAKE..ODDS).contains(&c) => {
                    let l = &mut self.lamps[usize::from(c - TAKE)];
                    l.fate = Fate::Down;
                    l.back = l.stake.checked_add(l.odds)?;
                    l.last = None;
                }
                c if (ODDS..PRESS).contains(&c) => {
                    let l = &mut self.lamps[usize::from(c - ODDS)];
                    l.odds = l.stake;
                }
                c if (PRESS..PRESS_END).contains(&c) => {
                    let i = usize::from(c - PRESS);
                    let at = self.press_of(i)?;
                    let l = &mut self.lamps[i];
                    l.banked = l.banked.checked_add(l.back.checked_sub(at)?)?;
                    l.stake = at;
                    l.back = 0;
                    l.fate = Fate::Up;
                    l.last = None;
                    l.won_at = None;
                    l.presses += 1;
                }
                _ => return None,
            }
        }
        self.events.push(event);
        Some(())
    }

    /// One roll: the engine's bets by the engine's rules, NEXT and the bonus bets by Ridge's, with
    /// the C of what was at risk on it.
    fn roll(&mut self, dice: [u8; 2]) -> Option<()> {
        let puck = self.puck;
        for l in &mut self.lamps {
            l.last = None;
            // A waiting Come walks to the table the moment a roll is made with the puck on.
            if l.fate == Fate::Waiting && puck.is_some() {
                l.fate = Fate::Up;
            }
        }
        let working: Vec<usize> = (0..self.lamps.len())
            .filter(|i| self.lamps[*i].fate == Fate::Up)
            .collect();
        let engine_lamps: Vec<usize> = working
            .iter()
            .copied()
            .filter(|i| self.lamps[*i].bet.engine().is_some())
            .collect();
        let wagers: Vec<engine::Wager> = engine_lamps
            .iter()
            .map(|i| self.lamps[*i].wager())
            .collect::<Option<_>>()?;
        let (next, _, out) = engine::roll(puck, &wagers, dice, |_| false)?;
        let mut settled = engine_lamps.iter().zip(out);
        for i in working {
            let l = &mut self.lamps[i];
            self.charges
                .extend(roll_charges(l.bet, l.stake, l.rolls == 0)?);
            l.rolls += 1;
            if l.bet.engine().is_some() {
                let (_, s) = settled.next()?;
                l.last = Some(s.kind);
                match s.kind {
                    Kind::Win => {
                        l.fate = Fate::Won;
                        l.back = s.gross;
                        if matches!(l.bet, Ridge::Press(_)) {
                            l.won_at = Some(self.rolls.len());
                        }
                    }
                    Kind::Loss => {
                        l.fate = Fate::Lost;
                        l.back = 0;
                    }
                    Kind::Push => {
                        l.fate = Fate::Push;
                        l.back = s.gross;
                    }
                    Kind::Travel => l.point = Some(dice[0] + dice[1]),
                    Kind::Unresolved | Kind::Off => {}
                }
            } else {
                l.own_roll(puck, dice)?;
            }
        }
        self.puck = next;
        self.rolls.push(dice);
        Some(())
    }

    /// Each bet's return, the stake included: once every bet is decided.
    pub fn returns(&self) -> Option<Vec<u128>> {
        if !self.done() {
            return None;
        }
        self.lamps.iter().map(Lamp::gross).collect()
    }

    /// The hand as the table has seen it: every roll, the book's own and those before it joined.
    pub fn story(&self) -> Story {
        story(&self.rolls)
    }
}

/// Whether a book may join a hand whose puck stands at `puck`: no bonus bet (they ride a hand
/// from its first roll and are priced from it), and a Pass Line or Don't Pass only on a come-out
/// (their C is their life from a come-out roll; a Don't Pass set on a point would be a bet the
/// player is favoured on). Every other bet's C does not depend on the puck: a Come or Don't Come
/// is priced from its own first roll, and YES, NO, the Hard ways, the Field and NEXT per roll.
pub fn joinable(lamps: &[Lamp], puck: Option<u8>) -> Result<(), &'static str> {
    for l in lamps {
        if l.bet.bonus() {
            return Err("house/bonus-locked");
        }
        if puck.is_some() && matches!(l.bet, Ridge::Engine(E::Pass | E::DontPass)) {
            return Err("house/not-now");
        }
        if matches!(l.bet, Ridge::Engine(E::Craps | E::Ce)) {
            return Err("house/no-such-bet");
        }
    }
    Ok(())
}

/// What a hand of rolls has come to, whatever was bet on it: what the page shows on the wall and
/// what BEACONS and CAIRN count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Story {
    /// Every roll, in order.
    pub rolls: Vec<[u8; 2]>,
    /// The puck now: the table's point, or off.
    pub puck: Option<u8>,
    /// The roll that set the point now on, counted from the hand's first roll.
    pub point_at: Option<usize>,
    /// Each roll that set a point (the puck went on), in order.
    pub set: Vec<usize>,
    /// Each roll that made a point (its total again before a 7), in order.
    pub made: Vec<usize>,
    /// How many times each total was thrown, by total (2 to 12; 0 and 1 stay zero).
    pub totals: [u32; 13],
    /// The different points made, as bit `p`: BEACONS' beacons.
    pub points_made: u16,
    /// The Pass Line wins of the hand: a come-out 7 or 11, or a point made. CAIRN's stones.
    pub pass_wins: u32,
    /// Whether the hand has ended: its last roll was a seven-out (a 7 with the puck on).
    pub seven_out: bool,
}

/// The story of a hand from its rolls. A roll after a seven-out starts nothing: the hand is over.
pub fn story(rolls: &[[u8; 2]]) -> Story {
    let mut s = Story {
        rolls: rolls.to_vec(),
        puck: None,
        point_at: None,
        set: Vec::new(),
        made: Vec::new(),
        totals: [0; 13],
        points_made: 0,
        pass_wins: 0,
        seven_out: false,
    };
    for (i, d) in rolls.iter().enumerate() {
        let t = d[0] + d[1];
        s.totals[usize::from(t.min(12))] += 1;
        s.seven_out = false;
        match s.puck {
            None => {
                if t == 7 || t == 11 {
                    s.pass_wins += 1;
                }
            }
            Some(p) if t == p => {
                s.pass_wins += 1;
                s.points_made |= 1 << p;
                s.made.push(i);
            }
            Some(_) if t == 7 => s.seven_out = true,
            Some(_) => {}
        }
        let next = engine::next_point(s.puck, t);
        if s.puck.is_none() && next.is_some() {
            s.set.push(i);
            s.point_at = Some(i);
        }
        if next.is_none() {
            s.point_at = None;
        }
        s.puck = next;
    }
    s
}

/// The rolls among a round's events, in order: the hand's rolls before the book joined and its
/// own, never a choice.
pub fn rolls_of(events: &[u8]) -> Vec<[u8; 2]> {
    events.iter().filter_map(|e| dice_of(*e)).collect()
}

/// The table a book and its events come to, every event checked by the rules. `None` if the book
/// or any event is not one the round could have taken.
pub fn replay(bets: &[Bet], events: &[u8]) -> Option<Table> {
    let mut t = Table::new(bets)?;
    for e in events {
        t.apply(*e)?;
    }
    Some(t)
}

/// The game.
pub struct Craps;

impl Craps {
    fn step_of(t: Table) -> Option<Step> {
        Some(Step::Open {
            charges: t.charges.clone(),
            shown: t.events,
        })
    }
}

impl Game for Craps {
    fn id(&self) -> GameId {
        CRAPS
    }

    fn name(&self) -> &'static str {
        "craps"
    }

    fn catalogue(&self) -> Vec<Entry> {
        (0..k::END)
            .filter(|kind| *kind != k::ANY_CRAPS)
            .map(|kind| {
                let b = bet_of(kind).expect("every id names a bet");
                let (label, mnemonic) = names(b);
                let (n, d) = b.best_ratio();
                // The most a unit can win, odds and presses included, rounded up: the largest stake
                // of a bet is the headroom over it. A YES PRESSING is priced at a stake that every
                // pressed amount divides (9 MINE): its presses go up in whole 0.01 MINE, and at any
                // stake they win no more per unit than there.
                let unit = if matches!(b, Ridge::Press(_)) {
                    900 * crate::games::QUANTUM
                } else {
                    1_000_000u128
                };
                let pays = best_win(b, unit).expect("small").div_ceil(unit);
                Entry {
                    kind,
                    label,
                    mnemonic,
                    wager: row(b),
                    pays,
                    ratio: Some((n, d)),
                    half_on_tie: false,
                    edge: life(b),
                    removable: b.standing() || matches!(b, Ridge::Engine(E::Come | E::DontCome)),
                }
            })
            .collect()
    }

    /// The stake and 1x odds on every line contract; every bet's best win, odds included, summed.
    fn worst(&self, bets: &[Bet]) -> Option<Worst> {
        let mut most_stake = 0u128;
        let mut max_profit = 0u128;
        for b in bets {
            let e = bet_of(b.kind)?;
            most_stake = most_stake.checked_add(b.amount)?;
            if e.line() {
                most_stake = most_stake.checked_add(b.amount)?;
            }
            max_profit = max_profit.checked_add(best_win(e, b.amount)?)?;
        }
        Some(Worst {
            most_stake,
            max_profit,
        })
    }

    /// Nothing at acceptance: each roll's C is credited with the roll.
    fn charges(&self, _bets: &[Bet]) -> Vec<Charge> {
        Vec::new()
    }

    /// The come-out roll, the player's first.
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let mut t = Table::new(bets)?;
        t.apply(draws.int(36) as u8)?;
        Self::step_of(t)
    }

    fn raise(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
    ) -> Result<u128, &'static str> {
        replay(bets, shown).ok_or("house/not-now")?.allows(choice)
    }

    fn act(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
        draws: &mut Draws,
    ) -> Option<Step> {
        let mut t = replay(bets, shown)?;
        if choice == SETTLE {
            let returns = t.returns()?;
            let mut outcome = t.events;
            outcome.push(SETTLE);
            return Some(Step::Done { outcome, returns });
        }
        let event = if choice == ROLL {
            draws.int(36) as u8
        } else {
            choice
        };
        t.apply(event)?;
        // A take-down that leaves nothing up settles at once: no roll is waiting to be charged
        // (unless a YES PRESSING that won on the latest roll may still be pressed).
        if event >= 36 && t.done() && !t.pressable() {
            let returns = t.returns()?;
            let mut outcome = t.events;
            outcome.push(SETTLE);
            return Some(Step::Done { outcome, returns });
        }
        Self::step_of(t)
    }

    /// The timeout rule's clock: a millisecond, so that a round whose bets are all decided settles
    /// in the next block.
    fn decision_ms(&self) -> u64 {
        1
    }

    /// A round whose bets are all decided settles in the next block; one with a bet waiting at
    /// the near edge waits [`IDLE_MS`], then the waiting bets come down; one whose bets are all
    /// working waits for the player however long, and is not looked at again until it moves.
    fn wait_ms(&self, bets: &[Bet], shown: &[u8]) -> u64 {
        match replay(bets, shown) {
            Some(t) if t.done() && t.pressable() => PRESS_MS,
            Some(t) if t.done() => 1,
            Some(t) if t.waiting() => IDLE_MS,
            _ => 0,
        }
    }

    fn timeout(&self, bets: &[Bet], shown: &[u8]) -> Timeout {
        match replay(bets, shown) {
            Some(t) if t.done() => Timeout::Choose(SETTLE),
            Some(t) if t.waiting() => Timeout::Choose(IDLE),
            _ => Timeout::Wait,
        }
    }

    /// A settled round's outcome is its events then [`SETTLE`]: the book replayed on them.
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (last, events) = outcome.split_last()?;
        if *last != SETTLE {
            return None;
        }
        replay(bets, events)?.returns()
    }

    /// PRESS puts a win back at risk.
    fn presses(&self, choice: u8) -> bool {
        (PRESS..PRESS_END).contains(&choice)
    }

    /// A round is a shooter's hand: a later book of the same account may join it.
    fn hands(&self) -> bool {
        true
    }

    /// ROLL moves the whole hand.
    fn hand_choice(&self, choice: u8) -> bool {
        choice == ROLL
    }

    /// A roll: the dice, as every round's own step draws them.
    fn hand_event(&self, choice: u8, draws: &mut Draws) -> Option<u8> {
        (choice == ROLL).then(|| draws.int(36) as u8)
    }

    /// A hand is over at its seven-out.
    fn hand_over(&self, events: &[u8]) -> bool {
        story(&rolls_of(events)).seven_out
    }

    /// A book joins a hand after its first roll and before its seven-out, with no bonus bet, and
    /// a Pass Line or Don't Pass only on a come-out ([`joinable`]): its round shows [`JOIN`], the
    /// hand's rolls so far, [`JOIN`].
    fn join(&self, bets: &[Bet], events: &[u8]) -> Result<Vec<u8>, &'static str> {
        let rolls = rolls_of(events);
        if rolls.is_empty() || rolls.len() != events.len() {
            return Err("house/not-now");
        }
        let s = story(&rolls);
        if s.seven_out {
            return Err("house/hand-over");
        }
        let table = Table::new(bets).ok_or("house/no-such-bet")?;
        joinable(&table.lamps, s.puck)?;
        let mut shown = Vec::with_capacity(events.len() + 2);
        shown.push(JOIN);
        shown.extend_from_slice(events);
        shown.push(JOIN);
        replay(bets, &shown).ok_or("house/not-now")?;
        Ok(shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacons_limbs_are_the_decimal_strings() {
        assert_eq!(wide::parse(BEACONS_NUM), Some(B_NUM));
        assert_eq!(wide::parse(BEACONS_DEN), Some(B_DEN));
    }

    #[test]
    fn every_step_of_a_book_of_every_bet_sums_its_charges() {
        // The bonus bets credit at denominators 1 and 10^18, so the least common denominator of a
        // roll's charges stays small, whatever else is up.
        let bets: Vec<Bet> = Craps
            .catalogue()
            .into_iter()
            .map(|entry| Bet {
                kind: entry.kind,
                amount: 1_234_567 * 10u128.pow(16),
            })
            .collect();
        for d in 0..36u8 {
            let t = replay(&bets, &[d]).expect("a roll");
            assert!(round::cost_of(&t.charges).is_some(), "roll {d}");
        }
    }
}
