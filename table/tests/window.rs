//! The opening window (GDD section 5 and 10.5) against views nobody led.
//!
//! The window was 0.75 s on the table's clock and nothing else. A view whose leader is dead
//! makes no block and lasts the leader's timeout, a second; the table's clock moves with the
//! next block. So when betting closed in a block that came after such a view, the clock was
//! already past the window's end in the very block that closed betting: no seat had seen the
//! close, none could have opened, and all eight were given the worst the round allows. On the
//! devnet that happened in 5 of 10 runs with one validator down (DEVNET.md, fault 4).
//!
//! The rule now: the window ends at the first block that is at or past 0.75 s on the table's
//! clock after betting closed AND is at least the third block after the close block. Each test
//! here fails on the clock alone.
mod common;

use common::*;
use mine_core::{keccak256, Action};
use mine_table::games::SKILL_DRAGON_TIGER;
use mine_table::{seal_and_reveal, Event, PlayCall};

/// A chain with one table of eight ordinary seats at the lowest tier.
fn one_table() -> (Sim, u64) {
    let mut sim = Sim::new(8, spin);
    let sends = (0..8).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    let events = sim.block(200, Vec::new());
    let table = seated(&events)[0].0;
    (sim, table)
}

fn stage(sim: &Sim, table: u64) -> String {
    sim.tables
        .table(table)
        .expect("the heat is in play")
        .summary()
        .get("stage")
        .and_then(|s| s.get("t"))
        .and_then(|t| t.as_str())
        .unwrap()
        .to_string()
}

/// How many 200 ms blocks after seating bring the table to the close of round `round`'s
/// betting, with every seat opening every earlier round.
fn blocks_to_close(round: u32) -> usize {
    let (mut sim, table) = one_table();
    let mut blocks = 0;
    let mut opened = 0;
    loop {
        if stage(&sim, table) == "opening" {
            if opened == round {
                return blocks;
            }
            let sends = (0..8).map(|i| sim.open(user(i), table, opened)).collect();
            sim.block(200, sends);
            opened += 1;
        } else {
            sim.block(200, Vec::new());
        }
        blocks += 1;
    }
}

/// A table one block short of the close of round 0's betting.
fn before_the_close() -> (Sim, u64) {
    let n = blocks_to_close(0);
    let (mut sim, table) = one_table();
    for _ in 0..n - 1 {
        sim.block(200, Vec::new());
    }
    assert_eq!(stage(&sim, table), "play");
    (sim, table)
}

fn missed(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Missed { .. }))
        .count()
}

#[test]
fn a_view_nobody_led_just_before_betting_closes_does_not_take_the_window_from_the_seats() {
    let (mut sim, table) = before_the_close();
    // The next view's leader is dead: no block for its second, then the view after it makes
    // one, 1.2 s after the last. Betting closes in it, and by the table's clock the 0.75 s
    // are already over.
    let view = sim.view + 2;
    let events = sim.block_at_view(1_200, view, Vec::new());
    assert_eq!(
        missed(&events),
        0,
        "nobody could have opened yet, so nobody missed"
    );
    assert_eq!(stage(&sim, table), "opening", "the window is open");

    // The seats see the close block and send their links; they are in the block after next.
    let events = sim.block(200, Vec::new());
    assert_eq!(missed(&events), 0);
    let sends = (0..8).map(|i| sim.open(user(i), table, 0)).collect();
    let events = sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    assert_eq!(missed(&events), 0);
    assert_eq!(
        stage(&sim, table),
        "opening",
        "two blocks after the close block"
    );

    // The third block after the close block is the opening block: the window ends with it.
    let events = sim.block(200, Vec::new());
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "seed");
    assert_eq!(sim.tables.stats.opened, 8);
    assert_eq!(sim.tables.stats.missed, 0);
}

#[test]
fn a_view_nobody_led_inside_the_window_leaves_the_blocks_after_it_to_open_in() {
    let (mut sim, table) = before_the_close();
    sim.block(200, Vec::new());
    assert_eq!(stage(&sim, table), "opening");
    // The view after the close block has no leader. The block after it is past the window on
    // the clock and is only the first block after the close block.
    let view = sim.view + 2;
    let events = sim.block_at_view(1_200, view, Vec::new());
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "opening");
    // A link in the opening block itself still counts.
    sim.block(200, Vec::new());
    let sends = (0..8).map(|i| sim.open(user(i), table, 0)).collect();
    let events = sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "seed");
}

