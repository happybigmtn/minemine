//! Dragon Tiger: one card to each side, the higher rank wins, Ace low (the engine's
//! `src/dragon_tiger/rules.rs`).
//!
//! Copied without the shoe, the deal, the continuation and `serde` (`VENDOR.md`): the chain
//! deals each round from a fresh 8-deck shoe shuffled by its seed. `settlement` is public here
//! and settles a `u128` stake by the engine's own arithmetic.

pub use crate::card::Card;

/// The engine's chips, in cents (reference only).
pub const CHIPS: [i64; 7] = [50, 100, 200, 500, 2500, 10000, 50000];
/// The engine's stake step and minimum per target, in cents (reference only).
pub const STAKE_QUANTUM: i64 = 50;
/// Decks in a fresh shoe.
pub const DECKS: u16 = 8;

/// A target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bet {
    /// Dragon higher, 1:1; half back on a tie.
    Dragon,
    /// Tiger higher, 1:1; half back on a tie.
    Tiger,
    /// Equal ranks, 11:1.
    Tie,
    /// Equal ranks and suits, 50:1.
    SuitedTie,
}

impl Bet {
    /// Every target.
    pub const ALL: [Self; 4] = [Self::Dragon, Self::Tiger, Self::Tie, Self::SuitedTie];

    /// Its name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Dragon => "Dragon",
            Self::Tiger => "Tiger",
            Self::Tie => "Tie",
            Self::SuitedTie => "Suited Tie",
        }
    }

    /// Its short name.
    #[must_use]
    pub fn mnemonic(self) -> &'static str {
        match self {
            Self::Dragon => "d",
            Self::Tiger => "t",
            Self::Tie => "ti",
            Self::SuitedTie => "st",
        }
    }

    /// What it pays, in words.
    #[must_use]
    pub fn ratio(self) -> &'static str {
        match self {
            Self::Dragon | Self::Tiger => "1:1 · half returned on ties",
            Self::Tie => "11:1",
            Self::SuitedTie => "50:1",
        }
    }

    /// The engine's per-target maximum, in cents (reference only).
    #[must_use]
    pub fn max(self) -> i64 {
        match self {
            Self::Dragon | Self::Tiger => 500_000,
            Self::Tie => 100_000,
            Self::SuitedTie => 50000,
        }
    }

    /// What one staked returns on a win, the stake included.
    #[must_use]
    pub fn win_multiple(self) -> u128 {
        match self {
            Self::Dragon | Self::Tiger => 2,
            Self::Tie => 12,
            Self::SuitedTie => 51,
        }
    }
}

/// A round's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Dragon's rank is higher.
    Dragon,
    /// Tiger's rank is higher.
    Tiger,
    /// Equal ranks, different suits.
    Tie,
    /// Equal ranks and suits.
    SuitedTie,
}

/// A round's two cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Round {
    /// Dragon's card.
    pub dragon: Card,
    /// Tiger's card.
    pub tiger: Card,
}

impl Round {
    /// Refuses a card outside the deck.
    ///
    /// # Errors
    /// Returns an error for a card rank or suit outside the deck.
    pub fn validate(self) -> Result<(), String> {
        if [self.dragon, self.tiger]
            .iter()
            .any(|c| !(1..=13).contains(&c.rank) || c.suit >= 4)
        {
            return Err("Invalid Dragon Tiger card identity".into());
        }
        Ok(())
    }

    /// Its result.
    #[must_use]
    pub fn outcome(self) -> Outcome {
        match self.dragon.rank.cmp(&self.tiger.rank) {
            std::cmp::Ordering::Greater => Outcome::Dragon,
            std::cmp::Ordering::Less => Outcome::Tiger,
            std::cmp::Ordering::Equal if self.dragon.suit == self.tiger.suit => Outcome::SuitedTie,
            std::cmp::Ordering::Equal => Outcome::Tie,
        }
    }
}

/// One target's settlement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    /// The target.
    pub bet: Bet,
    /// Its stake.
    pub stake: u128,
    /// What it returns, the stake included.
    pub gross: u128,
    /// Gross less stake.
    pub net: i128,
    /// Whether a main bet took half back on a tie.
    pub half_return: bool,
}

/// One target's settlement on a round: the engine's `settlement`, on a `u128` stake.
#[must_use]
pub fn settlement(bet: Bet, stake: u128, round: Round) -> Settlement {
    let outcome = round.outcome();
    let half_return = matches!(bet, Bet::Dragon | Bet::Tiger)
        && matches!(outcome, Outcome::Tie | Outcome::SuitedTie);
    // Equal ranks satisfy the help's Tie definition, including equal suits.
    let wins = match bet {
        Bet::Dragon => outcome == Outcome::Dragon,
        Bet::Tiger => outcome == Outcome::Tiger,
        Bet::Tie => round.dragon.rank == round.tiger.rank,
        Bet::SuitedTie => outcome == Outcome::SuitedTie,
    };
    let gross = if half_return {
        stake / 2
    } else if wins {
        stake * bet.win_multiple()
    } else {
        0
    };
    Settlement {
        bet,
        stake,
        gross,
        net: gross as i128 - stake as i128,
        half_return,
    }
}

/// The gross a book returns on a round, as [`settlement`] pays each target.
#[must_use]
pub fn gross(book: &[(Bet, u128)], round: Round) -> u128 {
    book.iter()
        .map(|&(bet, stake)| settlement(bet, stake, round).gross)
        .sum()
}
