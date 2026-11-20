//! Deterministic no-limit Hold'em rules for two seats (POKER-HEADSUP §4.0): hand evaluation
//! and betting-round, pot and side-pot accounting, all in whole chips. Integer only — no
//! floats, no IO, no clock, no unsafe.
//!
//! A card is `0..52`: `card / 4` is its rank (0 = two, 12 = ace), `card % 4` its suit.
#![forbid(unsafe_code)]

pub type Chips = u128;
pub const SEATS: usize = 2;

/// A comparable hand rank. Bigger is better; ties share the pot.
pub type Rank = u32;

const fn pack(cat: u32, k: [u32; 5]) -> Rank {
    (cat << 20) | (k[0] << 16) | (k[1] << 12) | (k[2] << 8) | (k[3] << 4) | k[4]
}

/// Rank a five-card hand: category in the top bits, then the tie-break kickers (ranks 0..12,
/// high first, ace counted 12).
pub fn eval5(cards: [u8; 5]) -> Rank {
    let mut ranks = [0u8; 13];
    let mut suits = [0u8; 4];
    for &c in &cards {
        debug_assert!(c < 52);
        ranks[(c / 4) as usize] += 1;
        suits[(c % 4) as usize] += 1;
    }
    let flush = suits.iter().any(|&n| n == 5);
    // Straights: five distinct ranks in a row, ace low or high.
    let mut distinct: Vec<u32> = (0..13)
        .filter(|&r| ranks[r] > 0)
        .map(|r| r as u32)
        .collect();
    distinct.sort_unstable_by(|a, b| b.cmp(a));
    let mut straight_high: Option<u32> = None;
    if distinct.len() == 5 {
        if distinct[0] - distinct[4] == 4 {
            straight_high = Some(distinct[0]);
        } else if distinct == [12, 3, 2, 1, 0] {
            straight_high = Some(3); // the wheel: five high
        }
    }
    // Groups of equal ranks, biggest groups first then by rank.
    let mut groups: Vec<(u8, u32)> = (0..13)
        .filter(|&r| ranks[r] > 0)
        .map(|r| (ranks[r], r as u32))
        .collect();
    groups.sort_unstable_by(|a, b| b.cmp(a));
    let k = |i: usize| groups.get(i).map(|g| g.1).unwrap_or(0);
    match (flush, straight_high, groups[0].0, groups[1].0) {
        (true, Some(h), _, _) => pack(8, [h, 0, 0, 0, 0]),
        (_, _, 4, _) => pack(7, [k(0), k(1), 0, 0, 0]),
        (_, _, 3, 2) => pack(6, [k(0), k(1), 0, 0, 0]),
        (true, _, _, _) => pack(5, [k(0), k(1), k(2), k(3), k(4)]),
        (_, Some(h), _, _) => pack(4, [h, 0, 0, 0, 0]),
        (_, _, 3, _) => pack(3, [k(0), k(1), k(2), 0, 0]),
        (_, _, 2, 2) => pack(2, [k(0), k(1), k(2), 0, 0]),
        (_, _, 2, _) => pack(1, [k(0), k(1), k(2), k(3), 0]),
        _ => pack(0, [k(0), k(1), k(2), k(3), k(4)]),
    }
}

/// The best five-card rank of seven cards.
pub fn eval7(cards: [u8; 7]) -> Rank {
    let mut best = 0;
    for a in 0..3 {
        for b in (a + 1)..4 {
            for c in (b + 1)..5 {
                for d in (c + 1)..6 {
                    for e in (d + 1)..7 {
                        best = best.max(eval5([cards[a], cards[b], cards[c], cards[d], cards[e]]));
                    }
                }
            }
        }
    }
    best
}

