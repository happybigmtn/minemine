//! The house seats' play. Since `lane/fair` each house seat draws, every roll, one play of the
//! table where the best-response loop in `docs/games/reference/craps/SIM.md` stops (four `cover`,
//! two `value`, one `shark`, one `sixes`). Until then it played `cover` alone: the app's preset
//! that loop settles on most and the one paid most in its mixed field (39.2%). Until the fifth
//! roll, or while outside the paid places, `cover` puts a chip where a chip is worth most to it as
//! the table stands: a spot's rolls out of 36, times the solo bonus when nobody else is on it,
//! shared with the seats that are. From the fifth roll, while in the paid places, it stands where
//! the best seat at or below it stands, so whatever that seat wins is split.
//!
//! On the chain a house seat moves once, at the close (`docs/build/GAMES.md`, "A house seat's move
//! is drawn after the close"), so the app's waits are moot: it sees every chip placed. Integer
//! only: worths are compared as fractions, `value`'s spread is a whole number of thousandths, and
//! a tie is broken by a draw among the tied spots, where the app draws a fraction.
use crate::{shut, CrapsState};
use mine_core::{rank, Action, Rng, Seat};

/// The roll, counted from 0, from which `cover` shadows a rival.
pub const FROM: i64 = 4;
/// The paid places it plays for: the game's two.
pub const PAID: usize = 2;

/// The settled table of `docs/games/reference/craps/SIM.md` (best response stops at four `cover`,
/// two `value`, one `shark` and one `sixes`): the weights a house seat draws its play from.
pub const MIX: [(Play, u64); 4] = [
    (Play::Cover, 4),
    (Play::Value, 2),
    (Play::Shark, 1),
    (Play::Sixes, 1),
];

/// One of the plays of the settled table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    /// [`cover`].
    Cover,
    /// The spot worth most to it, each worth drawn up to 15% either way (the app's `mix` 0.15).
    Value,
    /// Late and first, it stands where the best seat below it stands; with no spot left to be
    /// alone on, where the leader stands; else as `Value`.
    Shark,
    /// The first open spot of 6, 8, 5 and 9, then any at random.
    Sixes,
}

/// The house seats' play since `lane/fair`: each roll each house seat draws one play of the
/// settled table ([`MIX`]) from the chain's seed, on its own, and plays it with every chip it has.
/// `cover` alone answered whatever a seat did the same way every time, so a seat that knew it
/// could place its chip where the house's answer left it best off; a draw over the settled
/// table's plays leaves it the odds and not the answer (`docs/build/GAMES.md`, section 7). It is
/// the chain's own strategy, pinned by this crate's tests, not by the TypeScript.
pub fn house(s: &CrapsState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    let play = draw(rng);
    playing(s, seat, play, rng)
}

/// One play of [`MIX`], by its weight.
pub fn draw(rng: &mut Rng) -> Play {
    let total: u64 = MIX.iter().map(|(_, w)| w).sum();
    let mut at = rng.int(total);
    for (p, w) in MIX {
        if at < w {
            return p;
        }
        at -= w;
    }
    Play::Cover
}

/// What a house seat playing `play` sends now: one chip a look, each look seeing the chips before
/// it.
pub fn playing(s: &CrapsState, seat: Seat, play: Play, rng: &mut Rng) -> Vec<Action> {
    let mut state = s.clone();
    let mut actions = Vec::new();
    while seat < state.n && (0..state.spots.len()).any(|i| shut(&state, seat, i).is_none()) {
        let i = match play {
            Play::Cover => choose(&state, seat, rng),
            Play::Value => noisy_value(&state, seat, rng),
            Play::Shark => shark(&state, seat, rng),
            Play::Sixes => sixes(&state, seat, rng),
        };
        state.left[seat] -= 1;
        state.on[i][seat] = true;
        actions.push(Action::new(&state.spots[i].id));
    }
    actions
}

/// The roll, counted from 0, from which `shark` shadows.
pub const SHARK_FROM: i64 = 5;

fn others_on(s: &CrapsState, seat: Seat, i: usize) -> usize {
    (0..s.n).filter(|&k| k != seat && s.on[i][k]).count()
}

/// A spot's worth, ways / 36 times the solo bonus when nobody else is on it, shared with the
/// seats that are, times a draw from 850 to 1,150 thousandths; the best taken.
fn noisy_value(s: &CrapsState, seat: Seat, rng: &mut Rng) -> usize {
    let mut best: Option<(usize, i64, i64)> = None;
    for i in open(s, seat) {
        let others = others_on(s, seat, i) as i64;
        let bonus = if others == 0 { s.o.solo } else { 1 };
        let (n, d) = (
            s.spots[i].ways * bonus * (850 + rng.int(301) as i64),
            1 + others,
        );
        if best.is_none_or(|(_, bn, bd)| n * bd > bn * d) {
            best = Some((i, n, d));
        }
    }
    best.map_or(0, |(i, _, _)| i)
}

fn shark(s: &CrapsState, seat: Seat, rng: &mut Rng) -> usize {
    let ranks = rank(&s.scores).ranks;
    let late = s.roll >= SHARK_FROM;
    let copy = |r: Option<Seat>, rng: &mut Rng| -> Option<usize> {
        let theirs: Vec<usize> = open(s, seat)
            .filter(|&i| r.is_some_and(|r| s.on[i][r]))
            .collect();
        (!theirs.is_empty()).then(|| theirs[rng.int(theirs.len() as u64) as usize])
    };
    if late && ranks[seat] == 1 {
        if let Some(i) = copy(rival(s, seat), rng) {
            return i;
        }
        return noisy_value(s, seat, rng);
    }
    if open(s, seat).all(|i| others_on(s, seat, i) > 0) {
        let leader = (0..s.n)
            .filter(|&k| k != seat)
            .max_by_key(|&k| (s.scores[k], std::cmp::Reverse(k)));
        if let Some(i) = copy(leader, rng) {
            return i;
        }
    }
    noisy_value(s, seat, rng)
}

fn sixes(s: &CrapsState, seat: Seat, rng: &mut Rng) -> usize {
    for total in [6, 8, 5, 9] {
        if let Some(i) = open(s, seat).find(|&i| s.spots[i].totals.contains(&total)) {
            return i;
        }
    }
    let spots: Vec<usize> = open(s, seat).collect();
    spots[rng.int(spots.len() as u64) as usize]
}

/// The app's `cover` preset, the house's play until `lane/fair` and one play of [`MIX`]: what a
/// seat playing it sends now, one chip a look, each look seeing the chips before it.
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
