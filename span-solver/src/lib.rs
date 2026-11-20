//! The exact basic-strategy solver for Span, the Adit's Blackjack (CASINO-SPEC Revision 3,
//! "Blackjack's C"; CASINO-GRILL G3 and G16).
//!
//! It computes, exactly, the expected net of one unit staked on the main bet and the expected
//! total staked with it (the unit, plus every double and split), when every hand is played by the
//! engine's declared basic strategy (`mine_edge_rules::blackjack::basic`) and insurance is
//! declined, against a shoe of any composition, by default the fresh eight-deck shoe of every
//! round. The dealer's probabilities are composition-dependent: every card comes from the shoe as
//! it stands once the cards before it are gone.
//!
//! # The method
//!
//! A path's probability is a product of counts over the falling count of cards left, so it
//! depends only on the multiset of cards it draws, not their order. Three exact consequences are
//! used (`brute` checks all three against a plain enumeration of the engine's own procedure):
//!
//! 1. **The hole card is drawn last.** Under an ace or a ten the dealer peeks; the round goes on
//!    only if the hole card cannot make a natural. The value of everything after the peek is
//!    `E[net · 1{hole ≠ X}]`, and since the hole is exchangeable with the cards drawn after it,
//!    each leaf is weighted by the chance that a card drawn from the shoe as it stands at the leaf
//!    is not `X` (the dealer's "unnormalized" hand, [`Solver::dealer`]). A dealer natural loses
//!    the unit (or pushes a player's natural).
//! 2. **Splits are dealt first, then played.** Whether a split hand splits again depends only on
//!    its second card and the number of hands, so the second cards are drawn first in the engine's
//!    order (the split hand's card, then the new hand's, the new hand played next), and then each
//!    hand is played.
//! 3. **Each split hand is played alone.** Its value depends on its own cards and the dealer's;
//!    the other hands' hits can be drawn after the dealer's cards, so they are summed out: each
//!    final hand is played from the shoe as the splits left it, against the dealer, alone.
//!
//! Values are exact residues (`num::V`); `main.rs` rebuilds the rationals.

#![forbid(unsafe_code)]

pub mod brute;
pub mod num;

use mine_edge_rules::blackjack::{basic, natural_hole, total_of, HandView, Play, MOST_HANDS};
use num::V;
use std::collections::HashMap;

/// Values 1 (ace) to 10 (ten and faces), as indices 0 to 9.
pub const VALUES: usize = 10;

/// A shoe: how many cards of each value are left.
pub type Shoe = [u16; VALUES];

/// The fresh shoe of `decks` decks: four of each value per deck, sixteen tens.
pub fn fresh(decks: u16) -> Shoe {
    let mut s = [4 * decks; VALUES];
    s[9] = 16 * decks;
    s
}

fn size(s: &Shoe) -> usize {
    s.iter().map(|c| usize::from(*c)).sum()
}

fn key(s: &Shoe) -> u64 {
    // Nine values of at most 63 and the tens of at most 255: 62 bits.
    let mut k = 0u64;
    for (i, c) in s.iter().enumerate() {
        let bits = if i == 9 { 8 } else { 6 };
        assert!(
            u64::from(*c) < 1 << bits,
            "a shoe this large does not fit the key"
        );
        k = (k << bits) | u64::from(*c);
    }
    k
}

/// One composition the dealer can draw to: what it draws (hole card included), in how many
/// orders, and where it ends.
#[derive(Clone, Debug)]
struct Composition {
    /// The values drawn, and how many of each.
    parts: Vec<(usize, usize)>,
    /// How many cards.
    len: usize,
    /// Where the dealer ends: 0 to 4 for 17 to 21, 5 for a bust.
    end: usize,
    /// How many orders of these cards the dealer draws, counting only orders whose first card
    /// (the hole) cannot make a natural under the up card.
    orders: usize,
}

