//! Blackjack, as the engine plays it (`src/blackjack/rules.rs`; CASINO-GRILL G3): eight decks,
//! the dealer stands on all 17s, a natural pays 3 to 2, double on any two cards including after a
//! split, split to four hands, split aces take one card each and are not split again, the dealer
//! peeks under an ace or a ten, insurance pays 2 to 1 on half the stake. The Pairs and 21+3 side
//! bets are not taken (G3). The declared basic strategy is the engine's
//! (`research/economics/model/experiments/c1-shoe-conditional/shoes.py`, `basic_action`): eight
//! decks, S17, double after split, no surrender.
//!
//! Cards are handled here by their **value**: 1 for an ace, 2 to 9, and 10 for a ten or a face
//! (a rank's `rank.min(10)`, as the engine splits any two of value ten). Nothing here draws; the
//! chain deals each card from the round's seed (`mine-house`, `games/span.rs`).

/// Decks in the shoe.
pub const DECKS: u16 = 8;

/// Hands one round may hold after splits.
pub const MOST_HANDS: usize = 4;

/// A card's value: 1 (ace) to 10 (ten, jack, queen, king).
pub fn value(rank: u8) -> u8 {
    rank.clamp(1, 10)
}

/// A hand's total and whether an ace in it counts eleven (the engine's `score`).
pub fn score(values: &[u8]) -> (u8, bool) {
    let hard = values.iter().fold(0u8, |s, v| s.saturating_add(*v));
    total_of(hard, values.contains(&1))
}

/// The total of a hand whose values sum to `hard`, holding an ace or not.
pub fn total_of(hard: u8, ace: bool) -> (u8, bool) {
    if ace && hard <= 11 {
        (hard + 10, true)
    } else {
        (hard, false)
    }
}

/// Whether two cards make a natural: an ace and a ten, dealt as a hand's first two (never a hand
/// made by a split).
pub fn natural(values: &[u8], from_split: bool) -> bool {
    !from_split && values.len() == 2 && score(values).0 == 21
}

/// Whether the dealer's hand takes another card: below 17, soft 17 included in standing.
pub fn dealer_draws(values: &[u8]) -> bool {
    score(values).0 < 17
}

/// Whether the dealer peeks for a natural under this up card: an ace or a ten.
pub fn peeks(up: u8) -> bool {
    up == 1 || up == 10
}

/// The value the dealer's hidden card must have for a natural under `up`: a ten under an ace, an
/// ace under a ten. `None` where the dealer does not peek.
pub fn natural_hole(up: u8) -> Option<u8> {
    match up {
        1 => Some(10),
        10 => Some(1),
        _ => None,
    }
}

/// A choice at a hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    /// Take a card.
    Hit,
    /// Take no more.
    Stand,
    /// Double the stake, take one card and stand.
    Double,
    /// Split the pair into two hands, each with the stake.
    Split,
}

/// A hand as the strategy reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandView {
    /// Its total.
    pub total: u8,
    /// Whether an ace counts eleven in it.
    pub soft: bool,
    /// Whether it holds exactly two cards.
    pub two: bool,
    /// The value of its pair, if it is two cards of one value.
    pub pair: Option<u8>,
}

impl HandView {
    /// The view of a hand of these values.
    pub fn of(values: &[u8]) -> HandView {
        let (total, soft) = score(values);
        let pair = (values.len() == 2 && values[0] == values[1]).then_some(values[0]);
        HandView {
            total,
            soft,
            two: values.len() == 2,
            pair,
        }
    }
}

/// The declared basic strategy: eight decks, the dealer standing on soft 17, double after a split,
/// no surrender, insurance declined (the engine's `basic_action`, unchanged). `up` is the dealer's
/// up card's value; `can_double` whether the hand may double now, `can_split` whether it may split
/// now. A choice it cannot make falls to what the engine's table says instead: a double it cannot
/// make hits, except soft 18, which stands.
pub fn basic(hand: HandView, up: u8, can_double: bool, can_split: bool) -> Play {
    // The engine writes the up card and a pair's value as blackjack values: an ace is 11.
    let u = if up == 1 { 11 } else { up };
    if can_split && hand.two {
        if let Some(p) = hand.pair {
            let split = match p {
                1 | 8 => true,
                10 | 5 => false,
                9 => matches!(u, 2..=6 | 8 | 9),
                7 | 3 | 2 => (2..=7).contains(&u),
                6 => (2..=6).contains(&u),
                4 => u == 5 || u == 6,
                _ => false,
            };
            if split {
                return Play::Split;
            }
        }
    }
    let double = |yes: bool| {
        if yes && can_double {
            Play::Double
        } else {
            Play::Hit
        }
    };
    let total = hand.total;
    if hand.soft {
        if total >= 19 {
            return Play::Stand;
        }
        if total == 18 {
            if (3..=6).contains(&u) {
                return if can_double {
                    Play::Double
                } else {
                    Play::Stand
                };
            }
            return if matches!(u, 2 | 7 | 8) {
                Play::Stand
            } else {
                Play::Hit
            };
        }
        // Soft 13 to 17 double from these up cards to 6; soft 12 (two aces not split) hits.
        let lo = match total {
            13 | 14 => 5,
            15 | 16 => 4,
            17 => 3,
            _ => return Play::Hit,
        };
        return double((lo..=6).contains(&u));
    }
    match total {
        17.. => Play::Stand,
        13..=16 => {
            if u <= 6 {
                Play::Stand
            } else {
                Play::Hit
            }
        }
        12 => {
            if (4..=6).contains(&u) {
                Play::Stand
            } else {
                Play::Hit
            }
        }
        11 => double(u <= 10),
        10 => double(u <= 9),
        9 => double((3..=6).contains(&u)),
        _ => Play::Hit,
    }
}

