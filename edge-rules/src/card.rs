//! A playing card, as the engine's shoe games hold it (`src/baccarat/rules.rs`, `Card`).

/// A card: rank 1 (ace) to 13 (king), suit 0 to 3 (spades, hearts, diamonds, clubs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Card {
    /// 1 to 13.
    pub rank: u8,
    /// 0 to 3.
    pub suit: u8,
}

impl Card {
    /// Its baccarat value: tens and faces count 0.
    pub fn value(self) -> u8 {
        if self.rank >= 10 {
            0
        } else {
            self.rank
        }
    }

    /// Its label, rank then suit.
    pub fn label(self) -> String {
        let rank = match self.rank {
            1 => "A".into(),
            11 => "J".into(),
            12 => "Q".into(),
            13 => "K".into(),
            n => n.to_string(),
        };
        format!("{}{}", rank, ["♠", "♥", "♦", "♣"][self.suit as usize % 4])
    }
}
