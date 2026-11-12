//! The three attacks on a round's randomness that the design review named (`docs/grill/LOG.md`,
//! Q25, Q26 and Q9 with the threat table), each played on the money kernel.
//!
//! 1. **The leader of the opening block chooses a result by leaving a link out** (Q25: "which
//!    view's seed joins the mix").
//! 2. **A seat reads the other seats' openings and then withholds its own** (Q26).
//! 3. **Someone who knows the chain's seed and does not order the blocks computes the result
//!    before it has to act** (Q9: what the delay is for, and where it is not used).
mod common;
use common::*;
use mine_core::Hash;
use mine_table::{
    entropy::{mix, round_seed},
    Delay, Event,
};

/// A table of eight at `tier`, played up to the first opening window, with every seat's bets
/// placed. Seat 0 covers the three dozens.
fn at_first_opening(tier: u8) -> (Sim, u64) {
    let mut sim = Sim::new(8, |_| {});
    let sends = (0..8).map(|i| sim.enter(user(i), tier)).collect();
    sim.block(200, sends);
    let table = loop {
        let tables = seated(&sim.block(200, Vec::new()));
        if let Some(t) = tables.first() {
            break t.0;
        }
    };
    let mut sends = Vec::new();
    for spot in ["dozen-1", "dozen-2", "dozen-3"] {
        sends.push(sim.bet(user(0), table, spot, 200));
    }
    let seats: Vec<_> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.key)
        .collect();
    for (i, key) in seats.iter().enumerate() {
        if *key != user(0) {
            sends.push(sim.bet(*key, table, ["low", "high", "even", "odd"][i % 4], 600));
        }
    }
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    while stage(&sim, table) != "opening" {
        sim.block(200, Vec::new());
    }
    (sim, table)
}

fn stage(sim: &Sim, table: u64) -> String {
    sim.tables
        .table(table)
        .unwrap()
        .summary()
        .get("stage")
        .and_then(|s| s.get("t"))
        .and_then(|t| t.as_str())
        .unwrap()
        .to_string()
}

fn round_seed_event(events: &[Event]) -> Option<(Hash, Vec<Option<Hash>>)> {
    events.iter().find_map(|e| match e {
        Event::RoundSeed { seed, links, .. } => Some((*seed, links.clone())),
        _ => None,
    })
}

/// Close the window with every seat but `left_out` opening, the opening block landing in the view
/// `skip` after the next one. Returns the opening block's view.
fn close_window(sim: &mut Sim, table: u64, left_out: Option<usize>, skip: u64) -> u64 {
    let seats: Vec<_> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.key)
        .collect();
    let sends = seats
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != left_out)
        .map(|(_, k)| sim.open(*k, table, 0))
        .collect();
    sim.block(200, sends);
    while stage(sim, table) == "opening" {
        let view = sim.view + 1 + skip;
        sim.block_at_view(200, view, Vec::new());
    }
    assert_eq!(stage(sim, table), "seed");
    sim.view
}

// ---- 1. The leader of the opening block ----

#[test]
fn the_round_waits_for_the_seed_of_the_view_after_the_opening_block() {
    let (mut sim, table) = at_first_opening(0);
    let opening_view = close_window(&mut sim, table, None, 0);
    // The next block carries the seed of the opening block's own view. That one the opening
    // block's leader could have learned while its block was being voted on, so it is not used.
    let events = sim.block(200, Vec::new());
    assert_eq!(sim.view, opening_view + 1);
    assert!(round_seed_event(&events).is_none());
    // The block after carries the seed of the view after the opening block's.
    let events = sim.block(200, Vec::new());
    let (seed, links) = round_seed_event(&events).expect("the round resolved");
    let t_root = {
        // The actions' root was fixed at the close; read it from a copy of the table before it moved on.
        let (again, table_again) = at_first_opening(0);
        again.tables.table(table_again).unwrap().actions_root()
    };
    assert_eq!(
        seed,
        round_seed(&mix(table, 0, &seed_of(opening_view + 1), &links, &t_root))
    );
}

