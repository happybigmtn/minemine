//! A plain enumeration of the engine's own procedure (`src/blackjack/rules.rs`, `Table::deal`,
//! `after_insurance`, `decide`, `dealer_draw`, `hand_result`), card by card in the engine's order,
//! with every hand played by the declared basic strategy and insurance declined: the player's
//! first card, the up card, the player's second card, the hole card; the peek; each hand in turn,
//! a split dealing the split hand's card and then the new hand's; the dealer drawing while some
//! hand can still win and its total is below 17. It uses none of the solver's shortcuts, so a
//! shoe small enough to enumerate checks them (`tests`).

use crate::num::V;
use crate::{Pair, Shoe, VALUES};
use mine_edge_rules::blackjack::{basic, hand_return, natural, score, HandView, Play, MOST_HANDS};
use std::collections::HashMap;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Hand {
    cards: Vec<u8>,
    stake: u8,
    stood: bool,
    from_split: bool,
}

/// The enumeration, memoized on the whole table.
pub struct Brute {
    memo: HashMap<(Shoe, Vec<Hand>, Vec<u8>), Pair>,
    /// The most hands any round reached.
    pub most_hands: usize,
    /// Whether a round ended on a dealer's natural under an ace, and under a ten.
    pub peeked: [bool; 2],
}

impl Default for Brute {
    fn default() -> Self {
        Brute::new()
    }
}

fn size(s: &Shoe) -> usize {
    s.iter().map(|c| usize::from(*c)).sum()
}

impl Brute {
    /// An empty enumeration.
    pub fn new() -> Brute {
        Brute {
            memo: HashMap::new(),
            most_hands: 0,
            peeked: [false; 2],
        }
    }

    /// Each value's chance as the next card, with the shoe it leaves.
    fn draws(s: &Shoe) -> Vec<(u8, V, Shoe)> {
        let n = size(s);
        assert!(n > 0, "the enumeration ran the shoe out");
        (0..VALUES)
            .filter(|i| s[*i] > 0)
            .map(|i| {
                let mut t = *s;
                t[i] -= 1;
                (i as u8 + 1, V::ratio(usize::from(s[i]), n), t)
            })
            .collect()
    }

    /// The expected net of one unit and its expected total stake, from the fresh `shoe`.
    pub fn round(&mut self, shoe: &Shoe) -> Pair {
        let mut sum = Pair {
            net: V::ZERO,
            extra: V::ZERO,
        };
        for (a, pa, s1) in Self::draws(shoe) {
            for (up, pu, s2) in Self::draws(&s1) {
                for (b, pb, s3) in Self::draws(&s2) {
                    for (hole, ph, s4) in Self::draws(&s3) {
                        let hands = vec![Hand {
                            cards: vec![a, b],
                            stake: 1,
                            stood: false,
                            from_split: false,
                        }];
                        let r = self.opened(&s4, hands, vec![up, hole]);
                        let p = pa.mul(pu).mul(pb).mul(ph);
                        sum.net = sum.net.add(r.net.mul(p));
                        sum.extra = sum.extra.add(r.extra.mul(p));
                    }
                }
            }
        }
        sum
    }

    /// `after_insurance`: a dealer's natural ends the round; otherwise every 21 stands.
    fn opened(&mut self, s: &Shoe, mut hands: Vec<Hand>, dealer: Vec<u8>) -> Pair {
        if score(&dealer).0 == 21 {
            self.peeked[usize::from(dealer[0] == 10)] = true;
            return Self::settle(&hands, &dealer);
        }
        for h in &mut hands {
            if score(&h.cards).0 == 21 {
                h.stood = true;
            }
        }
        self.play(s, hands, dealer)
    }