/// One betting round for two seats: who put what in so far, who may act, what a raise must be.
/// The betting engine is written for `SEATS` but never names a seat outside `[0, 2)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    /// Chips committed this street.
    pub bet: [Chips; SEATS],
    /// Chips uncommitted.
    pub stack: [Chips; SEATS],
    /// A seat that folded; it owes nothing and wins nothing.
    pub folded: [bool; SEATS],
    /// The seat that must act next. `None` closes the round: bets matched and both answered.
    pub to_act: Option<usize>,
    /// The last full raise's size (first raise: the big blind).
    pub min_raise: Chips,
    /// The big blind: the least an opening bet may be.
    pub big_blind: Chips,
    /// Whether the seat to act may still raise: a short all-in does not reopen the betting.
    pub can_reopen: bool,
    /// A seat that answered the current bet level.
    pub answered: [bool; SEATS],
}

/// One legal play in a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    Fold,
    Check,
    Call,
    /// Commit `to` chips this street in total (a bet, or a raise-to).
    To(Chips),
    /// Commit the whole remaining stack.
    AllIn,
}

impl Round {
    /// Open a street: blinds `sb` (seat `first`, the button, who also acts first preflop) and
    /// `bb` are already committed by the caller on the hand-opening street; on later streets
    /// `first` is the seat after the button and nothing is committed.
    pub fn open(
        stack: [Chips; SEATS],
        first: usize,
        big_blind: Chips,
        blinds: Option<(Chips, Chips)>,
    ) -> Round {
        let mut r = Round {
            bet: [0; SEATS],
            stack,
            folded: [false; SEATS],
            to_act: Some(first),
            min_raise: big_blind,
            big_blind,
            can_reopen: true,
            answered: [false; SEATS],
        };
        if let Some((sb, bb)) = blinds {
            r.commit(first, sb.min(r.stack[first]));
            r.commit(1 - first, bb.min(r.stack[1 - first]));
            // A seat committed short of the blind is all-in but has still "answered" only in
            // the sense that it may not act again.
            r.min_raise = bb;
        }
        // A seat that cannot act does not hold the action: an all-in `first` passes it to the
        // other seat; an all-in `first` facing nothing left to answer closes the round, as does
        // an all-in other the first already out-committed.
        if r.stack[first] == 0 {
            r.to_act = if r.stack[1 - first] > 0 {
                Some(1 - first)
            } else {
                None
            };
        } else if r.stack[1 - first] == 0 && r.bet[first] >= r.bet[1 - first] {
            r.to_act = None;
        }
        r
    }

    fn commit(&mut self, seat: usize, amount: Chips) {
        let a = amount.min(self.stack[seat]);
        self.stack[seat] -= a;
        self.bet[seat] += a;
    }

    /// The level a call must reach.
    pub fn level(&self) -> Chips {
        self.bet[0].max(self.bet[1])
    }

    /// What `seat` owes to match the level.
    pub fn to_call(&self, seat: usize) -> Chips {
        self.level() - self.bet[seat]
    }

    /// The least `bet`-to amount a raise may reach for `seat`, and the most (all-in). None when
    /// no raise is open: after a short all-in the betting is closed, and a seat whose stack is
    /// at or under the call may only match it.
    pub fn raise_bounds(&self, seat: usize) -> Option<(Chips, Chips)> {
        let level = self.level();
        let max_to = self.bet[seat] + self.stack[seat];
        if level > 0 && (!self.can_reopen || max_to <= level) {
            return None;
        }
        if max_to <= level {
            return None;
        }
        let min_to = if level == 0 {
            self.big_blind
        } else {
            level + self.min_raise
        };
        if min_to > max_to {
            // Only the all-in itself is legal, and it does not reopen the betting.
            return Some((max_to, max_to));
        }
        Some((min_to, max_to))
    }

    /// What `seat` may legally send, for the legal list and for `legal`'s display bounds.
    pub fn legal(&self, seat: usize) -> Vec<Play> {
        let mut out = vec![Play::Fold];
        if self.to_call(seat) == 0 {
            out.push(Play::Check);
        } else {
            out.push(Play::Call);
        }
        if let Some((min, _)) = self.raise_bounds(seat) {
            out.push(Play::To(min));
        }
        if self.stack[seat] > 0 {
            out.push(Play::AllIn);
        }
        out
    }

