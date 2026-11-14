//! What a house seat plays at each skill table, and what is played for a seat that sealed a
//! choice and never revealed it. Whole numbers only; every draw is from the generator the table
//! layer hands in, which is seeded only after the sealing has closed (`chain/table`, `house_draw`).
//!
//! **The house strategies are the chain's own.** Each is the table's three-line rule of thumb
//! (`app/games/*/src/strategies.ts`, `thumb`) with a random move now and then, so that seven house
//! seats do not all play one thing and nothing public names a house seat's move. They are not
//! held to the TypeScript, whose house seats use a sampling calculator in floats.
use crate::kit::{back_with, kit_plays, landing, must_spend, part_of, Kit, Part};
use crate::{craps, dragon_tiger, roulette};
use mine_core::{rank_by, Action, Rng, Seat};

fn finish(k: &Kit) -> bool {
    matches!(part_of(k.shape, k.round), Part::Finish | Part::Tie)
}

/// Sparks that land on every seat as the next round starts: none after the last or in the tie.
fn next_landing(k: &Kit) -> i64 {
    if k.tie.is_some() {
        0
    } else {
        landing(k.shape, k.round + 1)
    }
}

/// The rule of thumb's spend: what would fall off the cap, or everything in the finish.
fn thumb_sparks(k: &Kit, seat: Seat) -> i64 {
    let held = k.held[seat];
    if finish(k) {
        held
    } else {
        must_spend(held, next_landing(k), k.cap)
    }
}

fn any<T: Copy>(items: &[T], rng: &mut Rng) -> Option<T> {
    (!items.is_empty()).then(|| items[rng.int(items.len() as u64) as usize])
}

/// Roulette's house seat. One time in ten any lantern on any spot with any of its sparks; else the
/// rule of thumb: before the finish the smallest lantern on a half, with only the sparks that
/// would fall off; in the finish the biggest with every spark, on a third when out of the paid
/// places and a half otherwise. Which half or third is drawn.
pub fn roulette(s: &roulette::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != roulette::Stage::Bet || seat >= s.seats || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    let worths = roulette::playable(s, seat);
    let (Some(&low), Some(&high)) = (worths.first(), worths.last()) else {
        return Vec::new();
    };
    let held = s.kit.held[seat];
    let place = |spot: &roulette::Spot, worth: i64, sparks: i64| {
        back_with(Action::new(spot.id).with_int("worth", worth), sparks)
    };
    if rng.int(10) == 0 {
        let spot = roulette::SPOTS[rng.int(roulette::SPOTS.len() as u64) as usize];
        let worth = any(&worths, rng).unwrap_or(low);
        return place(&spot, worth, rng.int(held.max(0) as u64 + 1) as i64);
    }
    let halves: Vec<roulette::Spot> = roulette::SPOTS
        .iter()
        .copied()
        .filter(|sp| sp.half)
        .collect();
    let thirds: Vec<roulette::Spot> = roulette::SPOTS
        .iter()
        .copied()
        .filter(|sp| !sp.half)
        .collect();
    if !finish(&s.kit) {
        let spot = any(&halves, rng).unwrap_or(roulette::SPOTS[0]);
        return place(&spot, low, thumb_sparks(&s.kit, seat));
    }
    let above = s.scores.iter().filter(|&&c| c > s.scores[seat]).count();
    let out_of_paid = above >= roulette::paid_of(s.seats);
    let spot = any(if out_of_paid { &thirds } else { &halves }, rng).unwrap_or(roulette::SPOTS[0]);
    place(&spot, high, held)
}