/// The dealer's compositions under `up`: every multiset of cards (hole first) the dealer draws to
/// standing or busting, by the S17 rule, with the orders it is drawn in.
fn compositions(up: u8) -> Vec<Composition> {
    let barred = natural_hole(up);
    let mut map: HashMap<[u8; VALUES], (usize, usize, usize)> = HashMap::new();
    fn walk(
        drawn: &mut [u8; VALUES],
        hard: u8,
        ace: bool,
        len: usize,
        map: &mut HashMap<[u8; VALUES], (usize, usize, usize)>,
    ) {
        let (total, _) = total_of(hard, ace);
        if total >= 17 {
            let end = if total > 21 {
                5
            } else {
                usize::from(total - 17)
            };
            let e = map.entry(*drawn).or_insert((end, len, 0));
            assert_eq!(e.0, end, "a multiset ends one way");
            e.2 += 1;
            return;
        }
        for v in 1..=10u8 {
            drawn[usize::from(v - 1)] += 1;
            walk(drawn, hard + v, ace || v == 1, len + 1, map);
            drawn[usize::from(v - 1)] -= 1;
        }
    }
    let mut drawn = [0u8; VALUES];
    for hole in 1..=10u8 {
        if Some(hole) == barred {
            continue;
        }
        drawn[usize::from(hole - 1)] += 1;
        walk(&mut drawn, up + hole, up == 1 || hole == 1, 1, &mut map);
        drawn[usize::from(hole - 1)] -= 1;
    }
    let mut out: Vec<Composition> = map
        .into_iter()
        .map(|(d, (end, len, orders))| Composition {
            parts: d
                .iter()
                .enumerate()
                .filter(|(_, c)| **c > 0)
                .map(|(i, c)| (i, usize::from(*c)))
                .collect(),
            len,
            end,
            orders,
        })
        .collect();
    out.sort_by(|a, b| (a.len, &a.parts).cmp(&(b.len, &b.parts)));
    out
}

/// The player's classes against the dealer: a total of 16 or less, 17 to 21, a bust.
const BUST: usize = 6;

fn class(total: u8) -> usize {
    match total {
        0..=16 => 0,
        17..=21 => usize::from(total - 16),
        _ => BUST,
    }
}

/// What one unit returns, net, by the player's class, at a shoe: each times the chance the hole
/// cannot make a natural (point 1 of the method).
type Leaf = [V; 7];

/// Expected net and expected extra stake.
#[derive(Clone, Copy, Debug)]
pub struct Pair {
    /// Expected net, per unit of the initial stake.
    pub net: V,
    /// Expected stake added by doubles and splits.
    pub extra: V,
}

impl Pair {
    const ZERO: Pair = Pair {
        net: V::ZERO,
        extra: V::ZERO,
    };
    fn add(self, o: Pair) -> Pair {
        Pair {
            net: self.net.add(o.net),
            extra: self.extra.add(o.extra),
        }
    }
    fn scale(self, k: V) -> Pair {
        Pair {
            net: self.net.mul(k),
            extra: self.extra.mul(k),
        }
    }
}

/// The solver for one up card.
pub struct Solver {
    up: u8,
    full: usize,
    barred: Option<usize>,
    dealer: Vec<Composition>,
    most: [usize; VALUES],
    longest: usize,
    leaves: HashMap<u64, Leaf>,
    hands: HashMap<(u64, u8, bool, bool), Pair>,
    trees: HashMap<(u64, u32, u8, u32), Pair>,
    /// The deepest path whose probability was formed: cards drawn from the full shoe.
    pub deepest: usize,
}

/// What one up card contributes, summed over the player's first two cards, each weighted by the
/// chance of the three cards: its exact net and extra stake, and the deepest path.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// The up card's value.
    pub up: u8,
    /// Its contribution.
    pub sum: Pair,
    /// The deepest path.
    pub deepest: usize,
    /// How many shoes the dealer's hand was worked out at.
    pub leaves: usize,
}

impl Solver {
    /// A solver for up card `up`, the full shoe being `full` cards.
    pub fn new(up: u8, full: usize) -> Solver {
        let dealer = compositions(up);
        let mut most = [0usize; VALUES];
        let mut longest = 0;
        for c in &dealer {
            longest = longest.max(c.len);
            for (i, m) in &c.parts {
                most[*i] = most[*i].max(*m);
            }
        }
        Solver {
            up,
            full,
            barred: natural_hole(up).map(|x| usize::from(x - 1)),
            dealer,
            most,
            longest,
            leaves: HashMap::new(),
            hands: HashMap::new(),
            trees: HashMap::new(),
            deepest: 0,
        }
    }

