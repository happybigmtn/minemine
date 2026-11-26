//! No-limit Hold'em betting and side pots for a ring of 2 to [`MAX_SEATS`] seats (D-420): the
//! multiway sibling of [`crate::rules`], which stays the heads-up engine byte for byte. Integer
//! only — no floats, no IO, no clock, no unsafe.
//!
//! Seats are numbered clockwise; "after" a seat is the next index modulo the ring.
#![forbid(unsafe_code)]

use crate::rules::{Chips, Play, Rank};

/// The most seats a ring table holds.
pub const MAX_SEATS: usize = 10;

/// Fixed penalty in big blinds paid to the pot by a folded seat that withholds a decryption token
/// (capped at its remaining stack; D-475).
pub const FOLDED_WITHHOLD_PENALTY_BB: Chips = 10;

/// The blinds' seats and the first to act preflop for a ring of `n` seats with `button`.
/// Heads-up the button posts the small blind and acts first; from three seats on the two seats
/// after the button post the blinds and the seat after the big blind acts first.
pub fn blind_seats(n: usize, button: usize) -> (usize, usize, usize) {
    if n == 2 {
        (button, (button + 1) % n, button)
    } else {
        ((button + 1) % n, (button + 2) % n, (button + 3) % n)
    }
}

/// One betting street for the ring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    /// Chips committed this street.
    pub bet: Vec<Chips>,
    /// Chips uncommitted.
    pub stack: Vec<Chips>,
    /// Seats out of the hand: folded on this street or an earlier one, or conceded.
    pub folded: Vec<bool>,
    /// The seat that must act next. `None` closes the street.
    pub to_act: Option<usize>,
    /// The last full raise's size (first: the big blind).
    pub min_raise: Chips,
    /// The big blind: the least an opening bet may be.
    pub big_blind: Chips,
    /// How many full bets and raises this street has seen. A short all-in does not count.
    pub raises: u32,
    /// `raises` as it stood when each seat last acted this street; `None` before it acts. A seat
    /// may raise only if a full raise came after its last action: a short all-in does not
    /// reopen the betting to seats that already acted.
    pub acted: Vec<Option<u32>>,
}

impl Round {
    /// Open a street. `blinds` posts `(small seat, small, big seat, big)` first, on the hand's
    /// opening street. `first` is where the search for the first seat to act starts.
    pub fn open(
        stack: Vec<Chips>,
        folded: Vec<bool>,
        first: usize,
        big_blind: Chips,
        blinds: Option<(usize, Chips, usize, Chips)>,
    ) -> Round {
        let n = stack.len();
        let mut r = Round {
            bet: vec![0; n],
            stack,
            folded,
            to_act: None,
            min_raise: big_blind,
            big_blind,
            raises: 0,
            acted: vec![None; n],
        };
        if let Some((sb_seat, sb, bb_seat, bb)) = blinds {
            r.commit(sb_seat, sb);
            r.commit(bb_seat, bb);
            r.min_raise = bb;
        }
        r.to_act = r.next_from(first);
        r
    }

    fn commit(&mut self, seat: usize, amount: Chips) {
        let a = amount.min(self.stack[seat]);
        self.stack[seat] -= a;
        self.bet[seat] += a;
    }

    /// The seats.
    pub fn seats(&self) -> usize {
        self.bet.len()
    }

    /// The level a call must reach.
    pub fn level(&self) -> Chips {
        self.bet.iter().copied().max().unwrap_or(0)
    }

    /// What `seat` owes to match the level.
    pub fn to_call(&self, seat: usize) -> Chips {
        self.level() - self.bet[seat]
    }

    /// Seats still in the hand.
    pub fn live(&self) -> usize {
        self.folded.iter().filter(|f| !**f).count()
    }

    /// Whether `seat` may still raise: it has not acted since the last full raise.
    fn may_raise(&self, seat: usize) -> bool {
        self.acted[seat].is_none_or(|at| at < self.raises)
    }

    /// Whether `seat` owes a decision now, before turn order is considered.
    fn needs(&self, seat: usize) -> bool {
        if self.folded[seat] || self.stack[seat] == 0 || self.live() < 2 {
            return false;
        }
        let level = self.level();
        // Nobody left to bet against: every other live seat is all in and this seat has
        // matched the most of them.
        let others_can_act = (0..self.seats())
            .any(|i| i != seat && !self.folded[i] && self.stack[i] > 0);
        if !others_can_act && self.bet[seat] >= level {
            return false;
        }
        self.acted[seat].is_none() || self.bet[seat] < level
    }