#[test]
fn a_leader_that_leaves_a_link_out_cannot_know_what_either_choice_gives() {
    // Everything the leader of the opening block can know is fixed here: the bets, the links, and
    // every seed up to its own view. For each of its two choices (include seat 3's link, or drop
    // it) the result still depends on the seed of the next view, which does not exist yet.
    let mut outcomes = Vec::new();
    for left_out in [None, Some(3)] {
        let mut seeds = Vec::new();
        for world in 0..12u8 {
            let (mut sim, table) = at_first_opening(0);
            let opening_view = close_window(&mut sim, table, left_out, 0);
            sim.salt = Some((opening_view + 1, world));
            let events: Vec<Event> = sim.run(600);
            seeds.push(round_seed_event(&events).unwrap().0);
        }
        seeds.sort();
        seeds.dedup();
        assert_eq!(
            seeds.len(),
            12,
            "a different seed of the next view gives a different round"
        );
        outcomes.push(seeds);
    }
    assert!(outcomes[0].iter().all(|s| !outcomes[1].contains(s)));
}

#[test]
fn skipping_the_view_after_the_opening_block_does_not_change_the_round() {
    // A leader and its friends can make a view come to nothing. The round's seed is the seed of a
    // numbered view, which is one fixed signature whether that view made a block or not, so
    // throwing the view away buys no second draw.
    let result = |skip_after: u64| {
        let (mut sim, table) = at_first_opening(0);
        let opening_view = close_window(&mut sim, table, None, 0);
        let view = opening_view + 1 + skip_after;
        let mut events = sim.block_at_view(200, view, Vec::new());
        events.extend(sim.run(600));
        round_seed_event(&events).unwrap().0
    };
    assert_eq!(result(0), result(1));
    assert_eq!(result(0), result(4));
}

#[test]
fn if_the_opening_block_lands_in_a_later_view_the_target_moves_with_it() {
    let (mut a, table_a) = at_first_opening(0);
    let (mut b, table_b) = at_first_opening(0);
    let view_a = close_window(&mut a, table_a, None, 0);
    let view_b = close_window(&mut b, table_b, None, 2);
    assert!(view_b > view_a);
    let seed_a = round_seed_event(&a.run(600)).unwrap().0;
    let seed_b = round_seed_event(&b.run(600)).unwrap().0;
    assert_ne!(seed_a, seed_b);
}

#[test]
fn a_dropped_link_is_on_the_chain_for_the_seat_to_see() {
    let (mut sim, table) = at_first_opening(0);
    close_window(&mut sim, table, Some(3), 0);
    assert!(sim.events.iter().any(
        |e| matches!(e, Event::Missed { table: t, round: 0, seat: 3, misses: 1 } if *t == table)
    ));
    assert_eq!(sim.tables.stats.missed, 1);
    assert_eq!(sim.tables.table(table).unwrap().seats[3].misses, 1);
}

// ---- 2. A seat that withholds after reading the others' openings ----

#[test]
fn a_seat_that_withholds_is_left_with_the_worst_the_round_allows_in_every_world() {
    // Seat 0 covers the three dozens. In each of forty worlds (forty seeds for the view after the
    // opening block) it either opens or withholds. Withholding changes the spin, and the seat
    // cannot know how. Whatever the spin, the round then gives it nothing.
    let mut would_have_won = 0;
    let mut spins_changed = 0;
    for world in 0..40u8 {
        let mut gains = Vec::new();
        let mut seeds = Vec::new();
        for withhold in [false, true] {
            let (mut sim, table) = at_first_opening(0);
            let seat = sim.tables.table(table).unwrap().seat_of(&user(0)).unwrap();
            let opening_view = close_window(&mut sim, table, withhold.then_some(seat), 0);
            sim.salt = Some((opening_view + 1, world));
            let mut events = sim.run(600);
            seeds.push(round_seed_event(&events).unwrap().0);
            // To the start of the second round, where the first is complete.
            while sim
                .tables
                .table(table)
                .unwrap()
                .summary()
                .get("round")
                .and_then(|r| r.as_int())
                == Some(0)
            {
                events.extend(sim.block(200, Vec::new()));
            }
            gains.push(sim.tables.table(table).unwrap().adjusted()[seat]);
        }
        assert_eq!(
            gains[1], 0,
            "world {world}: a withheld opening scores the worst the round allows"
        );
        assert!(gains[0] >= gains[1]);
        would_have_won += usize::from(gains[0] > 0);
        spins_changed += usize::from(seeds[0] != seeds[1]);
    }
    assert_eq!(
        spins_changed, 40,
        "withholding always changes the round's value"
    );
    assert!(
        would_have_won >= 30,
        "the three dozens win on 36 pockets of 38: {would_have_won} of 40"
    );
}

