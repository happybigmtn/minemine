//! Ranking and the split of the pool. Ties share the places they span: two seats tied for second
//! each take half of second plus third. A game may break ties with a key per seat.
use crate::api::{GameModule, Scheme, Seat};
use crate::hash::{keccak256, word_i64, word_u128, Hash};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranking {
    /// Each seat's place, 1 first. Tied seats hold the same place and the next place is skipped.
    pub ranks: Vec<usize>,
    /// Seats grouped by place, best first. A group of more than one seat is a tie.
    pub places: Vec<Vec<Seat>>,
}

pub fn rank(scores: &[i64]) -> Ranking {
    rank_by(scores, None)
}

/// Rank with a game's tie-break (`GameModule::tiebreak`): among seats level on score the higher
/// key ranks first, and only seats level on both share a place. A seat the keys do not reach has
/// key 0.
pub fn rank_by(scores: &[i64], tiebreak: Option<&[i64]>) -> Ranking {
    let key = |seat: Seat| tiebreak.and_then(|t| t.get(seat).copied()).unwrap_or(0);
    let mut order: Vec<Seat> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| {
        scores[b]
            .cmp(&scores[a])
            .then(key(b).cmp(&key(a)))
            .then(a.cmp(&b))
    });
    let mut ranks = vec![0; scores.len()];
    let mut places: Vec<Vec<Seat>> = Vec::new();
    for (i, &seat) in order.iter().enumerate() {
        match places.last_mut() {
            Some(group) if scores[group[0]] == scores[seat] && key(group[0]) == key(seat) => {
                ranks[seat] = ranks[group[0]];
                group.push(seat);
            }
            _ => {
                places.push(vec![seat]);
                ranks[seat] = i + 1;
            }
        }
    }
    Ranking { ranks, places }
}

/// Each seat's share of the pool as an exact fraction of basis points: (the summed basis points
/// of the places its group spans, the size of the group).
pub fn payout_shares(places: &[Vec<Seat>], payout_bps: &[u32]) -> Vec<(u32, u32)> {
    let seats = places.iter().map(Vec::len).sum();
    let mut shares = vec![(0, 1); seats];
    let mut place = 0;
    for group in places {
        let bps: u32 = (0..group.len())
            .map(|i| payout_bps.get(place + i).copied().unwrap_or(0))
            .sum();
        for &seat in group {
            shares[seat] = (bps, group.len() as u32);
        }
        place += group.len();
    }
    shares
}

/// Each seat's payout from a pool, rounded down. The dust a tie leaves stays in the pool.
pub fn payouts(places: &[Vec<Seat>], payout_bps: &[u32], pool: u128) -> Vec<u128> {
    payout_shares(places, payout_bps)
        .into_iter()
        .map(|(bps, n)| pool * bps as u128 / 10_000 / n as u128)
        .collect()
}

/// How many places pay anything.
pub fn paid_places(payout_bps: &[u32]) -> usize {
    payout_bps.iter().rposition(|&b| b > 0).map_or(0, |i| i + 1)
}

/// keccak256 of a game's own scores as 32-byte two's complement words.
pub fn scores_hash(scores: &[i64]) -> Hash {
    let mut data = Vec::with_capacity(scores.len() * 32);
    for &s in scores {
        data.extend_from_slice(&word_i64(s));
    }
    keccak256(&data)
}

/// The framework's split for 1, 2 and 3 paid places.
pub fn place_split(places: u8) -> Option<&'static [u32]> {
    match places {
        1 => Some(&[10_000]),
        2 => Some(&[6_500, 3_500]),
        3 => Some(&[5_000, 3_000, 2_000]),
        _ => None,
    }
}

/// How many places a table of `seats` pays when the game does not say.
pub fn default_places(seats: usize) -> u8 {
    if seats >= 6 {
        3
    } else if seats >= 4 {
        2
    } else {
        1
    }
}

pub fn default_payout(seats: usize) -> Vec<u32> {
    place_split(default_places(seats))
        .unwrap_or(&[10_000])
        .to_vec()
}

/// The split a game is played for at `seats`: its own count of paid places, or the default.
pub fn payout_for<G: GameModule>(game: &G, seats: usize) -> Result<Vec<u32>, String> {
    let Some(places) = game.paid(seats) else {
        return Ok(default_payout(seats));
    };
    match place_split(places) {
        Some(split) if places as usize <= seats => Ok(split.to_vec()),
        _ => Err(format!(
            "{} pays {} places at {} seats; a game pays 1, 2 or 3 and no more than its seats",
            game.id(),
            places,
            seats
        )),
    }
}

/// The hall took scores as uint64, and settlement keeps that bound.
pub const MAX_SETTLE_SCORE: u128 = u64::MAX as u128;

/// A game's scores as settlement takes them: unsigned, higher is better. A split by place lifts
/// every score so the lowest is 0 when one is negative. `ByScore` counts a negative score as 0.
pub fn settle_scores(scores: &[i64], scheme: Option<Scheme>) -> Vec<u128> {
    let by_score = scheme == Some(Scheme::ByScore);
    let low = scores.iter().copied().min().unwrap_or(0).min(0);
    let lift = if by_score { 0 } else { -(low as i128) };
    scores
        .iter()
        .map(|&s| {
            if s < 0 && by_score {
                0
            } else {
                (s as i128 + lift) as u128
            }
        })
        .collect()
}

/// What the seats sign on the EVM platform: keccak256 of a 32-byte word per score.
pub fn settle_scores_hash(scores: &[u128]) -> Result<Hash, String> {
    let mut data = Vec::with_capacity(scores.len() * 32);
    for &s in scores {
        if s > MAX_SETTLE_SCORE {
            return Err(format!("a settlement score is from 0 to 2^64 - 1, got {s}"));
        }
        data.extend_from_slice(&word_u128(s));
    }
    Ok(keccak256(&data))
}