    /// The first seat from `from` on, clockwise, that owes a decision.
    fn next_from(&self, from: usize) -> Option<usize> {
        let n = self.seats();
        (0..n).map(|i| (from + i) % n).find(|&s| self.needs(s))
    }

    /// The least and most `bet`-to amounts a raise may reach for `seat`. None when no raise is
    /// open to it.
    pub fn raise_bounds(&self, seat: usize) -> Option<(Chips, Chips)> {
        let level = self.level();
        let max_to = self.bet[seat] + self.stack[seat];
        if max_to <= level || (level > 0 && !self.may_raise(seat)) {
            return None;
        }
        let min_to = if level == 0 {
            self.big_blind
        } else {
            level + self.min_raise
        };
        if min_to > max_to {
            return Some((max_to, max_to));
        }
        Some((min_to, max_to))
    }

    /// Whether `seat` may go all in: always for a call or less, otherwise only when a raise is
    /// open to it.
    pub fn may_all_in(&self, seat: usize) -> bool {
        self.stack[seat] > 0
            && (self.bet[seat] + self.stack[seat] <= self.level()
                || self.raise_bounds(seat).is_some())
    }

    /// What `seat` may send.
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
        if self.may_all_in(seat) {
            out.push(Play::AllIn);
        }
        out
    }

    /// Record a raise to `to` by `seat`: full when it covers the last full raise.
    fn raise_to(&mut self, seat: usize, to: Chips) {
        let level = self.level();
        self.commit(seat, to - self.bet[seat]);
        let by = to.saturating_sub(level);
        let full = if level == 0 {
            to >= self.big_blind
        } else {
            by >= self.min_raise
        };
        if full {
            self.min_raise = if level == 0 { to } else { by };
            self.raises += 1;
        }
    }

    /// Play `play` for `seat`, which must be `to_act`. Returns the seat's street total.
    pub fn act(&mut self, seat: usize, play: Play) -> Result<Chips, String> {
        if seat >= self.seats() || self.to_act != Some(seat) {
            return Err("not your turn".into());
        }
        let level = self.level();
        let max_to = self.bet[seat] + self.stack[seat];
        match play {
            Play::Fold => self.folded[seat] = true,
            Play::Check => {
                if self.to_call(seat) != 0 {
                    return Err("there is a bet to call".into());
                }
            }
            Play::Call => {
                if self.to_call(seat) == 0 {
                    return Err("nothing to call".into());
                }
                self.commit(seat, self.to_call(seat));
            }
            Play::AllIn => {
                if !self.may_all_in(seat) {
                    return Err("the betting is closed to this seat: call or fold".into());
                }
                if max_to > level {
                    self.raise_to(seat, max_to);
                } else {
                    self.commit(seat, self.stack[seat]);
                }
            }
            Play::To(to) => {
                if to <= self.bet[seat] {
                    return Err("the seat already has that much in".into());
                }
                if to > max_to {
                    return Err("more than the stack".into());
                }
                if level == 0 {
                    if to < self.big_blind && to < max_to {
                        return Err("a bet is at least the big blind".into());
                    }
                } else {
                    if to <= level {
                        return Err("that is a call, not a raise".into());
                    }
                    if !self.may_raise(seat) {
                        return Err("a short all-in closed the betting".into());
                    }
                    if to - level < self.min_raise && to != max_to {
                        return Err("below the minimum raise".into());
                    }
                }
                self.raise_to(seat, to);
            }
        }
        self.acted[seat] = Some(self.raises);
        self.to_act = self.next_from((seat + 1) % self.seats());
        Ok(self.bet[seat])
    }

    /// Whether the street is closed.
    pub fn closed(&self) -> bool {
        self.to_act.is_none()
    }

    /// Whether `seat` owes a decision.
    pub fn owes(&self, seat: usize) -> bool {
        self.to_act == Some(seat)
    }
}

/// A ring hand's settlement: the contested pot (the rake base), each seat's contribution to it,
/// its share of it, and the gross it leaves with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    /// The contested pot: every layer of committed chips at least two seats reached.
    pub pot: Chips,
    /// Each seat's contribution to `pot` (sums to it).
    pub weights: Vec<Chips>,
    /// Each seat's share of `pot` (sums to it).
    pub pot_shares: Vec<Chips>,
    /// Each seat's final chips: stack, returned excess and pot share. Sums to the pool.
    pub gross: Vec<Chips>,
}