    fn note(&mut self, s: &Shoe, more: usize) {
        self.deepest = self.deepest.max(self.full - size(s) + more);
    }

    /// The chance that the next card from `s` cannot make the dealer a natural: one where the
    /// dealer does not peek.
    fn clear(&mut self, s: &Shoe) -> V {
        match self.barred {
            None => V::int(1),
            Some(x) => {
                self.note(s, 1);
                let n = size(s);
                V::ratio(n - usize::from(s[x]), n)
            }
        }
    }

    /// The dealer's hand at shoe `s`: one unit's net by the player's class, the hole card
    /// barred from a natural (each figure times the chance it is not).
    pub fn dealer(&mut self, s: &Shoe) -> Leaf {
        let k = key(s);
        if let Some(l) = self.leaves.get(&k) {
            return *l;
        }
        self.note(s, self.longest);
        let n = size(s);
        // Falling factorials of each value's count, and the inverse falling factorial of the
        // shoe's size.
        let falling: Vec<Vec<V>> = (0..VALUES)
            .map(|i| {
                let mut row = vec![V::int(1)];
                for j in 0..self.most[i] {
                    let c = usize::from(s[i]).saturating_sub(j);
                    let next = row[j].mul(V::int(c));
                    row.push(next);
                }
                row
            })
            .collect();
        let mut inverse = vec![V::int(1)];
        for j in 0..self.longest {
            let next = if n > j {
                inverse[j].mul(V::inv(n - j))
            } else {
                V::ZERO
            };
            inverse.push(next);
        }
        let mut ends = [V::ZERO; 6];
        for c in &self.dealer {
            let mut t = V::int(c.orders).mul(inverse[c.len]);
            for (i, m) in &c.parts {
                t = t.mul(falling[*i][*m]);
            }
            ends[c.end] = ends[c.end].add(t);
        }
        let all = ends.iter().fold(V::ZERO, |a, e| a.add(*e));
        let bust = ends[5];
        let mut leaf = [V::ZERO; 7];
        // 16 or less: wins only on the dealer's bust.
        leaf[0] = bust.sub(all.sub(bust));
        for t in 17..=21usize {
            let below: V = (17..t).fold(V::ZERO, |a, d| a.add(ends[d - 17]));
            let above: V = (t + 1..=21).fold(V::ZERO, |a, d| a.add(ends[d - 17]));
            leaf[t - 16] = bust.add(below).sub(above);
        }
        leaf[BUST] = all.neg();
        self.leaves.insert(k, leaf);
        leaf
    }

    /// One hand played from shoe `s` by the basic strategy, to the end, against the dealer: its
    /// values summed to `hard`, holding an ace or not, of two cards or more. It never splits here
    /// (splits are dealt first, point 2).
    pub fn hand(&mut self, s: &Shoe, hard: u8, ace: bool, two: bool) -> Pair {
        let (total, soft) = total_of(hard, ace);
        if total > 21 {
            let c = self.clear(s);
            return Pair {
                net: c.neg(),
                extra: V::ZERO,
            };
        }
        if total == 21 {
            return Pair {
                net: self.dealer(s)[class(21)],
                extra: V::ZERO,
            };
        }
        let k = (key(s), hard, ace, two);
        if let Some(p) = self.hands.get(&k) {
            return *p;
        }
        let view = HandView {
            total,
            soft,
            two,
            pair: None,
        };
        let play = basic(view, self.up, two, false);
        let out = match play {
            Play::Stand => Pair {
                net: self.dealer(s)[class(total)],
                extra: V::ZERO,
            },
            Play::Hit | Play::Double => {
                let n = size(s);
                let mut sum = Pair::ZERO;
                let mut s2 = *s;
                for i in 0..VALUES {
                    if s[i] == 0 {
                        continue;
                    }
                    let p = V::ratio(usize::from(s[i]), n);
                    s2[i] -= 1;
                    let v = i as u8 + 1;
                    let next = if play == Play::Hit {
                        self.hand(&s2, hard + v, ace || v == 1, false)
                    } else {
                        let (t, _) = total_of(hard + v, ace || v == 1);
                        let net = if t > 21 {
                            self.clear(&s2).neg()
                        } else {
                            self.dealer(&s2)[class(t)]
                        };
                        Pair {
                            net: net.add(net),
                            extra: V::ZERO,
                        }
                    };
                    s2[i] += 1;
                    sum = sum.add(next.scale(p));
                }
                if play == Play::Double {
                    sum.extra = sum.extra.add(self.clear(s));
                }
                sum
            }
            Play::Split => unreachable!("splits are dealt in the tree"),
        };
        self.hands.insert(k, out);
        out
    }

