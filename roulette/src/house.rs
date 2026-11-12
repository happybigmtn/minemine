//! The house seats' strategy, in integers, for the chain to play a house seat with (GDD decisions
//! 62 and 64). It is the app's `any-ground` preset (`games/roulette/src/strategies.ts`): the
//! strategy paid most at the house cast in the app's simulation (SIM.md section 4, 42.9% where
//! 37.5% is fair). It waits until the early seats have shown, between 3.0 and 4.5 s into betting,
//! then puts the whole hand on the spots with the fewest other seats, then the fewest chips, as
//! few spots as the cap allows. Only the draws differ from the TypeScript: whole numbers from the
//! seed the chain hands it, where the app draws fractions.
use crate::board::SPOTS;
use crate::game::{RouletteState, Stage};
use mine_core::{Action, Rng, Seat};

/// When a mid strategy acts: 3,000 ms into betting, plus up to this.
const MID_FROM_MS: i64 = 3000;
const MID_JITTER_MS: u64 = 1501;

/// The actions a house seat playing `any-ground` sends `ms_in` into betting.
pub fn any_ground(s: &RouletteState, seat: Seat, ms_in: i64, rng: &mut Rng) -> Vec<Action> {
    let o = &s.o;
    let Some(&hand) = s.hands.get(seat) else {
        return Vec::new();
    };
    if s.stage != Stage::Bet || hand < o.chip || o.chip <= 0 {
        return Vec::new();
    }
    if ms_in < MID_FROM_MS + rng.int(MID_JITTER_MS) as i64 {
        return Vec::new();
    }
    // Fewest other seats first, then fewest chips; a draw settles the rest.
    let mut ranked: Vec<(usize, i64, u32, &str)> = SPOTS
        .iter()
        .map(|sp| {
            let others = s.felt.iter().filter(|r| r.spot == sp.id && r.seat != seat);
            let (count, chips) = others.fold((0, 0), |(n, c), r| (n + 1, c + r.amount));
            (count, chips, rng.next_u32(), sp.id)
        })
        .collect();
    ranked.sort();
    let order: Vec<&str> = ranked.into_iter().map(|(_, _, _, id)| id).collect();
    fill(s, seat, &order)
}

/// The whole hand over these spots in order, a chip an action: equal parts over as few spots as
/// the cap allows, the remainder on the first with room.
fn fill(s: &RouletteState, seat: Seat, order: &[&str]) -> Vec<Action> {
    let o = &s.o;
    let hand = s.hands[seat];
    let room = |id: &str| {
        (o.cap
            - s.felt
                .iter()
                .find(|r| r.seat == seat && r.spot == id)
                .map_or(0, |r| r.amount))
            / o.chip
    };
    let open: Vec<&str> = order.iter().copied().filter(|id| room(id) >= 1).collect();
    let chips = hand / o.chip;
    let parts = ((hand + o.cap - 1) / o.cap)
        .min(chips)
        .min(open.len() as i64)
        .max(1);
    let each = chips / parts;
    let mut bets: Vec<(&str, i64)> = Vec::new();
    let mut left = chips;
    for id in open.iter().take(parts as usize) {
        let n = each.min(room(id)).min(left);
        bets.push((id, n));
        left -= n;
    }
    for id in &open {
        if left <= 0 {
            break;
        }
        let had = bets.iter().position(|(b, _)| b == id);
        let more = left.min(room(id) - had.map_or(0, |i| bets[i].1));
        if more <= 0 {
            continue;
        }
        match had {
            Some(i) => bets[i].1 += more,
            None => bets.push((id, more)),
        }
        left -= more;
    }
    bets.into_iter()
        .flat_map(|(spot, n)| (0..n.max(0)).map(move |_| Action::new(spot)))
        .collect()
}