/// One layer of the pot: the chips every seat put in between two levels, and the seats that can
/// win it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    /// The chips in the layer.
    pub amount: Chips,
    /// The seats that put chips in it.
    pub contributors: Vec<usize>,
    /// The seats that may win it: they put in at least its top and are still in.
    pub eligible: Vec<usize>,
}

/// The main pot and side pots, bottom up, from what each seat committed. `alive[i]` says seat `i`
/// can still win.
pub fn layers(committed: &[Chips], alive: &[bool]) -> Vec<Layer> {
    let mut levels: Vec<Chips> = committed.iter().copied().filter(|c| *c > 0).collect();
    levels.sort_unstable();
    levels.dedup();
    let mut out = Vec::new();
    let mut below = 0;
    for top in levels {
        let mut amount = 0;
        let mut contributors = Vec::new();
        for (i, &c) in committed.iter().enumerate() {
            let part = c.min(top) - c.min(below);
            if part > 0 {
                amount += part;
                contributors.push(i);
            }
        }
        let eligible = contributors
            .iter()
            .copied()
            .filter(|&i| alive[i] && committed[i] >= top)
            .collect();
        out.push(Layer {
            amount,
            contributors,
            eligible,
        });
        below = top;
    }
    out
}

/// Settle a ring hand. `committed[i]` is what seat `i` put in over every street, `stack[i]` its
/// uncommitted chips, `rank[i]` its hand at showdown, or `Some(0)` for every seat sharing a pot
/// no card decides; `None` for a seat that cannot win (folded, mucked, conceded). `first` is the
/// seat after the button, from which odd chips go clockwise.
///
/// A layer only one seat reached is that seat's unmatched excess and comes back unraked. A layer
/// no seat still in reached (its contributors all folded above the live seats' levels) goes to
/// the nearest layer below with a seat that can win it. With no seat able to win at all the hand
/// is dead: every seat's chips come back and nothing is raked.
pub fn settle(
    committed: &[Chips],
    stack: &[Chips],
    rank: &[Option<Rank>],
    first: usize,
) -> Settlement {
    let n = committed.len();
    let alive: Vec<bool> = rank.iter().map(Option::is_some).collect();
    let dead = Settlement {
        pot: 0,
        weights: vec![0; n],
        pot_shares: vec![0; n],
        gross: (0..n).map(|i| stack[i] + committed[i]).collect(),
    };
    if !alive.iter().any(|a| *a) {
        return dead;
    }
    let mut levels: Vec<Chips> = committed.iter().copied().filter(|c| *c > 0).collect();
    levels.sort_unstable();
    levels.dedup();
    let mut returned = vec![0; n];
    // (amount, eligible) of every layer someone can win, top down.
    let mut contested: Vec<(Chips, Vec<usize>)> = Vec::new();
    // Each seat's part of the layers above that nobody still in reached, waiting for the layer
    // below that takes them.
    let mut carried = vec![0; n];
    for (k, &top) in levels.iter().enumerate().rev() {
        let below = if k == 0 { 0 } else { levels[k - 1] };
        let parts: Vec<Chips> = committed
            .iter()
            .map(|&c| c.min(top) - c.min(below))
            .collect();
        let contributors: Vec<usize> = (0..n).filter(|&i| parts[i] > 0).collect();
        if contributors.len() == 1 {
            returned[contributors[0]] += parts[contributors[0]];
            continue;
        }
        let eligible: Vec<usize> = contributors
            .iter()
            .copied()
            .filter(|&i| alive[i] && committed[i] >= top)
            .collect();
        let amount: Chips = parts.iter().sum();
        if eligible.is_empty() {
            for i in 0..n {
                carried[i] += parts[i];
            }
        } else {
            let carry: Chips = carried.iter().sum();
            contested.push((amount + carry, eligible));
            carried = vec![0; n];
        }
    }
    // What no layer below could take goes to the lowest layer that has a winner, or, with none,
    // back to whoever put it in.
    let carry: Chips = carried.iter().sum();
    if carry > 0 {
        match contested.last_mut() {
            Some(last) => last.0 += carry,
            None => {
                for i in 0..n {
                    returned[i] += carried[i];
                }
            }
        }
    }
    if contested.is_empty() {
        let mut s = dead;
        s.gross = (0..n).map(|i| stack[i] + returned[i]).collect();
        // Every chip came back: nothing was contested.
        debug_assert_eq!(
            s.gross.iter().sum::<Chips>(),
            committed.iter().sum::<Chips>() + stack.iter().sum::<Chips>()
        );
        return s;
    }
    let weights: Vec<Chips> = (0..n).map(|i| committed[i] - returned[i]).collect();
    let pot: Chips = weights.iter().sum();
    let mut pot_shares = vec![0; n];
    for (amount, eligible) in contested {
        let best = eligible
            .iter()
            .filter_map(|&i| rank[i])
            .max()
            .expect("eligible seats rank");
        let winners: Vec<usize> = eligible
            .into_iter()
            .filter(|&i| rank[i] == Some(best))
            .collect();
        share(amount, winners, first, n, &mut pot_shares);
    }
    let gross = (0..n)
        .map(|i| stack[i] + returned[i] + pot_shares[i])
        .collect();
    Settlement {
        pot,
        weights,
        pot_shares,
        gross,
    }
}