    /// A split of a pair of value `p`, dealt first: `pending` are the second cards of the hands
    /// still to come, in the order the engine plays them (the next one first), `count` the hands
    /// the round holds, `done` the second cards of the hands dealt and not split again.
    fn tree(&mut self, s: &Shoe, p: u8, pending: &[u8], count: usize, done: &[u8]) -> Pair {
        let pack = |l: &[u8]| l.iter().fold(0u32, |a, v| a * 11 + u32::from(*v));
        let mut sorted = done.to_vec();
        sorted.sort_unstable();
        let k = (key(s), pack(pending), count as u8, pack(&sorted));
        if let Some(r) = self.trees.get(&k) {
            return *r;
        }
        let out = if let Some((&x, rest)) = pending.split_first() {
            if x == p && p != 1 && count < MOST_HANDS {
                // It splits again: its own card, then the new hand's, played next.
                let extra = self.clear(s);
                let mut sum = Pair {
                    net: V::ZERO,
                    extra,
                };
                let n = size(s);
                let mut s2 = *s;
                for a in 0..VALUES {
                    if s2[a] == 0 {
                        continue;
                    }
                    let pa = V::ratio(usize::from(s2[a]), n);
                    s2[a] -= 1;
                    for b in 0..VALUES {
                        if s2[b] == 0 {
                            continue;
                        }
                        let pb = V::ratio(usize::from(s2[b]), n - 1);
                        s2[b] -= 1;
                        let mut next = vec![a as u8 + 1, b as u8 + 1];
                        next.extend_from_slice(rest);
                        let r = self.tree(&s2, p, &next, count + 1, done);
                        sum = sum.add(r.scale(pa.mul(pb)));
                        s2[b] += 1;
                    }
                    s2[a] += 1;
                }
                sum
            } else {
                let mut d = done.to_vec();
                d.push(x);
                self.tree(s, p, rest, count, &d)
            }
        } else {
            // Every hand dealt: each is played alone from this shoe (point 3).
            let mut sum = Pair::ZERO;
            for &x in done {
                let r = if p == 1 {
                    // Split aces take one card and stand.
                    let (t, _) = total_of(1 + x, true);
                    Pair {
                        net: self.dealer(s)[class(t)],
                        extra: V::ZERO,
                    }
                } else {
                    self.hand(s, p + x, p == 1 || x == 1, true)
                };
                sum = sum.add(r);
            }
            sum
        };
        self.trees.insert(k, out);
        out
    }

