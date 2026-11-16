//! `Bolt`, a test-only fixture game with lightning (`docs/design/LIGHTNING.md`), written only
//! against `mine_house::Game`: a round of one draw, one digit from 0 to 9, and four bets in three
//! tempers. It proves the interface; it is not a game of the casino.
//!
//! | Kind | Bet | Temper | Wins on | Returns | Struck |
//! |---|---|---|---|---|---|
//! | 0 | LOW | CALM | 0 to 4 | x1.96 | never |
//! | 1 | LOW | STRUCK (table 0) | 0 to 4 | x1.71 | 2 in 25: x2, x3, x4, x5 at 10, 6, 3, 1 of 20 |
//! | 2 | HIGH | STORM (table 1) | 5 to 9 | x1.64 | 1 in 50: x5, x10, x25, x50 at 12, 5, 2, 1 of 20 |
//! | 3 | NINE | STORM (table 1) | 9 | x8 | as HIGH: x400 at most, a long shot |
//!
//! C per unit, exactly (the strike is independent of the digit, so a winning bet returns its
//! unstruck return times its table's mean, 57/50 for STRUCK and 119/100 for STORM): LOW CALM 1/50,
//! LOW STRUCK 253/10000, HIGH STORM 121/5000, NINE STORM 6/125.
//!
//! `Overcast` breaks the cap: a bet of x31 under STORM would return x1,550 struck.
#![allow(dead_code)]

use mine_edge_rules::law::Frac;
use mine_house::draw::Draws;
use mine_house::games::Bet;
use mine_house::rules::{Entry, Game, Lightning};
use mine_kernel::GameId;

/// The fixture's number: flag bit 24.
pub const BOLT: GameId = GameId(124);
/// The cap-breaking fixture's number: flag bit 25.
pub const OVERCAST: GameId = GameId(125);

/// LOW, calm.
pub const LOW_CALM: u64 = 0;
/// LOW, struck.
pub const LOW_STRUCK: u64 = 1;
/// HIGH, storm.
pub const HIGH_STORM: u64 = 2;
/// NINE, storm.
pub const NINE_STORM: u64 = 3;

/// The tempers: STRUCK, then STORM.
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

/// A bet of the fixture: kind, label, hundredths returned on a win, digits it wins on, C per unit.
type Row = (u64, &'static str, u128, &'static [u8], (u128, u128));

/// Each bet.
const BETS: [Row; 4] = [
    (LOW_CALM, "Low", 196, &[0, 1, 2, 3, 4], (1, 50)),
    (
        LOW_STRUCK,
        "Low struck",
        171,
        &[0, 1, 2, 3, 4],
        (253, 10_000),
    ),
    (
        HIGH_STORM,
        "High storm",
        164,
        &[5, 6, 7, 8, 9],
        (121, 5_000),
    ),
    (NINE_STORM, "Nine storm", 800, &[9], (6, 125)),
];

/// The game.
pub struct Bolt;

fn entry(kind: u64, label: &str, hundredths: u128, c: (u128, u128)) -> Entry {
    Entry {
        kind,
        label: label.into(),
        mnemonic: label.into(),
        wager: "fixture",
        pays: (hundredths - 100).div_ceil(100),
        ratio: Some((hundredths - 100, 100)),
        half_on_tie: false,
        edge: Frac { num: c.0, den: c.1 },
        removable: false,
    }
}

impl Game for Bolt {
    fn id(&self) -> GameId {
        BOLT
    }

    fn name(&self) -> &'static str {
        "bolt"
    }

    fn catalogue(&self) -> Vec<Entry> {
        BETS.iter()
            .map(|(k, l, h, _, c)| entry(*k, l, *h, *c))
            .collect()
    }

    fn outcomes(&self) -> Vec<Vec<u8>> {
        (0..10).map(|d| vec![d]).collect()
    }

    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(10) as u8]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [d] = *outcome else { return None };
        if d > 9 {
            return None;
        }
        bets.iter()
            .map(|b| {
                let (_, _, h, on, _) = BETS.iter().find(|x| x.0 == b.kind)?;
                Some(if on.contains(&d) {
                    b.amount.checked_mul(*h)? / 100
                } else {
                    0
                })
            })
            .collect()
    }

    fn tempers(&self) -> &'static [Lightning] {
        &TEMPERS
    }

    fn temper(&self, kind: u64) -> Option<usize> {
        match kind {
            LOW_STRUCK => Some(0),
            HIGH_STORM | NINE_STORM => Some(1),
            _ => None,
        }
    }
}

/// A game whose STORM bet of x31 would return x1,550 struck: past the cap.
pub struct Overcast;

impl Game for Overcast {
    fn id(&self) -> GameId {
        OVERCAST
    }

    fn name(&self) -> &'static str {
        "overcast"
    }

    fn catalogue(&self) -> Vec<Entry> {
        vec![
            entry(0, "Low", 196, (1, 50)),
            entry(1, "Long storm", 3_100, (1, 50)),
        ]
    }

    fn outcomes(&self) -> Vec<Vec<u8>> {
        (0..100).map(|d| vec![d]).collect()
    }

    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(100) as u8]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [d] = *outcome else { return None };
        Some(
            bets.iter()
                .map(|b| match (b.kind, d) {
                    (0, 0..=49) => b.amount * 196 / 100,
                    (1, 0..=2) => b.amount * 31,
                    _ => 0,
                })
                .collect(),
        )
    }

    fn tempers(&self) -> &'static [Lightning] {
        &TEMPERS
    }

    fn temper(&self, kind: u64) -> Option<usize> {
        (kind == 1).then_some(1)
    }
}