#[test]
fn two_dead_leaders_in_a_row_at_the_close_still_leave_three_blocks() {
    let (mut sim, table) = before_the_close();
    // Two of five down, next to each other in the rotation: two views with no block.
    let view = sim.view + 3;
    let events = sim.block_at_view(2_200, view, Vec::new());
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "opening");
    sim.block(200, Vec::new());
    // And again inside the window: the count is of blocks, so a view with none cannot use it up.
    let view = sim.view + 3;
    let sends = (0..8).map(|i| sim.open(user(i), table, 0)).collect();
    let events = sim.block_at_view(2_200, view, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "opening");
    sim.block(200, Vec::new());
    assert_eq!(stage(&sim, table), "seed");
    assert_eq!(sim.tables.stats.missed, 0);
}

#[test]
fn the_window_ends_at_the_same_block_whether_a_seat_opens_early_late_or_never() {
    // What ends the window is the chain's: its height and the table's clock. Nothing a seat
    // sends or holds back moves it, so a seat cannot keep it open to see more before deciding.
    let ends_after = |plan: fn(u32, u64) -> bool, dead_leader: bool| {
        let (mut sim, table) = before_the_close();
        if dead_leader {
            let view = sim.view + 2;
            sim.block_at_view(1_200, view, Vec::new());
        } else {
            sim.block(200, Vec::new());
        }
        let mut blocks = 0u64;
        while stage(&sim, table) == "opening" {
            let sends = (0..8)
                .filter(|seat| plan(*seat, blocks))
                .map(|seat| sim.open(user(seat), table, 0))
                .collect();
            sim.block(200, sends);
            blocks += 1;
        }
        (blocks, sim.tables.stats.missed)
    };
    for dead_leader in [false, true] {
        let all_at_once = ends_after(|_, block| block == 0, dead_leader);
        let one_waits = ends_after(
            |seat, block| block == if seat == 7 { 2 } else { 0 },
            dead_leader,
        );
        let one_never = ends_after(|seat, block| seat != 7 && block == 0, dead_leader);
        assert_eq!(all_at_once.0, one_waits.0);
        assert_eq!(all_at_once.0, one_never.0);
        assert_eq!((all_at_once.1, one_waits.1, one_never.1), (0, 0, 1));
    }
    // A link that comes after the opening block is refused, as before.
    let (mut sim, table) = before_the_close();
    let view = sim.view + 2;
    sim.block_at_view(1_200, view, Vec::new());
    sim.run(600);
    assert_eq!(stage(&sim, table), "seed");
    let late = sim.open(user(0), table, 0);
    sim.block(200, vec![late]);
    assert_eq!(sim.results[0], Err("table/closed".to_string()));
}

#[test]
fn with_every_block_on_time_the_window_is_the_clocks_as_before() {
    let (mut sim, table) = before_the_close();
    sim.block(200, Vec::new());
    assert_eq!(stage(&sim, table), "opening");
    // 750 ms at 200 ms a block: the blocks at +200, +400 and +600 are inside the window and
    // the block at +800 is the opening block. That is four blocks, more than the three the
    // rule asks for, so the clock decides.
    sim.run(600);
    assert_eq!(stage(&sim, table), "opening");
    let sends = (0..8).map(|i| sim.open(user(i), table, 0)).collect();
    let events = sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()));
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "seed");
}