    /// The round after the first three cards: the player's `a` and `b` and the up card, from the
    /// shoe `s` they left.
    pub fn round(&mut self, s: &Shoe, a: u8, b: u8) -> Pair {
        let natural = (a == 1 && b == 10) || (a == 10 && b == 1);
        let peek = match self.barred {
            None => V::ZERO,
            Some(x) => {
                self.note(s, 1);
                V::ratio(usize::from(s[x]), size(s))
            }
        };
        if natural {
            // 3 to 2, unless the dealer has one too.
            let c = self.clear(s);
            return Pair {
                net: c.mul(V::ratio(3, 2)),
                extra: V::ZERO,
            };
        }
        let view = HandView::of(&[a, b]);
        let rest = if basic(view, self.up, true, true) == Play::Split {
            let extra = self.clear(s);
            let n = size(s);
            let mut sum = Pair {
                net: V::ZERO,
                extra,
            };
            let mut s2 = *s;
            for x in 0..VALUES {
                if s2[x] == 0 {
                    continue;
                }
                let px = V::ratio(usize::from(s2[x]), n);
                s2[x] -= 1;
                for y in 0..VALUES {
                    if s2[y] == 0 {
                        continue;
                    }
                    let py = V::ratio(usize::from(s2[y]), n - 1);
                    s2[y] -= 1;
                    let r = self.tree(&s2, a, &[x as u8 + 1, y as u8 + 1], 2, &[]);
                    sum = sum.add(r.scale(px.mul(py)));
                    s2[y] += 1;
                }
                s2[x] += 1;
            }
            sum
        } else {
            self.hand(s, a + b, a == 1 || b == 1, true)
        };
        // A dealer's natural takes the unit before anything is played.
        Pair {
            net: rest.net.sub(peek),
            extra: rest.extra,
        }
    }

    /// Everything under this up card from `shoe`: the player's first card, the up card, the
    /// player's second card, each from the shoe as the one before left it.
    pub fn part(&mut self, shoe: &Shoe) -> Part {
        let n = size(shoe);
        let u = usize::from(self.up - 1);
        let mut sum = Pair::ZERO;
        let mut s = *shoe;
        for a in 0..VALUES {
            if s[a] == 0 {
                continue;
            }
            let pa = V::ratio(usize::from(s[a]), n);
            s[a] -= 1;
            if s[u] > 0 {
                let pu = V::ratio(usize::from(s[u]), n - 1);
                s[u] -= 1;
                for b in 0..VALUES {
                    if s[b] == 0 {
                        continue;
                    }
                    let pb = V::ratio(usize::from(s[b]), n - 2);
                    s[b] -= 1;
                    let r = self.round(&s, a as u8 + 1, b as u8 + 1);
                    sum = sum.add(r.scale(pa.mul(pu).mul(pb)));
                    s[b] += 1;
                }
                s[u] += 1;
            }
            s[a] += 1;
        }
        Part {
            up: self.up,
            sum,
            deepest: self.deepest,
            leaves: self.leaves.len(),
        }
    }
}

/// Every up card's part from `shoe`, in parallel.
pub fn solve(shoe: &Shoe, ups: &[u8]) -> Vec<Part> {
    let full = size(shoe);
    std::thread::scope(|scope| {
        let handles: Vec<_> = ups
            .iter()
            .map(|&up| scope.spawn(move || Solver::new(up, full).part(shoe)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("a solver thread"))
            .collect()
    })
}

/// The sum of the parts.
pub fn total(parts: &[Part]) -> (Pair, usize) {
    parts.iter().fold((Pair::ZERO, 0), |(s, d), p| {
        (s.add(p.sum), d.max(p.deepest))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dealer_s_compositions_cover_every_order() {
        // Under a 6 with nothing barred, the orders' probabilities from an infinite shoe sum to 1:
        // checked in floating point with each value at 1/13 (tens 4/13).
        for up in 1..=10u8 {
            let all = compositions(up);
            let mut sum = 0.0;
            for c in &all {
                let mut p = c.orders as f64;
                for (i, m) in &c.parts {
                    let q: f64 = if *i == 9 { 4.0 / 13.0 } else { 1.0 / 13.0 };
                    p *= q.powi(*m as i32);
                }
                sum += p;
            }
            let barred = match up {
                1 => 4.0 / 13.0,
                10 => 1.0 / 13.0,
                _ => 0.0,
            };
            assert!((sum - (1.0 - barred)).abs() < 1e-12, "up {up}: {sum}");
        }
    }

    #[test]
    fn the_dealer_s_leaf_sums_to_the_unbarred_chance() {
        let mut s = Solver::new(1, 416);
        let shoe = {
            let mut f = fresh(8);
            f[0] -= 1;
            f
        };
        let leaf = s.dealer(&shoe);
        // A bust's net is minus the chance the hole is not a ten: 287 of the 415 cards left.
        assert!(leaf[BUST].same(&V::ratio(287, 415).neg()));
    }
}
