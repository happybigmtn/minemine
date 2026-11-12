//! The house seats' play: the app's `cover` preset (`games/craps/src/strategies.ts`), the strategy
//! the best-response loop in `docs/games/reference/craps/SIM.md` settles on most (four seats of
//! eight) and the one paid most in its mixed field (39.2%). Until the fifth roll, or while it is
//! outside the paid places, it puts a chip where a chip is worth most to it as the table stands:
//! a spot's rolls out of 36, times the solo bonus when nobody else is on it, shared with the seats
//! that are. From the fifth roll, while it is in the paid places, it stands where the best seat at
//! or below it stands, so whatever that seat wins is split.
//!
//! On the chain it moves once, at the close (`docs/build/GAMES.md`, "A house seat's move is drawn
//! after the close"), so the app's wait of two seconds is moot: it sees every chip placed.
//! Integer only: the worths are compared as fractions, and a tie is broken by a draw among the
//! tied spots, where the app draws a fraction.
use crate::{shut, CrapsState};
use mine_core::{rank, Action, Rng, Seat};

/// The roll, counted from 0, from which `cover` shadows a rival.
pub const FROM: i64 = 4;
/// The paid places it plays for: the game's two.
pub const PAID: usize = 2;

/// What a house seat sends now: one chip a look, each look seeing the chips before it.
pub fn cover(s: &CrapsState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    let mut state = s.clone();
    let mut actions = Vec::new();
    while seat < state.n && (0..state.spots.len()).any(|i| shut(&state, seat, i).is_none()) {
        let i = choose(&state, seat, rng);
        state.left[seat] -= 1;
        state.on[i][seat] = true;
        actions.push(Action::new(&state.spots[i].id));
    }
    actions
}

fn choose(s: &CrapsState, seat: Seat, rng: &mut Rng) -> usize {
    let ranks = rank(&s.scores).ranks;
    if s.roll >= FROM && ranks[seat] <= PAID {
        if let Some(r) = rival(s, seat) {
            let theirs: Vec<usize> = open(s, seat).filter(|&i| s.on[i][r]).collect();
            if !theirs.is_empty() {
                return theirs[rng.int(theirs.len() as u64) as usize];
            }
        }
    }
    by_value(s, seat, rng)
}

fn open(s: &CrapsState, seat: Seat) -> impl Iterator<Item = usize> + '_ {
    (0..s.spots.len()).filter(move |&i| !s.on[i][seat])
}

/// The seat with the best score among the others ranked at or below this one; the lowest seat of
/// a tie.
fn rival(s: &CrapsState, seat: Seat) -> Option<Seat> {
    let mine = s.scores[seat];
    let mut best: Option<Seat> = None;
    for k in 0..s.n {
        if k == seat || s.scores[k] > mine {
            continue;
        }
        if best.is_none_or(|b| s.scores[k] > s.scores[b]) {
            best = Some(k);
        }
    }
    best
}

/// One chip on the open spot worth most, a tie drawn at random.
fn by_value(s: &CrapsState, seat: Seat, rng: &mut Rng) -> usize {
    // A spot's worth is ways / 36 * (solo if empty) / (1 + others), held as (numerator, denominator).
    let worth = |i: usize| -> (i64, i64) {
        let others = (0..s.n).filter(|&k| k != seat && s.on[i][k]).count() as i64;
        let bonus = if others == 0 { s.o.solo } else { 1 };
        (s.spots[i].ways * bonus, 1 + others)
    };
    let spots: Vec<usize> = open(s, seat).collect();
    let mut top: Vec<usize> = Vec::new();
    for &i in &spots {
        let (n, d) = worth(i);
        match top.first().map(|&t| worth(t)) {
            Some((tn, td)) if n * td < tn * d => {}
            Some((tn, td)) if n * td == tn * d => top.push(i),
            _ => top = vec![i],
        }
    }
    top[rng.int(top.len() as u64) as usize]
}