#[test]
fn a_heat_with_a_dead_leader_at_every_close_still_runs_eighty_four_seconds_on_the_tables_clock() {
    // The wheel is started from the window's end on the table's clock, 0.75 s after the
    // close, however many blocks the window waited for: the wait hides inside the show phase
    // that was already there (GDD section 5, rules of timing).
    let (mut sim, table) = one_table();
    let start = sim.tables.clock;
    let mut round = 0;
    let mut events = Vec::new();
    for _ in 0..2_000 {
        if sim.tables.table(table).is_none() {
            break;
        }
        // Find the block before a close by looking one block ahead on a copy.
        let closes_next = {
            let mut ahead = sim.tables.clone();
            let mut items = Vec::new();
            let mut out = Vec::new();
            let ctx = mine_table::Ctx {
                height: sim.kernel.height + 1,
                time_ms: sim.time_ms + 200,
                next: mine_table::SeedId {
                    term: 0,
                    view: sim.view + 2,
                },
                seeds: &sim.seeds,
            };
            ahead.begin(&sim.kernel, &ctx, &mut items, &mut out);
            stage(&sim, table) == "play"
                && ahead
                    .table(table)
                    .is_some_and(|t| matches!(t.stage, mine_table::Stage::Opening { .. }))
        };
        if closes_next {
            let view = sim.view + 2;
            events.extend(sim.block_at_view(1_200, view, Vec::new()));
            assert_eq!(stage(&sim, table), "opening");
            events.extend(sim.block(200, Vec::new()));
            let sends = (0..8).map(|i| sim.open(user(i), table, round)).collect();
            events.extend(sim.block(200, sends));
            assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
            round += 1;
        } else {
            events.extend(sim.block(200, Vec::new()));
        }
    }
    assert_eq!(round, 6, "every round's close came after a view nobody led");
    assert!(settled(&events, table).is_some(), "the heat settled");
    assert_eq!(missed(&events), 0);
    let ran = sim.tables.clock - start;
    assert!(
        (84_000..84_000 + 1_000).contains(&ran),
        "the heat ran {ran} ms on the table's clock"
    );
}

/// A table of eight ordinary seats at Dragon Tiger, whose plays are sealed. Every seat seals a
/// play in the first block of round 0's act phase. Returns the reveals, in seat order.
fn sealed_table() -> (Sim, u64, Vec<Send>) {
    sealed_table_with(|_| {})
}

/// [`sealed_table`] under rules changed by `rules`.
fn sealed_table_with(rules: impl FnOnce(&mut mine_table::Rules)) -> (Sim, u64, Vec<Send>) {
    let mut sim = Sim::new(8, rules);
    let sends = (0..8)
        .map(|i| sim.enter_game(user(i), 0, SKILL_DRAGON_TIGER))
        .collect();
    sim.block(200, sends);
    let table = seated(&sim.block(200, Vec::new()))[0].0;
    let mut seals = Vec::new();
    let mut reveals = Vec::new();
    for seat in 0..8 {
        let key = sim.tables.table(table).unwrap().seats[seat].key;
        let salt = keccak256(&[seat as u8]);
        let (seal, reveal) = seal_and_reveal(table, 0, seat, &salt, &[Action::new("d1")]);
        for (list, action) in [(&mut seals, seal), (&mut reveals, reveal)] {
            sim.seq += 1;
            list.push(Send::Play(
                key,
                PlayCall::Act {
                    table,
                    seq: sim.seq,
                    action: action.to_json().canonical(),
                },
            ));
        }
    }
    sim.block(200, seals);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    (sim, table, reveals)
}

/// A sealed table one block short of the end of round 0's sealing.
fn before_the_sealing_closes() -> (Sim, u64, Vec<Send>) {
    let (mut sim, table, _) = sealed_table();
    let mut blocks = 0;
    while stage(&sim, table) == "play" {
        sim.block(200, Vec::new());
        blocks += 1;
    }
    assert_eq!(stage(&sim, table), "reveal");
    let (mut sim, table, reveals) = sealed_table();
    for _ in 0..blocks - 1 {
        sim.block(200, Vec::new());
    }
    assert_eq!(stage(&sim, table), "play");
    (sim, table, reveals)
}

#[test]
fn a_view_nobody_led_just_before_a_sealed_phase_closes_does_not_take_the_reveal_from_the_seats() {
    let (mut sim, table, reveals) = before_the_sealing_closes();
    // The next leader is dead. The block that closes the sealing comes 1.2 s after the last,
    // and by the table's clock the reveal window's 0.75 s are already over in it.
    let view = sim.view + 2;
    let events = sim.block_at_view(1_200, view, Vec::new());
    assert_eq!(
        missed(&events),
        0,
        "nobody could have revealed yet, so nobody withheld"
    );
    assert_eq!(stage(&sim, table), "reveal", "the window is open");
    // The seats see that block and reveal; their reveals are in the block after next.
    sim.block(200, Vec::new());
    let events = sim.block(200, reveals);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "reveal", "two blocks after the close");
    // The third block after the block that closed the sealing ends the window.
    let events = sim.block(200, Vec::new());
    assert_eq!(missed(&events), 0);
    assert_eq!(stage(&sim, table), "revealed");
    // Every call is handed to the engine, and the round's opening window follows.
    while stage(&sim, table) == "revealed" {
        sim.block(200, Vec::new());
    }
    assert_eq!(stage(&sim, table), "opening");
    assert_eq!(sim.tables.stats.missed, 0);
}