    /// Play `play` for `seat` (which must be `to_act`). Returns the seat's commitment, or why.
    pub fn act(&mut self, seat: usize, play: Play) -> Result<Chips, String> {
        if self.to_act != Some(seat) {
            return Err("not your turn".into());
        }
        if self.folded[seat] {
            return Err("the seat folded".into());
        }
        match play {
            Play::Fold => {
                self.folded[seat] = true;
                self.answered[seat] = true;
            }
            Play::Check => {
                if self.to_call(seat) != 0 {
                    return Err("there is a bet to call".into());
                }
                self.answered[seat] = true;
            }
            Play::Call => {
                if self.to_call(seat) == 0 {
                    return Err("nothing to call".into());
                }
                let a = self.to_call(seat).min(self.stack[seat]);
                self.commit(seat, a);
                self.answered[seat] = true;
            }
            Play::AllIn => {
                let a = self.stack[seat];
                if a == 0 {
                    return Err("the seat is already all in".into());
                }
                self.commit(seat, a);
                let level = self.level();
                let other = 1 - seat;
                let raise_by = self.bet[seat] - self.bet[other].min(self.bet[seat]);
                if self.bet[seat] > self.bet[other] && raise_by >= self.min_raise {
                    self.min_raise = raise_by;
                    self.can_reopen = true;
                } else if self.bet[seat] > self.bet[other] {
                    self.can_reopen = false;
                }
                let _ = level;
                self.answered[seat] = true;
            }
            Play::To(to) => {
                let level = self.level();
                let max_to = self.bet[seat] + self.stack[seat];
                if to <= self.bet[seat] {
                    return Err("the seat already has that much in".into());
                }
                if to > max_to {
                    return Err("more than the stack".into());
                }
                if level == 0 {
                    // An opening bet is at least the big blind, or an all-in for less.
                    if to < self.big_blind && to < max_to {
                        return Err("a bet is at least the big blind".into());
                    }
                    self.commit(seat, to - self.bet[seat]);
                    if to >= self.big_blind {
                        self.min_raise = to;
                    } else {
                        self.can_reopen = false;
                    }
                    self.answered[seat] = true;
                } else {
                    if to <= level {
                        return Err("that is a call, not a raise".into());
                    }
                    let raise_by = to - level;
                    if raise_by >= self.min_raise {
                        if !self.can_reopen {
                            return Err("a short all-in closed the betting".into());
                        }
                        self.commit(seat, to - self.bet[seat]);
                        self.min_raise = raise_by;
                        self.can_reopen = true;
                    } else {
                        // Only an all-in may be short of a full raise, and it does not reopen.
                        if to != max_to {
                            return Err("below the minimum raise".into());
                        }
                        self.commit(seat, to - self.bet[seat]);
                        self.can_reopen = false;
                    }
                    self.answered[seat] = true;
                }
            }
        }
        self.step();
        Ok(self.bet[seat])
    }

    /// The next seat to act, or None when the round is over: a fold, or the other seat has
    /// answered the level and matched it, or nobody can act.
    fn step(&mut self) {
        let me = self.to_act.expect("checked above");
        let other = 1 - me;
        self.to_act = if self.folded[me] || self.folded[other] {
            None
        } else {
            let need_other = self.bet[other] < self.bet[me]
                || (!self.answered[other] && self.bet[other] == self.bet[me]);
            if need_other && self.stack[other] > 0 {
                Some(other)
            } else {
                // The other matched and answered, is all-in short (the excess returns), or
                // cannot act at all: the round is closed.
                None
            }
        };
    }

    /// Whether the round is closed.
    pub fn closed(&self) -> bool {
        self.to_act.is_none()
    }

    /// Whether `seat` still owes a decision.
    pub fn owes(&self, seat: usize) -> bool {
        self.to_act == Some(seat)
    }
}

/// The pot and side pots at showdown, and what each seat takes back (POKER-HEADSUP §4.5):
/// unmatched committed chips return to their seat; the rest is the contested pot the winners
/// share, odd chip to the seat after the button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    /// The contested pot: the raked base.
    pub pot: Chips,
    /// Each seat's matched contribution (the attribution weights; they sum to `pot`).
    pub weights: [Chips; SEATS],
    /// Each seat's share of the pot.
    pub pot_shares: [Chips; SEATS],
    /// Each seat's final gross chips: stack + returned + pot share. Sums to the pool.
    pub gross: [Chips; SEATS],
}

