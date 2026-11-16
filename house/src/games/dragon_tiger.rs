//! Dragon Tiger, with Tie and Suited Tie, the Adit's Mist: a round of one draw, two cards from a
//! fresh 8-deck shoe (G19), the engine's settlement (`mine-edge-rules`). The worked example of a
//! card game in `docs/build/HOUSE-API.md`.
//!
//! Beside the engine's four bets, Mist's own depth bets (`docs/design/MECHANICS.md` 3.2), settled
//! on the same two cards and priced in `docs/build/par/mist.md`, "The depth bets": DEEP (neither
//! card above 7, returns ×3.3), ABYSS (neither above 3, ×18) and SUMMIT (a king shows, ×6.45).
//! The round's outcome is the same four bytes; a depth bet's result is a function of the two ranks
//! in it, so the page stages it from the settled record alone ([`depth_of`]).

use crate::draw::Draws;
use crate::games::{Bet, DRAGON_TIGER};
use crate::rules::{Entry, Game};
use mine_edge_rules::card::Card;
use mine_edge_rules::dragon_tiger::{self, Bet as Target, Round as Deal};
use mine_edge_rules::law::{self, Frac, Law, Net};
use mine_kernel::GameId;

/// The bet ids. Suited Tie, the engine's fourth target, is offered since Mist (CASINO-GAMES.md
/// entry 11, which supersedes G20's list): its law is the engine's, 58/415.
pub mod dt {
    /// Dragon higher, 1:1, half back on a tie.
    pub const DRAGON: u64 = 1;
    /// Tiger higher, 1:1, half back on a tie.
    pub const TIGER: u64 = 2;
    /// Equal ranks, 11:1.
    pub const TIE: u64 = 3;
    /// Equal ranks and suits, 50:1.
    pub const SUITED_TIE: u64 = 4;
    /// DEEP: neither card above 7, 23:10 (returns ×3.3).
    pub const DEEP: u64 = 5;
    /// ABYSS: neither card above 3, 17:1 (returns ×18).
    pub const ABYSS: u64 = 6;
    /// SUMMIT: a king shows, 109:20 (returns ×6.45).
    pub const SUMMIT: u64 = 7;
}

/// A depth bet (MECHANICS 3.2): a second question on the same two cards, how deep the deal lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// Neither card's rank is above 7.
    Deep,
    /// Neither card's rank is above 3.
    Abyss,
    /// At least one card is a king.
    Summit,
}

impl Depth {
    /// Every depth bet, in id order.
    pub const ALL: [Self; 3] = [Self::Deep, Self::Abyss, Self::Summit];

    /// The depth bet a bet id names, if any.
    pub fn of(kind: u64) -> Option<Self> {
        match kind {
            dt::DEEP => Some(Self::Deep),
            dt::ABYSS => Some(Self::Abyss),
            dt::SUMMIT => Some(Self::Summit),
            _ => None,
        }
    }

    /// Its bet id.
    pub fn kind(self) -> u64 {
        match self {
            Self::Deep => dt::DEEP,
            Self::Abyss => dt::ABYSS,
            Self::Summit => dt::SUMMIT,
        }
    }

    /// Its label and short name.
    pub fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Deep => ("Deep", "dp"),
            Self::Abyss => ("Abyss", "ab"),
            Self::Summit => ("Summit", "su"),
        }
    }

    /// Whether it wins on two ranks, ace 1 to king 13.
    pub fn wins(self, a: u8, b: u8) -> bool {
        match self {
            Self::Deep => a <= 7 && b <= 7,
            Self::Abyss => a <= 3 && b <= 3,
            Self::Summit => a == 13 || b == 13,
        }
    }

    /// What it pays, `(n, d)` for `n:d`: what one staked returns on a win is `(n + d) / d`.
    pub fn ratio(self) -> (u128, u128) {
        match self {
            Self::Deep => (23, 10),
            Self::Abyss => (17, 1),
            Self::Summit => (109, 20),
        }
    }

    /// What a stake returns on a win, the stake included, rounded down: `stake × (n + d) / d`.
    /// Exact for every stake the house takes (a whole number of 0.01 MINE).
    pub fn gross(self, stake: u128) -> Option<u128> {
        let (n, d) = self.ratio();
        Some(stake.checked_mul(n + d)? / d)
    }

    /// Its law (`docs/build/par/mist.md`, "The depth bets").
    pub fn law(self) -> &'static Law {
        match self {
            Self::Deep => &DEEP_LAW,
            Self::Abyss => &ABYSS_LAW,
            Self::Summit => &SUMMIT_LAW,
        }
    }
}

const fn f(num: u128, den: u128) -> Frac {
    Frac { num, den }
}

const fn n(num: i128, den: u128) -> Net {
    Net { num, den }
}

/// DEEP's law: both cards from the 224 of ranks 1 to 7, 224 × 223 of 416 × 415 ordered deals.
/// `max_profit` is the best net per unit rounded up (2.3 is held as 3), as `Entry::pays` is.
pub static DEEP_LAW: Law = Law {
    wager: "mist.deep",
    edge: f(2437, 53950),
    max_profit: 3,
    outcomes: &[(f(3834, 5395), n(-1, 1)), (f(1561, 5395), n(23, 10))],
};

/// ABYSS's law: both cards from the 96 of ranks 1 to 3, 96 × 95 of 416 × 415.
pub static ABYSS_LAW: Law = Law {
    wager: "mist.abyss",
    edge: f(53, 1079),
    max_profit: 17,
    outcomes: &[(f(1022, 1079), n(-1, 1)), (f(57, 1079), n(17, 1))],
};

