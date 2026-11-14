//! Blackjack in house mode: every step priced (`docs/build/HOUSE-MODE.md`, section 2.3).
//!
//! An endless deck: each card is a draw of 13, ace to nine once each and ten four times. The
//! dealer stands on every 17, soft ones too; a two-card 21 beats any other 21. One stake rides
//! the hand:
//!
//! - **A hit** from a hard sum that `c` of 13 cards survive multiplies the stake by `13 / c` if it
//!   survives, and loses it if not: fair.
//! - **A stand** on total `T` against the up card is the fair bet `(1 - P(push)) / P(win)` from
//!   the dealer's exact final distribution, worked out here once in exact fractions.
//! - **The cover rule.** A hit is offered only while every stand it can lead to returns at most
//!   36 times the opening stake, and at most five hits. Refusing a step changes no expectation,
//!   and the bank's cover is 35 times the stake.
//!
//! Every probability here is a numerator over `13^DEPTH`. The dealer draws at most eight cards
//! after the up card before standing or busting, so `DEPTH` = 16 leaves every division by 13
//! exact (checked as it is made). A price's numerator and denominator are below `13^16 x 13^5`,
//! about 2.5 x 10^23, far inside `u128`.

use crate::frac::Ratio;
use std::sync::OnceLock;

/// The power of 13 every probability is over.
pub const DEPTH: u32 = 16;

/// `13^DEPTH`.
pub const DEN: u128 = 13u128.pow(DEPTH);

/// The most hits a hand may take.
pub const MOST_HITS: u32 = 5;

/// The most a hand may return, in opening stakes: the largest return at Roulette.
pub const COVER_TIMES: u128 = 36;

/// A card's value from its draw of 13: ace to nine are 1 to 9, the rest 10.
pub fn value(rank: u8) -> u8 {
    if rank < 9 {
        rank + 1
    } else {
        10
    }
}

/// How many of 13 draws are worth `v`.
fn weight(v: u8) -> u128 {
    if v == 10 {
        4
    } else {
        1
    }
}

/// A hand's best total from its hard sum and whether it holds an ace.
pub fn total(hard: u8, ace: bool) -> u8 {
    if ace && hard + 10 <= 21 {
        hard + 10
    } else {
        hard
    }
}

/// The dealer's final: index 0 a natural, 1 to 5 a total of 17 to 21, 6 a bust.
type Final = [u128; 7];

fn dealer_from(hard: u8, ace: bool, cards: u8, memo: &mut std::collections::BTreeMap<(u8, bool, u8), Final>) -> Final {
    let t = total(hard, ace);
    let mut out = [0u128; 7];
    if cards >= 2 && t >= 17 {
        let i = if cards == 2 && t == 21 {
            0
        } else if t > 21 {
            6
        } else {
            (t - 16) as usize
        };
        out[i] = DEN;
        return out;
    }
    if hard > 21 {
        out[6] = DEN;
        return out;
    }
    let key = (hard, ace, cards.min(3));
    if let Some(done) = memo.get(&key) {
        return *done;
    }
    for v in 1..=10u8 {
        let next = dealer_from(hard + v, ace || v == 1, cards + 1, memo);
        for i in 0..7 {
            out[i] += weight(v) * next[i];
        }
    }
    for x in out.iter_mut() {
        assert!(*x % 13 == 0, "the dealer's depth passed DEPTH");
        *x /= 13;
    }
    memo.insert(key, out);
    out
}

/// The dealer's final distribution for each up card value 1 to 10 (index 0 is unused).
pub fn dealer() -> &'static [Final; 11] {
    static TABLE: OnceLock<[Final; 11]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut memo = std::collections::BTreeMap::new();
        let mut table = [[0u128; 7]; 11];
        for up in 1..=10u8 {
            table[up as usize] = dealer_from(up, up == 1, 1, &mut memo);
        }
        table
    })
}

/// The chances, over `DEN`, that a stand on `t` (or a natural) against the up card wins and pushes.
pub fn stand_odds(t: u8, natural: bool, up: u8) -> (u128, u128) {
    let d = &dealer()[up as usize];
    if natural {
        return (DEN - d[0], d[0]);
    }
    let (mut win, mut push) = (d[6], 0);
    for (i, p) in d.iter().enumerate().take(6).skip(1) {
        let dealer_total = i as u8 + 16;
        if t > dealer_total {
            win += p;
        } else if t == dealer_total {
            push += p;
        }
    }
    (win, push)
}

/// What a stand returns on a win, per unit of the riding stake: `(1 - P(push)) / P(win)`.
pub fn stand_price(t: u8, natural: bool, up: u8) -> Ratio {
    let (win, push) = stand_odds(t, natural, up);
    Ratio::new(DEN - push, win)
}

/// Of 13 cards, how many keep a hard sum at or under 21.
pub fn survive(hard: u8) -> u128 {
    (1..=10u8)
        .filter(|v| hard + v <= 21)
        .map(weight)
        .sum()
}

