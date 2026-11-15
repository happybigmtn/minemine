//! The casino's games: the registry of every game's rules module (`rules::Game`) and the limits
//! every book is held to, whatever its game (`docs/build/HOUSE-API.md`, "Catalogue" and "Adding a
//! game"). A game is added here and nowhere else.

pub mod craps;
pub mod dragon_tiger;
pub mod equinox;
pub mod evermore;
pub mod pour;
pub mod reach;
pub mod roulette;
pub mod span;
pub mod vane;
pub mod zenith;

use crate::rules::{Entry, Game};
use mine_kernel::{GameId, MINE};

pub use dragon_tiger::dt;
pub use pour::sb;
pub use zenith::bc;

/// American Roulette, 38 pockets (G2).
pub const ROULETTE: GameId = GameId(100);
/// Dragon Tiger, with Tie.
pub const DRAGON_TIGER: GameId = GameId(101);

/// Craps, the Adit's Ridge: a round of many rolls.
pub const CRAPS: GameId = GameId(102);

/// Crash, the Adit's Evermore: a shared ladder.
pub const EVERMORE: GameId = GameId(103);

/// Blackjack, the Adit's Span: a round of many steps, each card drawn at the step that shows it.
pub const SPAN: GameId = GameId(104);

/// Baccarat, the Adit's Zenith: a round of one draw, each card drawn as the rule calls it.
pub const BACCARAT: GameId = GameId(105);

/// Limbo, the Adit's Reach: a round of one draw, the reach of a bridge of light.
pub const REACH: GameId = GameId(106);

/// Sic Bo, the Adit's Pour: a round of one draw, three basins poured.
pub const POUR: GameId = GameId(107);

/// Dice, the Adit's Vane: a round of one draw, over or under a line the player sets.
pub const VANE: GameId = GameId(108);

/// Coin flip, the Adit's Equinox: a round of many flips, each bet riding to its rung or let ride by
/// hand.
pub const EQUINOX: GameId = GameId(109);

/// The games this build settles, by number. A game also needs its kernel flag on to take a book.
pub const GAMES: [GameId; 10] = [
    ROULETTE,
    DRAGON_TIGER,
    CRAPS,
    EVERMORE,
    SPAN,
    BACCARAT,
    REACH,
    POUR,
    VANE,
    EQUINOX,
];

/// Every game's rules, by number.
#[derive(Clone, Copy)]
pub struct Registry(pub &'static [&'static dyn Game]);

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|g| g.id().0))
            .finish()
    }
}

impl Registry {
    /// A game's rules.
    pub fn get(&self, game: GameId) -> Option<&'static dyn Game> {
        self.0.iter().copied().find(|g| g.id() == game)
    }
}

/// The games of this build.
pub static REGISTRY: Registry = Registry(&[
    &roulette::Roulette,
    &dragon_tiger::DragonTiger,
    &craps::Craps,
    &evermore::Evermore,
    &span::Span,
    &zenith::Zenith,
    &reach::Reach,
    &pour::Pour,
    &vane::Vane,
    &equinox::Equinox,
]);

/// A game of this build.
pub fn game(id: GameId) -> Option<&'static dyn Game> {
    REGISTRY.get(id)
}

/// The most bets one book may hold: enough for every straight-up on the wheel and more.
pub const MOST_BETS: usize = 48;

/// Every bet is a whole number of hundredths of a MINE, so that a Dragon Tiger tie's half back
/// is exact.
pub const QUANTUM: u128 = MINE / 100;

/// The least bet: 0.1 MINE (G29).
pub const LEAST_BET: u128 = MINE / 10;

/// The most any bet or book may stake: all the MINE there is, a billion (CASINO-GRILL finding
/// 2). Under it every gross, sum and product of a book fits in 128 bits.
pub const MOST_STAKE: u128 = 1_000_000_000 * MINE;

/// One bet of a book: a catalogue id and its stake in units of 10^-18 MINE.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bet {
    /// The bet's id in its game's catalogue.
    pub kind: u64,
    /// Its stake.
    pub amount: u128,
}

/// A game's catalogue, in id order; empty for an unknown game.
pub fn catalogue(game: GameId) -> Vec<Entry> {
    self::game(game).map_or_else(Vec::new, |g| g.catalogue())
}

/// A game's name.
pub fn name(game: GameId) -> Option<&'static str> {
    self::game(game).map(|g| g.name())
}