/// Dragon Tiger's house seat. One time in sixteen any card on either side with any of its sparks;
/// else the rule of thumb: the 7 and 8 kept for the finish and any other card drawn before it, a
/// coin for the side, no spark let fall off and every spark spent in the finish.
pub fn dragon_tiger(s: &dragon_tiger::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    use dragon_tiger::{play_key, Side, Stage};
    if s.stage != Stage::Pick || seat >= s.n || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    let hand = dragon_tiger::hand_of(s, seat);
    let Some(&top) = hand.last() else {
        return Vec::new();
    };
    let held = s.kit.held[seat];
    let slip = rng.int(16) == 0;
    let side = if rng.int(2) == 0 {
        Side::Dragon
    } else {
        Side::Tiger
    };
    if slip {
        let card = any(&hand, rng).unwrap_or(top);
        return back_with(
            Action::new(&play_key(card, side)),
            rng.int(held.max(0) as u64 + 1) as i64,
        );
    }
    let small: Vec<i64> = hand.iter().copied().filter(|&c| c < 7).collect();
    let card = if finish(&s.kit) {
        top
    } else {
        any(&small, rng).unwrap_or(top)
    };
    back_with(
        Action::new(&play_key(card, side)),
        thumb_sparks(&s.kit, seat),
    )
}

/// Craps' house seat. One time in five any of the 22 choices with any of its sparks; else the
/// rule of thumb: of Pass, Don't Pass and No 4, 5, 9 and 10, the one fewest seats took last round
/// (level, any of them); in the last round, out of a paid place, the least taken of Yes 4, 5, 9
/// and 10 instead. No spark let fall off; every spark spent in the finish.
pub fn craps(s: &craps::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != craps::Stage::Bet || seat >= s.n || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    let held = s.kit.held[seat];
    if rng.int(5) == 0 {
        let all = craps::choices();
        let c = all[rng.int(all.len() as u64) as usize];
        return back_with(Action::new(&c.id()), rng.int(held.max(0) as u64 + 1) as i64);
    }
    let taken = |id: &str| {
        s.kit
            .last
            .iter()
            .filter(|c| c.as_deref() == Some(id))
            .count()
    };
    let rank = rank_by(&s.scores, Some(&s.kit.order)).ranks[seat];
    let behind = rank > craps::paid_of(s.n) as usize;
    let last_round = s.kit.tie.is_none() && i64::from(s.round) == s.o.rounds - 1;
    let ids: &[&str] = if last_round && behind {
        &["y4", "y5", "y9", "y10"]
    } else {
        &["pass", "dont", "n4", "n5", "n9", "n10"]
    };
    let low = ids.iter().map(|id| taken(id)).min().unwrap_or(0);
    let fewest: Vec<&str> = ids.iter().copied().filter(|id| taken(id) == low).collect();
    let id = any(&fewest, rng).unwrap_or("pass");
    back_with(Action::new(id), thumb_sparks(&s.kit, seat))
}

/// What is played for a Roulette seat that sealed a choice and did not reveal it: its largest
/// lantern, with no spark, on a spot drawn. The seat scores nothing for the round whatever
/// happens (the table layer's missed-opening rule); without this it would also keep the lantern
/// it had sealed, and a seat could seal its 8, read the others' reveals and stay silent.
pub fn roulette_withheld(s: &roulette::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != roulette::Stage::Bet || seat >= s.seats || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    let Some(&high) = roulette::playable(s, seat).last() else {
        return Vec::new();
    };
    let spot = roulette::SPOTS[rng.int(roulette::SPOTS.len() as u64) as usize];
    vec![Action::new(spot.id).with_int("worth", high)]
}

/// What is played for a Dragon Tiger seat that sealed and did not reveal: its highest card, with
/// no spark, on a side drawn. The game's own idle move would burn its lowest.
pub fn dragon_tiger_withheld(s: &dragon_tiger::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    use dragon_tiger::{play_key, Side, Stage};
    if s.stage != Stage::Pick || seat >= s.n || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    let Some(&top) = dragon_tiger::hand_of(s, seat).last() else {
        return Vec::new();
    };
    let side = if rng.int(2) == 0 {
        Side::Dragon
    } else {
        Side::Tiger
    };
    vec![Action::new(&play_key(top, side))]
}

/// Hold the Line's house seat: a depth from 2 to 5, each as likely (the house preset of
/// `app/games/hold-the-line/src/strategies.ts`). The bank bots are the crowd, so their mix is
/// public and plain: it never rides to the always-lit level 1 or the rarely-lit bottom.
pub fn hold_the_line(s: &crate::hold_the_line::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    use crate::hold_the_line::{ride_to, Stage};
    if s.stage != Stage::Pick || seat >= s.n || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    vec![ride_to((2 + rng.int(4) as i64).min(s.o.levels))]
}