/// Settle a hand: `committed[i]` is what seat `i` put in across all streets, `stack[i]` its
/// uncommitted chips, `alive[i]` whether it is still in (not folded, not forfeited), `rank[i]`
/// its hand rank at showdown (None when the seat conceded — it cannot win).
/// `first` is the seat that gets an odd chip (the seat after the button).
pub fn settle(
    committed: [Chips; SEATS],
    stack: [Chips; SEATS],
    alive: [bool; SEATS],
    rank: [Option<Rank>; SEATS],
    first: usize,
) -> Settlement {
    let matched = committed[0].min(committed[1]);
    let pot = matched * 2;
    let weights = [matched, matched];
    let returned = [
        committed[0].saturating_sub(matched),
        committed[1].saturating_sub(matched),
    ];
    let contenders: Vec<usize> = (0..SEATS)
        .filter(|&i| alive[i] && rank[i].is_some())
        .collect();
    let mut pot_shares = [0; SEATS];
    match contenders.len() {
        0 => {
            // Dead hand: nobody takes the pot; it returns contribution-wise, unraked.
            return Settlement {
                pot: 0,
                weights: [0; SEATS],
                pot_shares: [0; SEATS],
                gross: [stack[0] + committed[0], stack[1] + committed[1]],
            };
        }
        1 => {
            pot_shares[contenders[0]] = pot;
        }
        _ => {
            let best = contenders.iter().map(|&i| rank[i].unwrap()).max().unwrap();
            let winners: Vec<usize> = contenders
                .iter()
                .copied()
                .filter(|&i| rank[i] == Some(best))
                .collect();
            let each = pot / winners.len() as u128;
            let mut rest = pot - each * winners.len() as u128;
            // Odd chips to the winners nearest after the button.
            let mut order: Vec<usize> = winners.clone();
            order.sort_by_key(|&i| (SEATS + i - first) % SEATS);
            for &w in &order {
                pot_shares[w] = each;
            }
            for &w in &order {
                if rest == 0 {
                    break;
                }
                pot_shares[w] += 1;
                rest -= 1;
            }
        }
    }
    let gross = [
        stack[0] + returned[0] + pot_shares[0],
        stack[1] + returned[1] + pot_shares[1],
    ];
    Settlement {
        pot,
        weights,
        pot_shares,
        gross,
    }
}

/// D-224 K5 poker rake schedule: 2% (`200 bps`) of the contested pot, capped at `5 × big_blind`
/// per hand, with "no flop, no drop" (zero rake if the flop was never dealt).
pub const RAKE_K5_BPS: u128 = 200;
/// Maximum rake per hand in big blinds under D-224 K5.
pub const RAKE_K5_CAP_BB: u128 = 5;

/// Computes the K5 poker rake for a settled pot (`pot`), big blind (`big_blind`), and whether
/// the flop was dealt (`flop_seen`). Exact integer arithmetic, zero overflow.
pub fn rake_k5(pot: Chips, big_blind: Chips, flop_seen: bool) -> Chips {
    if !flop_seen || pot == 0 {
        return 0;
    }
    let raw = (pot / 10_000)
        .saturating_mul(RAKE_K5_BPS)
        .saturating_add((pot % 10_000) * RAKE_K5_BPS / 10_000);
    let cap = big_blind.saturating_mul(RAKE_K5_CAP_BB);
    raw.min(cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k5_poker_rake_no_flop_no_drop_and_5bb_cap() {
        let bb = 100;
        // No flop, no drop — even for huge preflop pots.
        assert_eq!(rake_k5(50_000, bb, false), 0);
        // Post-flop small pot (< 250 BB): exact 2%.
        assert_eq!(rake_k5(1_200, bb, true), 24);
        assert_eq!(rake_k5(25_000, bb, true), 500);
        // Post-flop deep pot (> 250 BB): capped at 5 BB = 500.
        assert_eq!(rake_k5(100_000, bb, true), 500);
        // Zero pot: 0.
        assert_eq!(rake_k5(0, bb, true), 0);
    }
}