#[test]
fn a_seal_that_is_not_revealed_in_the_three_blocks_is_still_withheld() {
    let (mut sim, table, mut reveals) = before_the_sealing_closes();
    let view = sim.view + 2;
    sim.block_at_view(1_200, view, Vec::new());
    // Seat 7 keeps its reveal back; the others reveal in the last block of the window.
    let late = reveals.pop().unwrap();
    sim.block(200, Vec::new());
    sim.block(200, Vec::new());
    let events = sim.block(200, reveals);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    assert_eq!(stage(&sim, table), "revealed");
    assert!(matches!(
        events.iter().find(|e| matches!(e, Event::Missed { .. })),
        Some(Event::Missed { seat: 7, .. })
    ));
    assert_eq!(missed(&events), 1);
    // After the window nothing is taken.
    sim.block(200, vec![late]);
    assert_eq!(sim.results[0], Err("table/closed".to_string()));
}

#[test]
fn with_every_block_on_time_the_reveal_window_is_the_clocks_as_before() {
    let (mut sim, table, _) = before_the_sealing_closes();
    sim.block(200, Vec::new());
    assert_eq!(stage(&sim, table), "reveal");
    let mut blocks = 0;
    while stage(&sim, table) == "reveal" {
        sim.block(200, Vec::new());
        blocks += 1;
    }
    // 0.75 s after the phase's end is the fourth 200 ms block after the block that closed it at
    // the latest, and the third at the earliest: the block count never binds.
    assert!((3..=4).contains(&blocks), "{blocks}");
}

/// A sealed table under a window of `window_ms`, at the block that closes round 0's sealing,
/// with the table's clock at that block. The seals are in; the reveals are returned.
fn at_the_sealing_close(window_ms: i64) -> (Sim, u64, Vec<Send>, u64) {
    let (mut sim, table, reveals) = sealed_table_with(|r| r.window_ms = window_ms);
    while stage(&sim, table) == "play" {
        sim.block(200, Vec::new());
    }
    assert_eq!(stage(&sim, table), "reveal");
    let closed_at = sim.time_ms;
    (sim, table, reveals, closed_at)
}

/// Reveal every seal in the first block at or after `after_ms` from the close, and say how many
/// reveals the chain took and how many seats it counted as withholding.
fn reveal_at(window_ms: i64, after_ms: u64) -> (usize, usize) {
    let (mut sim, table, reveals, closed_at) = at_the_sealing_close(window_ms);
    let mut missed_seats = 0;
    while sim.time_ms + 200 < closed_at + after_ms {
        missed_seats += missed(&sim.block(200, Vec::new()));
    }
    let events = sim.block(200, reveals);
    missed_seats += missed(&events);
    let taken = sim.results.iter().filter(|r| r.is_ok()).count();
    while stage(&sim, table) == "reveal" {
        missed_seats += missed(&sim.block(200, Vec::new()));
    }
    (taken, missed_seats)
}

#[test]
fn a_network_with_a_window_of_1500_ms_holds_a_reveal_at_1200_and_refuses_one_at_1700() {
    // The window is a rule of the network (`--window-ms`, `Local::window_ms`): here 1.5 s.
    assert_eq!(
        reveal_at(1_500, 1_200),
        (8, 0),
        "every reveal 1.2 s after the close is taken"
    );
    assert_eq!(
        reveal_at(1_500, 1_700),
        (0, 8),
        "1.7 s after the close the window is over"
    );
    // Under the settled rules' 0.75 s, the same reveal at 1.2 s is too late.
    assert_eq!(reveal_at(750, 1_200), (0, 8));
    // Each round of a sealed game waits the longer window: the reveal stage lasts it.
    let blocks = |window_ms| {
        let (mut sim, table, _, _) = at_the_sealing_close(window_ms);
        let mut n = 0;
        while stage(&sim, table) == "reveal" {
            sim.block(200, Vec::new());
            n += 1;
        }
        n
    };
    assert!((7..=8).contains(&blocks(1_500)), "{}", blocks(1_500));
}
