//! Seat counts (D-420): each game's batched tables respect its own seat range, and the table
//! layer's snapshot carries each table's seat count.
//!
//! A table's bytes carry its seat count, so a
//! snapshot written before multiway tables existed still decodes: `data/two-seat-snapshot.hex`
//! was written by the table layer as it stood before this change (`feat/chain-upgrade-path`
//! b35ff328ac), and must decode, re-encode to the same bytes and replay its table to the same
//! leaf. Set `WRITE_SNAPSHOT_FIXTURE=1` to print a fresh fixture instead (never needed again
//! unless the byte form changes on purpose, which needs a schema migration).
mod common;
use common::*;
use mine_core::hex;
use mine_table::games::{SKILL_ROULETTE, SKILL_SPRINT};
use mine_table::{Event, Tables};

const FIXTURE: &str = include_str!("data/two-seat-snapshot.hex");

fn two_seat_rules(r: &mut mine_table::Rules) {
    spin(r);
    r.lowest_seats = 2;
}

/// Two users at the lowest tier, seated at one two-seat table, a few blocks into its heat.
fn two_seat_snapshot() -> (Sim, Vec<u8>) {
    let mut sim = Sim::new(2, two_seat_rules);
    sim.block(200, vec![sim.enter(user(0), 0), sim.enter(user(1), 0)]);
    let mut events = Vec::new();
    for _ in 0..6 {
        events.extend(sim.block(200, Vec::new()));
    }
    let (_, keys) = seated(&events).into_iter().next().expect("a two-seat table seats");
    assert_eq!(keys.len(), 2);
    let bytes = sim.tables.encode();
    (sim, bytes)
}

#[test]
fn a_two_seat_snapshot_from_before_multiway_tables_still_decodes() {
    let (sim, bytes) = two_seat_snapshot();
    if std::env::var("WRITE_SNAPSHOT_FIXTURE").is_ok() {
        println!("FIXTURE {}", hex(&bytes));
        return;
    }
    let old = mine_core::parse_hex(FIXTURE.trim()).expect("the fixture is 0x hex");
    let back = Tables::decode(sim.tables.rules.clone(), &old).expect("the old snapshot decodes");
    let tables: Vec<_> = back.tables().collect();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].seats.len(), 2, "the seat count came from the bytes");
    assert_eq!(back.encode(), old, "it encodes back to the same bytes");
    // The same scenario today writes the same bytes: the byte form did not move.
    assert_eq!(bytes, old, "today's table layer writes the old byte form");
    let id = tables[0].id;
    assert_eq!(
        back.table(id).unwrap().leaf(),
        sim.tables.table(id).unwrap().leaf()
    );
}

fn batched_tables(game: mine_kernel::GameId, people: u32) -> (Vec<usize>, usize) {
    let mut sim = Sim::new(people, |_| {});
    let sends = (0..people).map(|i| sim.enter_game(user(i), 1, game)).collect();
    sim.block(200, sends);
    let events = sim.run(150_000);
    let sizes = seated(&events).iter().map(|(_, keys)| keys.len()).collect();
    // The first tick's roll-over: whoever rolls waits for the next tick, and rolls again there.
    let rolled = events
        .iter()
        .find_map(|e| match e {
            Event::Rolled { count, .. } => Some(*count),
            _ => None,
        })
        .unwrap_or(0);
    (sizes, rolled)
}

/// A six-seat RAKE game at a batched tier: a tick of eight makes one table of six, and two roll
/// to the next tick. Before D-420 the tick made a table of eight the game refuses, and all eight
/// rolled until their buy-ins were released.
#[test]
fn a_six_seat_rake_game_at_a_batched_tier_seats_six_and_rolls_the_rest() {
    assert_eq!(mine_table::games::game(SKILL_SPRINT).unwrap().seats, (2, 6));
    let (sizes, rolled) = batched_tables(SKILL_SPRINT, 8);
    assert_eq!((sizes.clone(), rolled), (vec![6], 2), "tables {sizes:?}, rolled {rolled}");
}

/// An eight-seat game is seated as before: eight at one table.
#[test]
fn an_eight_seat_game_at_a_batched_tier_still_seats_eight() {
    assert_eq!(mine_table::games::game(SKILL_ROULETTE).unwrap().seats, (2, 8));
    let (sizes, rolled) = batched_tables(SKILL_ROULETTE, 8);
    assert_eq!(sizes, vec![8]);
    assert_eq!(rolled, 0);
}
