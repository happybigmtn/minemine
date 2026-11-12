//! The house seats' play: since `lane/fair`, [`house`], the app's `cover` with its worths drawn;
//! until then `cover` itself, the app's preset the best-response loop in
//! `docs/games/reference/craps/SIM.md` settles on most and the one paid most in its mixed field
//! (39.2%). Until the fifth
//! roll, or while outside the paid places, `cover` puts a chip where a chip is worth most to it as
//! the table stands: a spot's rolls out of 36, times the solo bonus when nobody else is on it,
//! shared with the seats that are. From the fifth roll, while in the paid places, it stands where
//! the best seat at or below it stands, so whatever that seat wins is split.
//!
//! On the chain a house seat moves once, at the close (`docs/build/GAMES.md`, "A house seat's move
//! is drawn after the close"), so the app's waits are moot: it sees every chip placed. Integer
//! only: worths are compared as fractions, the drawn spread is a whole number of thousandths, and
//! a tie is broken by a draw among the tied spots, where the app draws a fraction.
use crate::{shut, CrapsState};
use mine_core::{rank, Action, Rng, Seat};

/// The roll, counted from 0, from which `cover` shadows a rival.
pub const FROM: i64 = 4;
/// The paid places it plays for: the game's two.
pub const PAID: usize = 2;

/// The house seats' play since `lane/fair`: `cover` with its worths drawn. Until the fifth roll,
/// or while outside the paid places, each chip goes where a chip is worth most, each spot's worth
/// drawn from 850 to 1,150 thousandths of itself (the spread the app's `value` draws with); from
/// the fifth roll, in the paid places, it stands where the best seat at or below it stands. Plain
/// `cover` answered a seat's chip the same way every time it moved at the close, so a seat that
/// knew it could place its chip where the answer left it best off; drawn worths leave it the odds
/// and not the answer, and the house stays as strong (`docs/build/GAMES.md`, section 7, which also
/// has the settled table's mix, measured and not taken: it is weaker). It is the chain's own
/// strategy, pinned by this crate's tests, not by the TypeScript.
pub fn house(s: &CrapsState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    place(s, seat, rng, |state, seat, rng| {
        shadow(state, seat, rng).unwrap_or_else(|| drawn_value(state, seat, rng))
    })
}

/// Every chip a seat has left, one a look, each look seeing the chips before it.
fn place(
    s: &CrapsState,
    seat: Seat,
    rng: &mut Rng,
    choose: impl Fn(&CrapsState, Seat, &mut Rng) -> usize,
) -> Vec<Action> {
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

/// A spot's worth, ways / 36 times the solo bonus when nobody else is on it, shared with the
/// seats that are, times a draw from 850 to 1,150 thousandths; the best taken.
fn drawn_value(s: &CrapsState, seat: Seat, rng: &mut Rng) -> usize {
    let mut best: Option<(usize, i64, i64)> = None;
    for i in open(s, seat) {
        let others = (0..s.n).filter(|&k| k != seat && s.on[i][k]).count() as i64;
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

/// From the roll [`FROM`], in the paid places: a spot of the best seat at or below this one.
fn shadow(s: &CrapsState, seat: Seat, rng: &mut Rng) -> Option<usize> {
    let ranks = rank(&s.scores).ranks;
    if s.roll >= FROM && ranks[seat] <= PAID {
        let r = rival(s, seat)?;
        let theirs: Vec<usize> = open(s, seat).filter(|&i| s.on[i][r]).collect();
        if !theirs.is_empty() {
            return Some(theirs[rng.int(theirs.len() as u64) as usize]);
        }
    }
    None
}

/// The app's `cover` preset, the house's play until `lane/fair`: what a
/// seat playing it sends now, one chip a look, each look seeing the chips before it.
pub fn cover(s: &CrapsState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    place(s, seat, rng, |state, seat, rng| {
        shadow(state, seat, rng).unwrap_or_else(|| by_value(state, seat, rng))
    })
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