/// SUMMIT's law: not both from the 384 cards below the king, 1 − 384 × 383 / (416 × 415).
/// `max_profit` 5.45 is held as 6.
pub static SUMMIT_LAW: Law = Law {
    wager: "mist.summit",
    edge: f(4829, 107900),
    max_profit: 6,
    outcomes: &[(f(4596, 5395), n(-1, 1)), (f(799, 5395), n(109, 20))],
};

/// A depth bet's law by its par-sheet row, for the catalogue's `law` (`view::entry`).
pub fn law(wager: &str) -> Option<&'static Law> {
    Depth::ALL
        .into_iter()
        .map(Depth::law)
        .find(|l| l.wager == wager)
}

/// Which depth bets a settled outcome wins, in id order (DEEP, ABYSS, SUMMIT): what the page
/// stages from the record's four bytes. `None` for bytes that are not a deal.
pub fn depth_of(outcome: &[u8]) -> Option<[bool; 3]> {
    let d = deal_of(outcome)?;
    Some(Depth::ALL.map(|x| x.wins(d.dragon.rank, d.tiger.rank)))
}

/// The decks in the shoe.
pub const DECKS: u16 = 8;

/// The target a bet id names, if any.
pub fn target(kind: u64) -> Option<Target> {
    match kind {
        dt::DRAGON => Some(Target::Dragon),
        dt::TIGER => Some(Target::Tiger),
        dt::TIE => Some(Target::Tie),
        dt::SUITED_TIE => Some(Target::SuitedTie),
        _ => None,
    }
}

/// The two cards an outcome's bytes name: Dragon's rank and suit, then Tiger's.
pub fn deal_of(outcome: &[u8]) -> Option<Deal> {
    let [a, s, b, t] = *outcome else { return None };
    let card =
        |rank: u8, suit: u8| ((1..=13).contains(&rank) && suit < 4).then_some(Card { rank, suit });
    Some(Deal {
        dragon: card(a, s)?,
        tiger: card(b, t)?,
    })
}

/// The game.
pub struct DragonTiger;

impl Game for DragonTiger {
    fn id(&self) -> GameId {
        DRAGON_TIGER
    }

    fn name(&self) -> &'static str {
        "dragon-tiger"
    }

    fn catalogue(&self) -> Vec<Entry> {
        let depth = Depth::ALL.into_iter().map(|x| {
            let (label, mnemonic) = x.names();
            let (n, d) = x.ratio();
            let l = x.law();
            Entry {
                kind: x.kind(),
                label: label.to_string(),
                mnemonic: mnemonic.to_string(),
                wager: l.wager,
                // The most a unit wins, rounded up: DEEP's 23:10 is held as 3, SUMMIT's 109:20 as 6.
                pays: n.div_ceil(d),
                ratio: (d != 1).then_some((n, d)),
                half_on_tie: false,
                edge: l.edge,
                removable: false,
            }
        });
        [dt::DRAGON, dt::TIGER, dt::TIE, dt::SUITED_TIE]
            .into_iter()
            .filter_map(|kind| {
                let b = target(kind)?;
                let l =
                    law::law(law::dragon_tiger_wager(b)).expect("every vendored target has a law");
                Some(Entry {
                    kind,
                    label: b.name().to_string(),
                    mnemonic: b.mnemonic().to_string(),
                    wager: l.wager,
                    pays: b.win_multiple() - 1,
                    ratio: None,
                    half_on_tie: matches!(b, Target::Dragon | Target::Tiger),
                    edge: l.edge,
                    removable: false,
                })
            })
            .chain(depth)
            .collect()
    }

    /// Dragon higher, Tiger higher, equal ranks of two suits, equal ranks of one suit; then every
    /// ordered pair of ranks of two suits and every rank twice in one suit (184 deals in all), one
    /// of every class a book's return can depend on (the order of the ranks, a tie, a suited tie,
    /// and each depth bet's ranks), so the worst case nets every bet against every other.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        let mut out = vec![
            vec![2, 0, 1, 0],
            vec![1, 0, 2, 0],
            vec![1, 0, 1, 1],
            vec![1, 0, 1, 0],
        ];
        for a in 1..=13u8 {
            for b in 1..=13u8 {
                for o in [vec![a, 0, b, 1], vec![a, 0, b, 0]] {
                    if (o[1] != o[3] || a == b) && !out.contains(&o) {
                        out.push(o);
                    }
                }
            }
        }
        out
    }

    /// Dragon's card, then Tiger's, the first two of a fresh shoe.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        let mut shown = Vec::new();
        let dragon = draws.card(DECKS, &mut shown);
        let tiger = draws.card(DECKS, &mut shown);
        vec![dragon.rank, dragon.suit, tiger.rank, tiger.suit]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let deal = deal_of(outcome)?;
        bets.iter()
            .map(|b| {
                if let Some(x) = Depth::of(b.kind) {
                    let won = x.wins(deal.dragon.rank, deal.tiger.rank);
                    let gross = x.gross(b.amount)?;
                    return Some(if won { gross } else { 0 });
                }
                let t = target(b.kind)?;
                b.amount.checked_mul(t.win_multiple())?;
                Some(dragon_tiger::settlement(t, b.amount, deal).gross)
            })
            .collect()
    }
}
