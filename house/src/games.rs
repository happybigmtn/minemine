//! The casino's games and their catalogue (`docs/build/HOUSE-API.md`, "Catalogue"): which bets a
//! book may hold, what each pays, and its expected cost C per unit staked, all from the vendored
//! EDGE engine (`mine-edge-rules`). Nothing here is a rule of its own: a bet's id names one of the
//! engine's targets, and its payout and law are the engine's.

use mine_edge_rules::american_roulette::Bet as RBet;
use mine_edge_rules::dragon_tiger::Bet as DBet;
use mine_edge_rules::law::{self, Frac, Law};
use mine_kernel::{GameId, MINE};
use std::sync::OnceLock;

/// American Roulette, 38 pockets (G2).
pub const ROULETTE: GameId = GameId(100);
/// Dragon Tiger, with Tie.
pub const DRAGON_TIGER: GameId = GameId(101);
/// Craps, the full catalogue: a later slice.
pub const CRAPS: GameId = GameId(102);
/// Blackjack: a later slice.
pub const BLACKJACK: GameId = GameId(103);
/// Baccarat: a later slice.
pub const BACCARAT: GameId = GameId(104);

/// The games this build settles. A game also needs its kernel flag on to take a book.
pub const GAMES: [GameId; 2] = [ROULETTE, DRAGON_TIGER];

/// The most bets one book may hold: enough for every straight-up on the wheel and more.
pub const MOST_BETS: usize = 48;

/// Every bet is a whole number of hundredths of a MINE, so that a Dragon Tiger tie's half back
/// is exact.
pub const QUANTUM: u128 = MINE / 100;

/// The least bet: 0.1 MINE (G29).
pub const LEAST_BET: u128 = MINE / 10;

/// Dragon Tiger's bet ids. Suited Tie is the engine's, and not offered (G20).
pub mod dt {
    /// Dragon higher, 1:1, half back on a tie.
    pub const DRAGON: u64 = 1;
    /// Tiger higher, 1:1, half back on a tie.
    pub const TIGER: u64 = 2;
    /// Equal ranks, 11:1.
    pub const TIE: u64 = 3;
}

/// One bet of a book: a catalogue id and its stake in units of 10^-18 MINE.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bet {
    /// The bet's id in its game's catalogue.
    pub kind: u64,
    /// Its stake.
    pub amount: u128,
}

/// A bet's target in the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// An American Roulette target.
    Roulette(RBet),
    /// A Dragon Tiger target.
    DragonTiger(DBet),
}

/// The engine's 159 American Roulette targets, in its order: a Roulette bet's id is its place.
pub fn roster() -> &'static [RBet] {
    static ROSTER: OnceLock<Vec<RBet>> = OnceLock::new();
    ROSTER.get_or_init(RBet::roster)
}

/// The target a bet id names at a game, if any.
pub fn target(game: GameId, kind: u64) -> Option<Target> {
    match game {
        ROULETTE => roster()
            .get(usize::try_from(kind).ok()?)
            .copied()
            .map(Target::Roulette),
        DRAGON_TIGER => match kind {
            dt::DRAGON => Some(Target::DragonTiger(DBet::Dragon)),
            dt::TIGER => Some(Target::DragonTiger(DBet::Tiger)),
            dt::TIE => Some(Target::DragonTiger(DBet::Tie)),
            _ => None,
        },
        _ => None,
    }
}

/// The engine's law of a target.
pub fn law_of(t: Target) -> &'static Law {
    let id = match t {
        Target::Roulette(b) => law::roulette_wager(b),
        Target::DragonTiger(b) => law::dragon_tiger_wager(b),
    };
    law::law(id).expect("every vendored target has a law")
}

/// What a win pays to one staked, `b` of `b:1`.
pub fn pays(t: Target) -> u128 {
    match t {
        Target::Roulette(b) => u128::from(b.profit_ratio()),
        Target::DragonTiger(b) => b.win_multiple() - 1,
    }
}

/// One row of a game's catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The bet's id.
    pub kind: u64,
    /// The engine's label.
    pub label: String,
    /// The engine's short name.
    pub mnemonic: String,
    /// The engine's wager id: its par-sheet row.
    pub wager: &'static str,
    /// What a win pays to one staked.
    pub pays: u128,
    /// Half back on a tie (Dragon Tiger's mains).
    pub half_on_tie: bool,
    /// C per unit staked, exactly: the EDGE one MINE on it earns.
    pub edge: Frac,
    /// Whether it can be taken down before it is decided. Every bet of these games is decided
    /// by one draw, so none is.
    pub removable: bool,
}

/// A game's catalogue, in id order.
pub fn catalogue(game: GameId) -> Vec<Entry> {
    let entry = |kind: u64, t: Target| {
        let law = law_of(t);
        let (label, mnemonic, half) = match t {
            Target::Roulette(b) => (b.label(), b.mnemonic(), false),
            Target::DragonTiger(b) => (
                b.name().to_string(),
                b.mnemonic().to_string(),
                matches!(b, DBet::Dragon | DBet::Tiger),
            ),
        };
        Entry {
            kind,
            label,
            mnemonic,
            wager: law.wager,
            pays: pays(t),
            half_on_tie: half,
            edge: law.edge,
            removable: false,
        }
    };
    match game {
        ROULETTE => roster()
            .iter()
            .enumerate()
            .map(|(i, b)| entry(i as u64, Target::Roulette(*b)))
            .collect(),
        DRAGON_TIGER => [dt::DRAGON, dt::TIGER, dt::TIE]
            .into_iter()
            .filter_map(|k| target(game, k).map(|t| entry(k, t)))
            .collect(),
        _ => Vec::new(),
    }
}

/// A game's name.
pub fn name(game: GameId) -> Option<&'static str> {
    match game {
        ROULETTE => Some("roulette"),
        DRAGON_TIGER => Some("dragon-tiger"),
        _ => None,
    }
}