#[test]
fn the_other_seats_openings_tell_a_seat_nothing_about_the_result() {
    // What seat 0 can read during the window: every other link, the bets, and every seed so far.
    // Hold all of that fixed and vary only the seed of the view after the opening block: the
    // spin differs. So nothing the seat can read fixes the result of opening or of withholding.
    let mut by_choice = Vec::new();
    for withhold in [false, true] {
        let mut seen = Vec::new();
        for world in 0..10u8 {
            let (mut sim, table) = at_first_opening(0);
            let seat = sim.tables.table(table).unwrap().seat_of(&user(0)).unwrap();
            let opening_view = close_window(&mut sim, table, withhold.then_some(seat), 0);
            sim.salt = Some((opening_view + 1, world));
            seen.push(round_seed_event(&sim.run(600)).unwrap().0);
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 10);
        by_choice.push(seen);
    }
}

// ---- 3. Someone who knows the chain's seed ----

#[test]
fn at_a_delay_tier_the_round_s_value_is_not_its_seed() {
    // A thief of shares knows every seed in advance. At the tiers of 100 and 1,000 MINE the value
    // it can compute from the seed, the links and the bets is only the delay's input.
    let (mut sim, table) = at_first_opening(2);
    assert!(sim.tables.table(table).unwrap().delay);
    let actions_root = sim.tables.table(table).unwrap().actions_root();
    assert!(
        sim.tables.delays_wanted().is_empty(),
        "there is nothing to compute while the window is open"
    );
    let opening_view = close_window(&mut sim, table, None, 0);
    assert!(
        sim.tables.delays_wanted().is_empty(),
        "nor before the seed of the next view is on the chain"
    );
    sim.run(400);
    let (_, round, input) = sim.tables.delays_wanted()[0];
    let links: Vec<Option<Hash>> = (0..8)
        .map(|seat| {
            let key = sim.tables.table(table).unwrap().seats[seat].key;
            mine_table::link_at(&secret(&key, 0), 0)
        })
        .collect();
    assert_eq!(
        input,
        mix(table, 0, &seed_of(opening_view + 1), &links, &actions_root)
    );
    // The heat does not move until the delay's answer is on the chain, however long that takes.
    assert!(round_seed_event(&sim.run(5_000)).is_none());
    let answer = DELAY.eval(&input);
    let events = sim.block(200, vec![Send::Delay(table, round, answer.clone())]);
    let (seed, _) = round_seed_event(&events).unwrap();
    assert_eq!(seed, round_seed(&answer.value));
    assert_ne!(seed, round_seed(&input));
}

#[test]
fn the_delay_s_input_changes_with_any_one_link_so_it_cannot_be_started_before_the_last_link_is_public(
) {
    // To decide whether to open, a seat that knows the chain's seed would have to finish the
    // delay for both of its choices before the window closes. It cannot start either until every
    // other seat's link is public, and the delay is longer than the window.
    let mut inputs = Vec::new();
    for left_out in [None, Some(1), Some(5)] {
        let (mut sim, table) = at_first_opening(2);
        close_window(&mut sim, table, left_out, 0);
        sim.run(400);
        inputs.push(sim.tables.delays_wanted()[0].2);
    }
    assert_ne!(inputs[0], inputs[1]);
    assert_ne!(inputs[0], inputs[2]);
    assert_ne!(inputs[1], inputs[2]);
    let rules = mine_table::Rules::settled(mine_kernel::MINE);
    // The design's figures: a delay of 3.0 s inside a wheel of 4.25 s, against a window of 0.75 s.
    assert!(rules.tiers[2].delay && rules.tiers[3].delay);
    assert!(!rules.tiers[0].delay && !rules.tiers[1].delay);
    assert!(rules.tiers[2].timing.show_ms - rules.tiers[0].timing.show_ms > rules.window_ms);
}

#[test]
fn at_the_two_lower_tiers_whoever_knows_the_seed_can_compute_the_round_once_the_links_are_public() {
    // The design says so and accepts it where the pool is 8 or 80 MINE (GDD 10.5, "Why the delay
    // only at the higher tiers"). This test states the limit of the claim, so that nobody reads
    // more into the lower tiers than is there.
    let (mut sim, table) = at_first_opening(1);
    assert!(!sim.tables.table(table).unwrap().delay);
    let actions_root = sim.tables.table(table).unwrap().actions_root();
    let opening_view = close_window(&mut sim, table, None, 0);
    let (seed, links) = round_seed_event(&sim.run(600)).unwrap();
    assert_eq!(
        seed,
        round_seed(&mix(
            table,
            0,
            &seed_of(opening_view + 1),
            &links,
            &actions_root
        ))
    );
}
