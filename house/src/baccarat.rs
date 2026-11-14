//! Baccarat, from a fresh eight-deck shoe: not yet ported (a stub so the crate builds).

use crate::schedule::Schedule;

/// A coup's hands: the player's and the banker's cards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coup {
    /// The player's cards.
    pub player: Vec<crate::games::Card>,
    /// The banker's cards.
    pub banker: Vec<crate::games::Card>,
}

/// The coup six cards in order deal.
pub fn coup(cards: &[crate::games::Card]) -> Coup {
    Coup {
        player: cards[..2].to_vec(),
        banker: cards[2..4].to_vec(),
    }
}

/// Not yet ported: no kind.
pub fn schedule(_kind: u64) -> Option<Schedule> {
    None
}

/// Not yet ported.
pub fn class(_kind: u64, _coup: &Coup) -> Option<usize> {
    None
}