    fn play(&mut self, s: &Shoe, hands: Vec<Hand>, dealer: Vec<u8>) -> Pair {
        // The order of a hand's cards changes nothing that follows: they are keyed sorted.
        let mut canon = hands.clone();
        for h in &mut canon {
            h.cards.sort_unstable();
        }
        let key = (*s, canon, dealer.clone());
        if let Some(r) = self.memo.get(&key) {
            return *r;
        }
        self.most_hands = self.most_hands.max(hands.len());
        let out = match hands.iter().position(|h| !h.stood) {
            None => self.dealer(s, &hands, dealer),
            Some(i) => {
                let h = &hands[i];
                let two = h.cards.len() == 2;
                let can_split = two && h.cards[0] == h.cards[1] && hands.len() < MOST_HANDS;
                let play = basic(HandView::of(&h.cards), dealer[0], two, can_split);
                match play {
                    Play::Stand => {
                        let mut next = hands.clone();
                        next[i].stood = true;
                        self.play(s, next, dealer)
                    }
                    Play::Hit | Play::Double => {
                        let mut sum = Pair {
                            net: V::ZERO,
                            extra: V::ZERO,
                        };
                        for (c, p, t) in Self::draws(s) {
                            let mut next = hands.clone();
                            let h = &mut next[i];
                            h.cards.push(c);
                            if play == Play::Double {
                                h.stake *= 2;
                            }
                            if play == Play::Double || score(&h.cards).0 >= 21 {
                                h.stood = true;
                            }
                            let r = self.play(&t, next, dealer.clone());
                            sum.net = sum.net.add(r.net.mul(p));
                            sum.extra = sum.extra.add(r.extra.mul(p));
                        }
                        sum
                    }
                    Play::Split => {
                        let mut sum = Pair {
                            net: V::ZERO,
                            extra: V::ZERO,
                        };
                        for (first, p1, t1) in Self::draws(s) {
                            for (second, p2, t2) in Self::draws(&t1) {
                                let mut next = hands.clone();
                                let card = next[i].cards.pop().expect("a pair");
                                let ace = card == 1;
                                let h = &mut next[i];
                                h.from_split = true;
                                h.cards.push(first);
                                h.stood = ace || score(&h.cards).0 == 21;
                                let new = Hand {
                                    cards: vec![card, second],
                                    stake: h.stake,
                                    stood: ace || score(&[card, second]).0 == 21,
                                    from_split: true,
                                };
                                next.insert(i + 1, new);
                                let r = self.play(&t2, next, dealer.clone());
                                let p = p1.mul(p2);
                                sum.net = sum.net.add(r.net.mul(p));
                                sum.extra = sum.extra.add(r.extra.mul(p));
                            }
                        }
                        sum
                    }
                }
            }
        };
        self.memo.insert(key, out);
        out
    }

    /// `dealer_must_draw` and `dealer_draw`, then `settle`.
    fn dealer(&mut self, s: &Shoe, hands: &[Hand], dealer: Vec<u8>) -> Pair {
        let needs = hands
            .iter()
            .any(|h| score(&h.cards).0 <= 21 && !natural(&h.cards, h.from_split));
        if needs && score(&dealer).0 < 17 {
            let mut sum = Pair {
                net: V::ZERO,
                extra: V::ZERO,
            };
            for (c, p, t) in Self::draws(s) {
                let mut d = dealer.clone();
                d.push(c);
                let r = self.dealer(&t, hands, d);
                sum.net = sum.net.add(r.net.mul(p));
                sum.extra = sum.extra.add(r.extra.mul(p));
            }
            return sum;
        }
        Self::settle(hands, &dealer)
    }

    /// Each hand's `hand_result`, a unit being two (a natural's 3 to 2 stays whole), so the net
    /// is halved at the end; the extra stake is every stake past the first unit.
    fn settle(hands: &[Hand], dealer: &[u8]) -> Pair {
        let mut net = V::ZERO;
        let mut staked = 0usize;
        for h in hands {
            let stake = u128::from(h.stake) * 2;
            let gross = hand_return(stake, &h.cards, h.from_split, dealer).expect("small");
            net = net.add(V::int(gross as usize)).sub(V::int(stake as usize));
            staked += usize::from(h.stake);
        }
        Pair {
            net: net.mul(V::inv(2)),
            extra: V::int(staked - 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{solve, total};

    fn check(shoe: Shoe, hands: usize) {
        let ups: Vec<u8> = (1..=10).filter(|u| shoe[usize::from(*u - 1)] > 0).collect();
        let (solved, _) = total(&solve(&shoe, &ups));
        let mut brute = Brute::new();
        let enumerated = brute.round(&shoe);
        assert_eq!(brute.most_hands, hands, "the most hands a round reaches");
        assert_eq!(brute.peeked, [true, true], "both peeks find a natural");
        assert!(
            solved.net.same(&enumerated.net),
            "net: solver {} enumeration {}",
            solved.net.f,
            enumerated.net.f
        );
        assert!(
            solved.extra.same(&enumerated.extra),
            "extra stake: solver {} enumeration {}",
            solved.extra.f,
            enumerated.extra.f
        );
    }

    #[test]
    fn a_shoe_rich_in_eights_splits_to_four_hands() {
        // Five eights against few small cards: splits to four hands, doubles after splits, both
        // peeks, the dealer's draws, every shortcut of the solver in play.
        check([1, 1, 1, 1, 1, 1, 1, 4, 1, 12], 4);
    }

    #[test]
    fn a_shoe_of_aces_and_tens() {
        // Split aces take one card and are never split again: two hands at most.
        check([3, 1, 0, 1, 1, 0, 1, 1, 1, 12], 2);
    }

    #[test]
    fn a_shoe_rich_in_low_pairs() {
        check([1, 4, 1, 0, 1, 0, 4, 1, 1, 12], 4);
    }
}