/// A hand: its cards as values, and what the opening stake has grown to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hand {
    /// The player's cards, as values 1 to 10.
    pub cards: Vec<u8>,
    /// The dealer's up card, 1 to 10.
    pub up: u8,
    /// What the stake has been multiplied by so far: the product of `13 / c` over the hits.
    pub ride: Ratio,
}

impl Hand {
    /// The hard sum.
    pub fn hard(&self) -> u8 {
        self.cards.iter().sum()
    }

    /// Whether it holds an ace.
    pub fn ace(&self) -> bool {
        self.cards.contains(&1)
    }

    /// Its best total.
    pub fn total(&self) -> u8 {
        total(self.hard(), self.ace())
    }

    /// A two-card 21.
    pub fn natural(&self) -> bool {
        self.cards.len() == 2 && self.total() == 21
    }

    /// Bust.
    pub fn bust(&self) -> bool {
        self.hard() > 21
    }

    /// Hits taken.
    pub fn hits(&self) -> u32 {
        self.cards.len().saturating_sub(2) as u32
    }

    /// What a hit multiplies the stake by if it survives.
    pub fn hit_price(&self) -> Ratio {
        Ratio::new(13, survive(self.hard()).max(1))
    }

    /// What a stand now returns on a win, per opening stake: the ride times the stand's price.
    pub fn stand_return(&self) -> Ratio {
        self.ride
            .mul(stand_price(self.total(), self.natural(), self.up))
    }

    /// Whether a hit is offered: the hand is not done, under five hits, and every stand a
    /// surviving card leads to returns at most 36 opening stakes (the cover rule).
    pub fn may_hit(&self) -> bool {
        if self.natural() || self.bust() || self.total() >= 21 || self.hits() >= MOST_HITS {
            return false;
        }
        let grown = self.ride.mul(self.hit_price());
        (1..=10u8)
            .filter(|v| self.hard() + v <= 21)
            .all(|v| {
                let t = total(self.hard() + v, self.ace() || v == 1);
                grown
                    .mul(stand_price(t, false, self.up))
                    .le(Ratio::whole(COVER_TIMES))
            })
    }
}

/// The dealer's play from the up card, drawing each next card with `next` (a draw of 13):
/// its cards as values.
pub fn dealer_play(up: u8, mut next: impl FnMut(u32) -> u8) -> Vec<u8> {
    let mut cards = vec![up];
    let mut i = 0;
    loop {
        let hard: u8 = cards.iter().sum();
        let t = total(hard, cards.contains(&1));
        if (cards.len() >= 2 && t >= 17) || hard > 21 {
            return cards;
        }
        cards.push(value(next(i)));
        i += 1;
    }
}

/// What a stand returns, per opening stake, once the dealer's cards are known: the stand's
/// price times the ride on a win, the ride on a push, nothing on a loss.
pub fn stand_settles(hand: &Hand, dealer: &[u8]) -> Ratio {
    let hard: u8 = dealer.iter().sum();
    let dt = total(hard, dealer.contains(&1));
    let dealer_natural = dealer.len() == 2 && dt == 21;
    let t = hand.total();
    let price = stand_price(t, hand.natural(), hand.up);
    let win = hand.ride.mul(price);
    if hand.natural() {
        return if dealer_natural { hand.ride } else { win };
    }
    if dealer_natural {
        return Ratio::ZERO;
    }
    if hard > 21 || t > dt {
        win
    } else if t == dt {
        hand.ride
    } else {
        Ratio::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_up_cards_distribution_adds_up_to_one() {
        for up in 1..=10usize {
            assert_eq!(dealer()[up].iter().sum::<u128>(), DEN);
        }
    }

    #[test]
    fn stand_on_18_against_a_ten_is_the_designs_figure() {
        // HOUSE-MODE.md 2.1: P(win) 1,561,634/4,826,809, P(push) 537,824/4,826,809, returns
        // 4,288,985/1,561,634.
        let scale = DEN / 4_826_809;
        assert_eq!(stand_odds(18, false, 10), (1_561_634 * scale, 537_824 * scale));
        assert_eq!(stand_price(18, false, 10), Ratio::new(4_288_985, 1_561_634));
    }

    #[test]
    fn a_natural_returns_exactly_its_stake() {
        for up in 1..=10 {
            assert_eq!(stand_price(21, true, up), Ratio::ONE);
        }
    }

    #[test]
    fn every_stand_and_hit_is_fair() {
        for up in 1..=10u8 {
            for t in 4..=21u8 {
                let (win, push) = stand_odds(t, false, up);
                let price = stand_price(t, false, up);
                // win/DEN x price + push/DEN = 1.
                assert_eq!(price.num * (win / gcd_den(win, price.den)), (DEN - push) * (price.den / gcd_den(win, price.den)) / 1 * 1 / 1 * 1);
            }
        }
        for hard in 2..=20u8 {
            let c = survive(hard);
            assert_eq!(Ratio::new(c, 13).mul(Ratio::new(13, c)), Ratio::ONE);
        }
    }

    fn gcd_den(a: u128, b: u128) -> u128 {
        crate::frac::gcd(a, b).max(1)
    }
}