/// Share `amount` equally among `winners`, odd chips one each clockwise from `first`.
pub fn share(amount: Chips, mut winners: Vec<usize>, first: usize, n: usize, out: &mut [Chips]) {
    if winners.is_empty() {
        return;
    }
    winners.sort_by_key(|&i| (n + i - first) % n);
    let each = amount / winners.len() as Chips;
    let mut rest = amount - each * winners.len() as Chips;
    for &w in &winners {
        out[w] += each;
        if rest > 0 {
            out[w] += 1;
            rest -= 1;
        }
    }
}

/// Deduct up to each `(seat, cap)` amount from that seat's remaining gross, add what was taken to
/// the pot under that seat's weight, and share it equally among `to` (odd chips clockwise from
/// `first`). Used for withheld-token settlements (D-475): an in-hand withholder forfeits any
/// unmatched part of its stake in the hand (keeping its uncommitted stack), and a folded
/// withholder pays up to [`FOLDED_WITHHOLD_PENALTY_BB`] big blinds (or its remaining stack if
/// smaller). `to` must not be empty.
pub fn penalize(s: &mut Settlement, penalties: &[(usize, Chips)], to: &[usize], first: usize) {
    let n = s.gross.len();
    let mut taken = 0;
    for &(w, cap) in penalties {
        let take = cap.min(s.gross[w]);
        if take == 0 {
            continue;
        }
        s.gross[w] -= take;
        // A withholder is excluded from winning (`rank[w] == None`), so its `pot_shares[w]` is
        // already zero; what is taken comes from its uncommitted stack or unmatched excess and
        // joins the pot as its contribution.
        debug_assert_eq!(s.pot_shares[w], 0);
        s.weights[w] += take;
        taken += take;
    }
    if taken == 0 {
        return;
    }
    s.pot = s.weights.iter().sum();
    let mut extra = vec![0; n];
    share(taken, to.to_vec(), first, n, &mut extra);
    for (i, add_extra) in extra.into_iter().enumerate() {
        s.pot_shares[i] += add_extra;
        s.gross[i] += add_extra;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranks(r: &[Option<Rank>]) -> Vec<Option<Rank>> {
        r.to_vec()
    }

    #[test]
    fn three_all_ins_make_a_main_pot_and_two_side_pots() {
        // A all in for 100, B for 300, C for 600, D covers with 600: four seats, three layers.
        let committed = [100, 300, 600, 600];
        let stack = [0, 0, 0, 400];
        // A has the best hand, then B, then C, then D.
        let s = settle(&committed, &stack, &ranks(&[Some(9), Some(8), Some(7), Some(6)]), 1);
        // Main pot 4 × 100 to A; side pot 3 × 200 to B; side pot 2 × 300 to C.
        assert_eq!(s.pot_shares, vec![400, 600, 600, 0]);
        assert_eq!(s.gross, vec![400, 600, 600, 400]);
        assert_eq!(s.pot, 1_600);
        assert_eq!(s.weights, vec![100, 300, 600, 600]);
        assert_eq!(s.gross.iter().sum::<Chips>(), 1_600 + 400);
    }

    #[test]
    fn an_uncalled_top_comes_back_unraked() {
        let committed = [100, 100, 500];
        let stack = [0, 900, 500];
        let s = settle(&committed, &stack, &ranks(&[Some(1), Some(2), Some(3)]), 0);
        assert_eq!(s.weights, vec![100, 100, 100]);
        assert_eq!(s.pot, 300);
        assert_eq!(s.pot_shares, vec![0, 0, 300]);
        assert_eq!(s.gross, vec![0, 900, 1_200]);
    }

    #[test]
    fn a_split_side_pot_gives_odd_chips_clockwise_from_the_seat_after_the_button() {
        let committed = [101, 101, 101];
        let stack = [0, 0, 0];
        let s = settle(&committed, &stack, &ranks(&[Some(5), None, Some(5)]), 2);
        // 303 between seats 0 and 2: 151 each and the odd chip to seat 2 (after the button).
        assert_eq!(s.pot_shares, vec![151, 0, 152]);
    }

    #[test]
    fn a_layer_only_folded_seats_reached_falls_to_the_layer_below() {
        // A all in 100 and B all in 50 are live; C and D bet 300 and folded.
        let committed = [100, 50, 300, 300];
        let stack = [0, 0, 700, 700];
        let s = settle(&committed, &stack, &ranks(&[Some(1), Some(2), None, None]), 0);
        // Layer 0..50: 200 to B (best). Layer 50..100: 150 to A. Layer 100..300: 400, nobody
        // live reached it: falls to the layer below, A's.
        assert_eq!(s.pot_shares, vec![550, 200, 0, 0]);
        assert_eq!(s.pot, 750);
        assert_eq!(s.gross.iter().sum::<Chips>(), 750 + 1_400);
    }

    /// Any commitments, stacks and ranks: the pool is conserved, the pot is what was matched,
    /// and nobody wins more than every seat could put against it.
    #[test]
    fn every_settlement_conserves_the_pool() {
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |m: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % m
        };
        for _ in 0..20_000 {
            let n = 2 + next(MAX_SEATS as u64 - 1) as usize;
            let committed: Vec<Chips> = (0..n).map(|_| Chips::from(next(6) as u32) * 50).collect();
            let stack: Vec<Chips> = (0..n).map(|_| Chips::from(next(4) as u32) * 30).collect();
            let rank: Vec<Option<Rank>> = (0..n)
                .map(|_| (next(3) > 0).then(|| next(4) as Rank))
                .collect();
            let first = next(n as u64) as usize;
            let s = settle(&committed, &stack, &rank, first);
            let pool: Chips = committed.iter().sum::<Chips>() + stack.iter().sum::<Chips>();
            assert_eq!(s.gross.iter().sum::<Chips>(), pool);
            assert_eq!(s.weights.iter().sum::<Chips>(), s.pot);
            assert_eq!(s.pot_shares.iter().sum::<Chips>(), s.pot);
            for i in 0..n {
                assert!(s.weights[i] <= committed[i]);
                assert!(s.gross[i] >= stack[i]);
                if rank[i].is_none() {
                    assert_eq!(s.pot_shares[i], 0, "a seat that cannot win wins nothing");
                }
            }
        }
    }

    #[test]
    fn an_in_hand_withholder_forfeits_only_its_stake_in_the_hand() {
        // Seat 2 is still in with 50 committed and 950 behind; seats 0 and 1 share the pot.
        let committed = [50, 50, 50];
        let stack = [950, 950, 950];
        let rank = [Some(0), Some(0), None];
        let mut s = settle(&committed, &stack, &rank, 0);
        let extra = committed[2].saturating_sub(s.weights[2]);
        penalize(&mut s, &[(2, extra)], &[0, 1], 0);
        assert_eq!(s.gross, vec![950 + 75, 950 + 75, 950]);
        assert_eq!(s.pot, 150);
        assert_eq!(s.weights.iter().sum::<Chips>(), s.pot);
        assert_eq!(s.pot_shares.iter().sum::<Chips>(), s.pot);
        assert_eq!(s.gross.iter().sum::<Chips>(), 3_000);
    }

    #[test]
    fn a_folded_withholder_pays_ten_big_blinds_not_its_whole_stack() {
        // Seat 2 folded preflop (0 committed, 1000 behind) with bb = 10: pays 100, keeps 900.
        let bb = 10;
        let committed = [20, 20, 0];
        let stack = [980, 980, 1_000];
        let rank = [Some(0), Some(0), None];
        let mut s = settle(&committed, &stack, &rank, 0);
        penalize(&mut s, &[(2, FOLDED_WITHHOLD_PENALTY_BB * bb)], &[0, 1], 0);
        assert_eq!(s.gross[2], 900);
        assert_eq!(s.gross, vec![980 + 20 + 50, 980 + 20 + 50, 900]);
        assert_eq!(s.pot, 40 + 100);
        assert_eq!(s.weights, vec![20, 20, 100]);
        assert_eq!(s.weights.iter().sum::<Chips>(), s.pot);
        assert_eq!(s.pot_shares.iter().sum::<Chips>(), s.pot);
        assert_eq!(s.gross.iter().sum::<Chips>(), 3_000);
    }

    #[test]
    fn a_folded_withholder_with_a_short_stack_pays_its_remaining_stack() {
        // Seat 2 folded with only 40 behind (< 10 * 10 = 100): pays 40, gross 0.
        let bb = 10;
        let committed = [960, 960, 960];
        let stack = [40, 40, 40];
        let rank = [Some(0), Some(0), None];
        let mut s = settle(&committed, &stack, &rank, 0);
        penalize(&mut s, &[(2, FOLDED_WITHHOLD_PENALTY_BB * bb)], &[0, 1], 0);
        assert_eq!(s.gross[2], 0);
        assert_eq!(s.gross, vec![40 + 1_440 + 20, 40 + 1_440 + 20, 0]);
        assert_eq!(s.pot, 2_880 + 40);
        assert_eq!(s.weights, vec![960, 960, 1_000]);
        assert_eq!(s.weights.iter().sum::<Chips>(), s.pot);
        assert_eq!(s.pot_shares.iter().sum::<Chips>(), s.pot);
        assert_eq!(s.gross.iter().sum::<Chips>(), 3_000);
    }

    #[test]
    fn nobody_able_to_win_is_a_dead_hand() {
        let s = settle(&[50, 50], &[950, 950], &[None, None], 0);
        assert_eq!((s.pot, s.gross.clone()), (0, vec![1_000, 1_000]));
    }

    #[test]
    fn six_seats_post_blinds_after_the_button_and_under_the_gun_acts_first() {
        assert_eq!(blind_seats(6, 0), (1, 2, 3));
        assert_eq!(blind_seats(6, 5), (0, 1, 2));
        assert_eq!(blind_seats(3, 1), (2, 0, 1));
        assert_eq!(blind_seats(2, 1), (1, 0, 1));
        let (sb, bb, first) = blind_seats(6, 4);
        let r = Round::open(vec![1_000; 6], vec![false; 6], first, 10, Some((sb, 5, bb, 10)));
        assert_eq!(r.bet, vec![10, 0, 0, 0, 0, 5]);
        assert_eq!(r.to_act, Some(1));
    }

    #[test]
    fn the_big_blind_has_its_option_and_a_street_closes_when_everyone_answered() {
        let (sb, bb, first) = blind_seats(3, 0);
        let mut r = Round::open(vec![1_000; 3], vec![false; 3], first, 10, Some((sb, 5, bb, 10)));
        assert_eq!(r.to_act, Some(0));
        r.act(0, Play::Call).unwrap();
        r.act(1, Play::Call).unwrap();
        // The big blind may still raise.
        assert_eq!(r.to_act, Some(2));
        assert!(r.raise_bounds(2).is_some());
        r.act(2, Play::Check).unwrap();
        assert!(r.closed());
    }

    #[test]
    fn a_short_all_in_does_not_reopen_the_betting_to_a_seat_that_acted() {
        // Seat 0 bets 100; seat 1 (150 behind) goes all in short of a full raise; seat 2 calls;
        // seat 0 may only call or fold.
        let mut r = Round::open(vec![1_000, 150, 1_000], vec![false; 3], 0, 10, None);
        r.act(0, Play::To(100)).unwrap();
        r.act(1, Play::AllIn).unwrap();
        assert_eq!(r.raises, 1);
        // Seat 2 has not acted: it may raise.
        assert!(r.raise_bounds(2).is_some());
        r.act(2, Play::Call).unwrap();
        assert_eq!(r.to_act, Some(0));
        assert!(r.raise_bounds(0).is_none());
        assert!(!r.may_all_in(0));
        assert!(r.act(0, Play::To(400)).is_err());
        assert!(r.act(0, Play::AllIn).is_err());
        r.act(0, Play::Call).unwrap();
        assert!(r.closed());
        assert_eq!(r.bet, vec![150, 150, 150]);
    }

    #[test]
    fn folds_and_all_ins_are_skipped_in_turn_order() {
        let mut r = Round::open(vec![1_000, 0, 1_000, 1_000], vec![false, false, true, false], 0, 10, None);
        assert_eq!(r.to_act, Some(0));
        r.act(0, Play::Check).unwrap();
        // Seat 1 is all in and seat 2 folded: seat 3 is next.
        assert_eq!(r.to_act, Some(3));
        r.act(3, Play::Check).unwrap();
        assert!(r.closed());
    }
}