/// What a hand returns, its stake included, against the dealer's final hand (the engine's
/// `hand_result`): 0 for a bust or a loss, the stake on a push, twice it on a win, two and a half
/// times it on a natural the dealer does not match. Amounts are units; a natural's 3 to 2 is
/// rounded down as the engine rounds its cents, and the chain takes only stakes it halves exactly.
pub fn hand_return(stake: u128, values: &[u8], from_split: bool, dealer: &[u8]) -> Option<u128> {
    let total = score(values).0;
    let dealer_total = score(dealer).0;
    let mine = natural(values, from_split);
    let theirs = natural(dealer, false);
    Some(if total > 21 {
        0
    } else if mine && !theirs {
        stake.checked_mul(5)? / 2
    } else if theirs && !mine {
        0
    } else if total == dealer_total {
        stake
    } else if dealer_total > 21 || total > dealer_total {
        stake.checked_mul(2)?
    } else {
        0
    })
}

/// What insurance of `amount` returns, its stake included: three times it on a dealer's natural.
pub fn insurance_return(amount: u128, dealer_natural: bool) -> Option<u128> {
    if dealer_natural {
        amount.checked_mul(3)
    } else {
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(values: &[u8], up: u8) -> Play {
        basic(
            HandView::of(values),
            up,
            values.len() == 2,
            values.len() == 2,
        )
    }

    #[test]
    fn the_engine_s_table() {
        // A few rows of the engine's declared table, read off `basic_action`.
        assert_eq!(play(&[8, 8], 10), Play::Split);
        assert_eq!(play(&[1, 1], 1), Play::Split);
        assert_eq!(play(&[9, 9], 7), Play::Stand);
        assert_eq!(play(&[9, 9], 8), Play::Split);
        assert_eq!(play(&[4, 4], 5), Play::Split);
        assert_eq!(play(&[4, 4], 4), Play::Hit);
        assert_eq!(play(&[5, 5], 6), Play::Double);
        assert_eq!(play(&[10, 10], 6), Play::Stand);
        assert_eq!(play(&[6, 5], 1), Play::Hit);
        assert_eq!(play(&[6, 5], 10), Play::Double);
        assert_eq!(play(&[1, 7], 2), Play::Stand);
        assert_eq!(play(&[1, 7], 3), Play::Double);
        assert_eq!(play(&[1, 7], 9), Play::Hit);
        assert_eq!(play(&[1, 2, 5], 4), Play::Stand);
        assert_eq!(play(&[1, 6], 3), Play::Double);
        assert_eq!(play(&[1, 2, 4], 3), Play::Hit);
        assert_eq!(play(&[10, 2], 3), Play::Hit);
        assert_eq!(play(&[10, 2], 4), Play::Stand);
        assert_eq!(play(&[10, 6], 7), Play::Hit);
        assert_eq!(play(&[4, 5], 2), Play::Hit);
        assert_eq!(play(&[4, 5], 3), Play::Double);
    }

    #[test]
    fn returns() {
        assert_eq!(hand_return(100, &[1, 10], false, &[10, 9]), Some(250));
        assert_eq!(hand_return(100, &[1, 10], true, &[10, 9]), Some(200));
        assert_eq!(hand_return(100, &[1, 10], false, &[1, 10]), Some(100));
        assert_eq!(hand_return(100, &[10, 9, 2], false, &[1, 10]), Some(0));
        assert_eq!(hand_return(100, &[10, 6], false, &[10, 6, 9]), Some(200));
        assert_eq!(hand_return(100, &[10, 6, 9], false, &[10, 6]), Some(0));
        assert_eq!(hand_return(100, &[10, 7], false, &[1, 6]), Some(100));
        assert_eq!(insurance_return(50, true), Some(150));
    }
}
