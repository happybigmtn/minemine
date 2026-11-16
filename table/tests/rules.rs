//! One test for every rule of the table layer and every refusal, each run on the money kernel.
mod common;
use common::*;
use mine_core::keccak256;
use mine_kernel::{
    AccountId, BlockInputs, Effect, GameId, Item, Lobby, Payee, RuleAccount, TableId, TableInput,
    TxBody, MINE,
};
use mine_table::{games::testgame::BREAKS, link_at, Delay, Event, PlayCall};

fn lobby(tier: u8) -> Lobby {
    Lobby { tier, room: 0 }
}

/// A chain with one table of eight ordinary seats at the lowest tier.
fn one_table(tier_rules: impl FnOnce(&mut mine_table::Rules)) -> (Sim, u64) {
    let mut sim = Sim::new(8, |r| {
        spin(r);
        tier_rules(r)
    });
    let sends = (0..8).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    let events = sim.block(200, Vec::new());
    let table = seated(&events)[0].0;
    (sim, table)
}

/// Run empty blocks until the table is at `stage` ("acting" for a phase that takes actions).
/// False if the heat ended first.
fn until_stage(sim: &mut Sim, table: u64, stage: &str) -> bool {
    for _ in 0..200 {
        let Some(t) = sim.tables.table(table) else {
            return false;
        };
        let summary = t.summary();
        let now = summary
            .get("stage")
            .and_then(|s| s.get("t"))
            .and_then(|t| t.as_str())
            .unwrap()
            .to_string();
        let acting = summary.get("acting").and_then(|a| a.as_bool()).unwrap();
        if now == stage || (stage == "acting" && acting) {
            return true;
        }
        sim.block(200, Vec::new());
    }
    panic!("the table never reached {stage}");
}

// ---- The lowest tier ----

#[test]
fn seven_ordinary_seats_wait_and_the_eighth_starts_the_heat() {
    let mut sim = Sim::new(8, spin);
    let sends = (0..7).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    assert!(seated(&sim.run(2_000)).is_empty());
    let send = sim.enter(user(7), 0);
    sim.block(200, vec![send]);
    let tables = seated(&sim.block(200, Vec::new()));
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].1.len(), 8);
}

#[test]
fn a_seat_with_bound_mine_starts_at_once_with_the_project_bots() {
    let mut sim = Sim::new(8, spin);
    // Seven bots keep a table waiting. A newcomer is granted bound MINE and taps Play.
    let sends = (0..7).map(|i| sim.enter(bot(i), 0)).collect();
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    let newcomer = id(5_000);
    sim.block(
        200,
        vec![Send::Kernel(
            faucet_operator(),
            TxBody::FaucetGrant {
                to: newcomer,
                daily: false,
            },
        )],
    );
    assert_eq!(sim.kernel.accounts[&newcomer].bound, 20 * MINE);
    let send = sim.enter(newcomer, 0);
    sim.block(200, vec![send]);
    let entered_at = sim.tables.clock;
    let tables = seated(&sim.block(200, Vec::new()));
    assert_eq!(tables.len(), 1, "seated in the block after the buy-in");
    assert_eq!(sim.tables.clock - entered_at, 200);
    assert_eq!(tables[0].1.len(), 8);
    assert_eq!(
        tables[0]
            .1
            .iter()
            .filter(|k| (0..7).any(|i| bot(i) == **k))
            .count(),
        7
    );
    assert!(tables[0].1.contains(&newcomer));
}

#[test]
fn a_table_kept_waiting_by_house_seats_sits_only_beside_a_grants_bound_mine() {
    // Decisions 62 and 64 let house seats sit beside anyone, up to the largest minimum a game
    // keeps. More than that is a table kept waiting for a newcomer, and the kernel seats one
    // only at the lowest tier beside buy-ins of a grant's bound MINE (invariant 6).
    let mut sim = Sim::new(8, spin);
    let mut sends: Vec<Send> = (0..7).map(|i| sim.enter(bot(i), 0)).collect();
    sends.push(sim.enter(user(0), 0));
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    // The table layer does not ask for it.
    assert!(seated(&sim.run(3_000)).is_empty());
    // And the kernel refuses it to anyone who does: seven house seats beside ordinary MINE.
    let lobby = lobby(0);
    let most = sim.kernel.params.house_seats_most as u32;
    let open = |house: u32| {
        let mut seats: Vec<AccountId> = (0..house).map(bot).collect();
        seats.push(user(0));
        Item::Table(TableInput::Open {
            table: TableId(sim.kernel.next_table),
            game: mine_table::games::SKILL_ROULETTE,
            lobby,
            seats,
            refundable: true,
        })
    };
    let inputs = |item| BlockInputs {
        height: sim.kernel.height + 1,
        time_ms: sim.time_ms + 200,
        beacon: None,
        seed: [0; 32],
        items: vec![item],
    };
    let (_, effects) = mine_kernel::apply(&sim.kernel, &inputs(open(most + 1)));
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: mine_kernel::Refusal::BadSeats,
                ..
            }
        )),
        "{effects:?}"
    );
    // As many house seats as the largest minimum sit beside ordinary MINE.
    let (after, effects) = mine_kernel::apply(&sim.kernel, &inputs(open(most)));
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "{effects:?}"
    );
    assert_eq!(
        after.tables.values().next().unwrap().seats.len(),
        most as usize + 1
    );
}

#[test]
fn a_house_seat_buys_in_at_any_public_tier_and_never_in_a_private_room() {
    // Decision 62: every staked public table keeps house seats, so a bot key may enter the
    // public lobby of a batched tier. It is paid from the bot pool, inside the day's budget.
    let mut sim = Sim::new(8, spin);
    let pool = sim.kernel.rule_balance(RuleAccount::Bots);
    let send = sim.enter(bot(8), 1);
    sim.block(200, vec![send]);
    assert_eq!(sim.results[0], Ok(()));
    let hold = sim.kernel.holds[&(lobby(1), bot(8))];
    assert_eq!((hold.payee, hold.amount), (Payee::Bots, 10 * MINE));
    assert_eq!(sim.kernel.rule_balance(RuleAccount::Bots), pool - 10 * MINE);
    // A private room is not a public table: no house seat sits there.
    let room = Lobby { tier: 1, room: 7 };
    sim.block(200, vec![Send::Enter(bot(9), room, commit_of(&bot(9), 0))]);
    assert_eq!(sim.results[0], Err("BotsOut".to_string()));
    // Past the day's budget the kernel refuses the buy-in, at any tier.
    let budget = sim.kernel.params.bots_daily_budget;
    let top = sim.kernel.params.tiers.len() as u8 - 1;
    let buy_in = sim.kernel.buy_in(top).unwrap();
    let mut spent = sim.kernel.budgets.bots_spent - sim.kernel.budgets.bots_back;
    let mut n = 0;
    while spent + buy_in <= budget && sim.kernel.rule_balance(RuleAccount::Bots) >= buy_in {
        let send = sim.enter(bot(n), top);
        sim.block(200, vec![send]);
        assert_eq!(sim.results[0], Ok(()), "inside the budget");
        spent += buy_in;
        n += 1;
    }
    let send = sim.enter(bot(n), top);
    sim.block(200, vec![send]);
    assert_eq!(sim.results[0], Err("BotsOut".to_string()));
}

#[test]
fn a_buy_in_that_waits_three_minutes_at_the_lowest_tier_is_released_in_full() {
    let mut sim = Sim::new(8, spin);
    let held = sim.mine_of(&user(0));
    let send = sim.enter(user(0), 0);
    sim.block(200, vec![send]);
    assert_eq!(sim.mine_of(&user(0)), held - MINE);
    let events = sim.run(179_000);
    assert!(!events.iter().any(|e| matches!(e, Event::Released { .. })));
    let events = sim.run(1_400);
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Released { key, .. } if *key == user(0))));
    assert_eq!(sim.mine_of(&user(0)), held);
    assert!(sim.kernel.holds.is_empty());
    assert!(
        sim.tables.lobby(&lobby(0)).is_none(),
        "an empty lobby is dropped from the state"
    );
}

#[test]
fn a_waiting_bot_is_not_released() {
    let mut sim = Sim::new(8, spin);
    let send = sim.enter(bot(0), 0);
    sim.block(200, vec![send]);
    sim.run(200_000);
    assert_eq!(sim.kernel.holds.len(), 1);
}

#[test]
fn a_seat_that_leaves_is_no_longer_an_entrant() {
    let mut sim = Sim::new(8, spin);
    let sends = (0..7).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    sim.block(
        200,
        vec![Send::Kernel(user(3), TxBody::Leave { lobby: lobby(0) })],
    );
    let send = sim.enter(user(7), 0);
    sim.block(200, vec![send]);
    assert!(
        seated(&sim.run(1_000)).is_empty(),
        "seven are left, not eight"
    );
    assert_eq!(sim.tables.lobby(&lobby(0)).unwrap().entrants.len(), 7);
}

// ---- Batched tiers ----

#[test]
fn a_batched_tier_seats_on_the_tick_and_not_before() {
    let mut sim = Sim::new(8, spin);
    let sends = (0..8).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    let wait = sim.tables.next_tick_at(1).unwrap() - sim.tables.clock;
    assert!(wait > 0 && wait <= 60_000);
    let events = sim.run(wait as u64 - 200);
    assert!(
        seated(&events).is_empty(),
        "nothing is seated before the tick"
    );
    let events = sim.run(1_000);
    let ticks: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e, Event::Tick { .. }))
        .collect();
    assert_eq!(ticks.len(), 1);
    assert!(matches!(
        ticks[0],
        Event::Tick {
            tier: 1,
            entrants: 8,
            ..
        }
    ));
    let tables = seated(&events);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].1.len(), 8);
}

#[test]
fn a_tick_is_shuffled_by_the_seed_of_the_view_after_the_block_that_froze_it() {
    // Two chains identical but for which view the tick's block landed in seat differently,
    // and neither seats before that later view's seed is on the chain.
    let tables_for = |skip: u64| {
        let mut sim = Sim::new(16, spin);
        let sends = (0..16).map(|i| sim.enter(user(i), 1)).collect();
        sim.block(200, sends);
        let wait = (sim.tables.next_tick_at(1).unwrap() - sim.tables.clock) as u64;
        sim.run(wait - 200);
        let view = sim.view + 1 + skip;
        let tick = sim.block_at_view(200, view, Vec::new());
        assert!(tick.iter().any(|e| matches!(e, Event::Tick { .. })));
        assert!(seated(&tick).is_empty());
        // The next block carries the seed of the tick's own view, not of the one after.
        assert!(seated(&sim.block(200, Vec::new())).is_empty());
        seated(&sim.block(200, Vec::new()))
    };
    let a = tables_for(0);
    let b = tables_for(1);
    assert_eq!(a.len(), 2);
    assert_ne!(
        a.iter().map(|t| t.1.clone()).collect::<Vec<_>>(),
        b.iter().map(|t| t.1.clone()).collect::<Vec<_>>()
    );
}

#[test]
fn fewer_than_six_roll_and_after_three_ticks_the_buy_in_is_released() {
    let mut sim = Sim::new(8, spin);
    let held: Vec<u128> = (0..5).map(|i| sim.mine_of(&user(i))).collect();
    let sends = (0..5).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    let events = sim.run(125_000);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Rolled { count: 5, .. }))
            .count(),
        2
    );
    assert!(!events.iter().any(|e| matches!(e, Event::Released { .. })));
    assert_eq!(sim.kernel.holds.len(), 5);
    let events = sim.run(60_000);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Released { .. }))
            .count(),
        5
    );
    assert!(sim.kernel.holds.is_empty());
    for i in 0..5 {
        assert_eq!(sim.mine_of(&user(i)), held[i as usize]);
    }
}

#[test]
fn an_entrant_who_arrives_after_the_tick_froze_waits_for_the_next() {
    let mut sim = Sim::new(9, spin);
    let sends = (0..8).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    let wait = (sim.tables.next_tick_at(1).unwrap() - sim.tables.clock) as u64;
    sim.run(wait - 200);
    let late = sim.enter(user(8), 1);
    let events = sim.block(200, vec![late]);
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Tick { entrants: 8, .. })));
    let tables = seated(&sim.run(600));
    assert_eq!(tables.len(), 1);
    assert!(!tables[0].1.contains(&user(8)));
    assert_eq!(sim.tables.lobby(&lobby(1)).unwrap().entrants.len(), 1);
}

#[test]
fn sixteen_entrants_are_split_into_two_bands_by_rating() {
    // Play one heat at the tier of 10 so that ratings differ, then seat sixteen.
    let mut sim = Sim::new(16, spin);
    let sends = (0..8).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    let tables = seated(&sim.run(61_000));
    let table = tables[0].0;
    let seats = tables[0].1.clone();
    let all = sim.play_out(
        table,
        |_, seat| (seat < 3).then_some(("dozen-1", 3)),
        |_, _| true,
    );
    let (_, _, split) = settled(&all, table).unwrap();
    for (key, paid) in seats.iter().zip(&split) {
        let expected = (*paid as i128 - 10 * MINE as i128) / MINE as i128;
        assert_eq!(sim.tables.rating(key) as i128, expected);
    }
    let winners: Vec<AccountId> = seats
        .iter()
        .zip(&split)
        .filter(|(_, p)| **p > 0)
        .map(|(k, _)| *k)
        .collect();
    let losers: Vec<AccountId> = seats
        .iter()
        .zip(&split)
        .filter(|(_, p)| **p == 0)
        .map(|(k, _)| *k)
        .collect();
    assert!(!winners.is_empty() && losers.len() >= 5);
    let sends = (0..16).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    let tables = seated(&sim.run(61_000));
    assert_eq!(tables.len(), 2);
    // Every loser of the first heat is rated below every account that has not played, so the
    // lower band holds them all, and no table mixes the bands.
    let low = tables.iter().find(|t| t.1.contains(&losers[0])).unwrap();
    for loser in &losers {
        assert!(low.1.contains(loser));
    }
    for winner in &winners {
        assert!(!low.1.contains(winner));
    }
}

// ---- A heat ----

#[test]
fn a_heat_at_a_delay_tier_runs_ninety_one_and_a_half_seconds_and_waits_for_the_delay() {
    let mut sim = Sim::new(8, spin);
    let sends = (0..8).map(|i| sim.enter(user(i), 2)).collect();
    sim.block(200, sends);
    let events = sim.run(121_000);
    let table = seated(&events)[0].0;
    assert!(sim.tables.table(table).unwrap().delay);
    let start = events
        .iter()
        .position(|e| matches!(e, Event::Seated { .. }))
        .unwrap();
    let _ = start;
    let begun = sim.tables.clock;
    let all = sim.play_out(
        table,
        |_, seat| Some((["dozen-1", "dozen-2"][seat % 2], 2)),
        |_, _| true,
    );
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, Event::DelayWanted { .. }))
            .count(),
        6
    );
    let (_, _, split) = settled(&all, table).unwrap();
    assert_eq!(split.iter().sum::<u128>(), 800 * MINE * 98 / 100);
    // The heat was already running when `begun` was read: allow for the blocks since the tick.
    let length = sim.tables.clock - begun;
    assert!(
        (90_000..=92_000).contains(&length),
        "the heat took about {length} ms from when it was first seen"
    );
}

#[test]
fn a_round_at_a_delay_tier_refuses_a_wrong_answer_and_an_answer_nobody_asked_for() {
    let mut sim = Sim::new(8, spin);
    let sends = (0..8).map(|i| sim.enter(user(i), 2)).collect();
    sim.block(200, sends);
    let table = seated(&sim.run(121_000))[0].0;
    let x = keccak256(b"x");
    sim.block(200, vec![Send::Delay(table, 0, DELAY.eval(&x))]);
    assert_eq!(
        sim.results[0],
        Err("table/bad-delay".to_string()),
        "no round waits for a delay yet"
    );
    until_stage(&mut sim, table, "opening");
    let sends = (0..8).map(|i| sim.open(user(i), table, 0)).collect();
    sim.block(200, sends);
    until_stage(&mut sim, table, "delay");
    let (_, round, input) = sim.tables.delays_wanted()[0];
    let mut wrong = DELAY.eval(&input);
    wrong.value[5] ^= 1;
    sim.block(
        200,
        vec![
            Send::Delay(table, round, wrong),
            Send::Delay(table, round + 1, DELAY.eval(&input)),
            Send::Delay(table + 9, round, DELAY.eval(&input)),
        ],
    );
    assert_eq!(
        sim.results,
        vec![
            Err("table/bad-delay".to_string()),
            Err("table/bad-delay".to_string()),
            Err("table/no-such-table".to_string())
        ]
    );
    let events = sim.block(200, vec![Send::Delay(table, round, DELAY.eval(&input))]);
    assert_eq!(sim.results[0], Ok(()));
    assert!(events.iter().any(|e| matches!(e, Event::RoundSeed { .. })));
    // The first valid answer is used: a second is refused.
    sim.block(200, vec![Send::Delay(table, round, DELAY.eval(&input))]);
    assert_eq!(sim.results[0], Err("table/bad-delay".to_string()));
}

#[test]
fn a_stalled_chain_pauses_the_heat_and_a_gap_of_more_than_an_hour_returns_every_buy_in() {
    let (mut sim, table) = one_table(|_| {});
    let held: Vec<u128> = (0..8).map(|i| sim.mine_of(&user(i))).collect();
    let clock = sim.tables.clock;
    // Thirty seconds without a block: the table's clock moves one second, no more.
    sim.block(30_000, Vec::new());
    assert_eq!(sim.tables.clock - clock, 1_000);
    assert!(sim.tables.table(table).is_some());
    // More than an hour: the kernel returns the pool (invariant 6) and the table is dropped.
    let events = sim.block(HOUR + 1, Vec::new());
    let events: Vec<Event> = events
        .into_iter()
        .chain(sim.block(200, Vec::new()))
        .collect();
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Returned { table: t } if *t == table)));
    assert!(sim.tables.table(table).is_none());
    for i in 0..8 {
        assert_eq!(sim.mine_of(&user(i)), held[i as usize] + MINE);
    }
}

// ---- Refusals of play ----

#[test]
fn an_action_is_refused_for_no_table_no_seat_a_stale_sequence_a_bad_form_and_by_the_game() {
    let (mut sim, table) = one_table(|_| {});
    let a = sim.bet(user(0), table + 5, "low");
    let b = sim.bet(id(77_777), table, "low");
    sim.block(200, vec![a, b]);
    assert_eq!(
        sim.results,
        vec![
            Err("table/no-such-table".to_string()),
            Err("table/not-seated".to_string())
        ]
    );
    let good = sim.bet(user(0), table, "low");
    sim.block(200, vec![good]);
    assert_eq!(sim.results[0], Ok(()));
    // The same sequence number again, and a lower one.
    let seq = sim.seq;
    let again = PlayCall::Act {
        table,
        seq,
        action: r#"{"type":"low"}"#.into(),
    };
    sim.block(
        200,
        vec![
            Send::Play(user(0), again.clone()),
            Send::Play(
                user(0),
                PlayCall::Act {
                    table,
                    seq: seq - 1,
                    action: String::new(),
                },
            ),
        ],
    );
    assert_eq!(
        sim.results,
        vec![
            Err("table/stale-sequence".to_string()),
            Err("table/stale-sequence".to_string())
        ]
    );
    sim.block(
        200,
        vec![Send::Play(
            user(0),
            PlayCall::Act {
                table,
                seq: seq + 10,
                action: "not json".into(),
            },
        )],
    );
    assert_eq!(sim.results[0], Err("table/bad-action".to_string()));
    sim.seq += 20;
    // With the chip on 1-18 above, a third more is a fourth on one spot: over the cap of three.
    let chips: Vec<Send> = (0..3).map(|_| sim.bet(user(0), table, "low")).collect();
    let nowhere = sim.bet(user(0), table, "nowhere");
    sim.block(200, chips.into_iter().chain([nowhere]).collect());
    assert_eq!(
        sim.results,
        vec![
            Ok(()),
            Ok(()),
            Err("table/game-refused".to_string()),
            Err("table/game-refused".to_string())
        ]
    );
}

#[test]
fn an_action_after_betting_closed_is_refused() {
    let (mut sim, table) = one_table(|_| {});
    until_stage(&mut sim, table, "opening");
    let late = sim.bet(user(0), table, "low");
    sim.block(200, vec![late]);
    assert_eq!(sim.results[0], Err("table/closed".to_string()));
}

#[test]
fn a_link_is_refused_before_the_close_for_another_round_twice_from_another_chain_and_after_the_window(
) {
    let (mut sim, table) = one_table(|_| {});
    let early = sim.open(user(0), table, 0);
    sim.block(200, vec![early]);
    assert_eq!(
        sim.results[0],
        Err("table/closed".to_string()),
        "betting has not closed"
    );
    until_stage(&mut sim, table, "opening");
    let wrong_round = sim.open(user(0), table, 1);
    let other_chain = Send::Play(
        user(1),
        PlayCall::Open {
            table,
            round: 0,
            link: link_at(&secret(&user(2), 0), 0).unwrap(),
        },
    );
    let good = sim.open(user(0), table, 0);
    let twice = sim.open(user(0), table, 0);
    let outsider = sim.open(id(77_777), table, 0);
    sim.block(200, vec![wrong_round, other_chain, good, twice, outsider]);
    assert_eq!(
        sim.results,
        vec![
            Err("table/wrong-round".to_string()),
            Err("table/link-not-of-the-chain".to_string()),
            Ok(()),
            Err("table/already-opened".to_string()),
            Err("table/not-seated".to_string()),
        ]
    );
    until_stage(&mut sim, table, "seed");
    let late = sim.open(user(3), table, 0);
    sim.block(200, vec![late]);
    assert_eq!(
        sim.results[0],
        Err("table/closed".to_string()),
        "the window is over"
    );
}

#[test]
fn a_link_sent_in_the_opening_block_itself_still_counts() {
    let (mut sim, table) = one_table(|_| {});
    until_stage(&mut sim, table, "opening");
    // The window is 750 ms: blocks at +200, +400, +600 are inside it and the block at +800 is the
    // opening block, the last that can hold a link.
    sim.run(600);
    let sends = (0..8).map(|i| sim.open(user(i), table, 0)).collect();
    let events = sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()));
    assert!(!events.iter().any(|e| matches!(e, Event::Missed { .. })));
    assert_eq!(sim.tables.stats.opened, 8);
}

// ---- A missed opening ----

#[test]
fn a_missed_opening_scores_the_worst_the_round_allows_and_two_put_the_seat_idle() {
    let (mut sim, table) = one_table(|_| {});
    // Seat 0 covers the three dozens every round, so it wins on every number but the zeros, and
    // it never opens.
    let mut events = Vec::new();
    let mut idle_seen = false;
    for round in 0..6u32 {
        until_stage(&mut sim, table, "acting");
        let mut sends = Vec::new();
        for spot in ["dozen-1", "dozen-2", "dozen-3"] {
            sends.push(sim.bet(user(0), table, spot));
        }
        sends.push(sim.bet(user(1), table, "low"));
        events.extend(sim.block(200, sends));
        if round >= 2 {
            assert!(
                sim.results[..3]
                    .iter()
                    .all(|r| *r == Err("table/seat-idle".to_string())),
                "{:?}",
                sim.results
            );
            idle_seen = true;
        } else {
            assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
        }
        until_stage(&mut sim, table, "opening");
        let sends = (1..8).map(|i| sim.open(user(i), table, round)).collect();
        events.extend(sim.block(200, sends));
        if round >= 2 {
            let idle = sim.open(user(0), table, round);
            events.extend(sim.block(200, vec![idle]));
            assert_eq!(sim.results[0], Err("table/seat-idle".to_string()));
        }
        until_stage(&mut sim, table, "seed");
    }
    assert!(idle_seen);
    sim.run(20_000);
    let _ = events;
    let events = sim.events.clone();
    let (scores, penalties, split) = settled(&events, table).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Missed { seat: 0, .. }))
            .count(),
        6
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Missed {
            seat: 0,
            misses: 2,
            ..
        }
    )));
    // What the board paid seat 0 in the rounds it did not open is taken back in full: it is left
    // with the worst a round allows, which in Roulette is nothing.
    assert!(scores[0] > 0, "the bets did win: {scores:?}");
    assert_eq!(penalties[0], scores[0]);
    assert_eq!(split[0], 0);
    assert!(penalties[1..].iter().all(|p| *p == 0));
    assert_eq!(sim.tables.stats.missed, 6);
}

// ---- A fault (invariant 8) ----

fn breaks_table(break_in_round: Option<u32>) -> (Sim, Vec<Event>, Vec<u128>) {
    let mut sim = Sim::new(8, |r| r.tiers[0].rotation = vec![BREAKS]);
    let held: Vec<u128> = (0..8).map(|i| sim.mine_of(&user(i))).collect();
    let sends = (0..8).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    let table = seated(&sim.block(200, Vec::new()))[0].0;
    let mut events = Vec::new();
    for round in 0..4u32 {
        if !until_stage(&mut sim, table, "acting") {
            break;
        }
        let mut sends = Vec::new();
        // Seats 0, 1 and 2 tap in every round; the rest never do.
        for i in 0..3 {
            sim.seq += 1;
            sends.push(Send::Play(
                user(i),
                PlayCall::Act {
                    table,
                    seq: sim.seq,
                    action: r#"{"type":"tap"}"#.into(),
                },
            ));
        }
        if break_in_round == Some(round) {
            sim.seq += 1;
            sends.push(Send::Play(
                user(7),
                PlayCall::Act {
                    table,
                    seq: sim.seq,
                    action: r#"{"type":"break"}"#.into(),
                },
            ));
        }
        events.extend(sim.block(200, sends));
        assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
        for _ in 0..100 {
            let Some(t) = sim.tables.table(table) else {
                break;
            };
            let stage = t
                .summary()
                .get("stage")
                .and_then(|s| s.get("t"))
                .and_then(|t| t.as_str())
                .unwrap()
                .to_string();
            if stage == "opening" {
                let sends = (0..8).map(|i| sim.open(user(i), table, round)).collect();
                events.extend(sim.block(200, sends));
                break;
            }
            events.extend(sim.block(200, Vec::new()));
        }
        until_stage(&mut sim, table, "seed");
    }
    sim.run(20_000);
    assert!(sim.tables.table(table).is_none());
    let _ = events;
    let events = sim.events.clone();
    (sim, events, held)
}

#[test]
fn the_test_game_plays_to_its_end_when_nobody_breaks_it() {
    let (sim, events, _) = breaks_table(None);
    assert!(events.iter().any(|e| matches!(e, Event::Settled { .. })));
    assert!(sim.kernel.suspended.is_empty());
}

#[test]
fn a_fault_before_any_round_is_completed_returns_every_buy_in_and_suspends_the_game() {
    let (sim, events, held) = breaks_table(Some(0));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Faulted {
            standings: None,
            ..
        }
    )));
    for i in 0..8 {
        assert_eq!(
            sim.mine_of(&user(i)),
            held[i as usize],
            "seat {i} has its buy-in back"
        );
    }
    assert!(sim.kernel.suspended.contains(&BREAKS));
    assert_eq!(sim.tables.stats.faulted, 1);
}

#[test]
fn a_fault_in_a_later_round_pays_by_the_standings_at_the_last_completed_round() {
    let (sim, events, held) = breaks_table(Some(2));
    let standings = events
        .iter()
        .find_map(|e| match e {
            Event::Faulted {
                standings: Some(s), ..
            } => Some(s.clone()),
            _ => None,
        })
        .expect("the fault was paid by standings");
    // Two rounds were completed. Seats 0, 1 and 2 tapped in both and nobody else scored, so the
    // three of them share the pool less the rake and the rest are paid nothing.
    // (Less the dust of a shared place: which seat a round's draw favours follows the seats'
    // commitments, and seats level on score share places whose sum need not divide.)
    let (paid, net) = (standings.iter().sum::<u128>(), 8 * MINE * 98 / 100);
    assert!(paid <= net && paid + 8 >= net, "{paid} of {net}");
    assert!(standings[..3].iter().all(|s| *s > 0));
    assert!(standings[3..].iter().all(|s| *s == 0));
    for i in 0..8 {
        assert_eq!(
            sim.mine_of(&user(i)),
            held[i as usize] - MINE + standings[i as usize]
        );
    }
    assert!(sim.kernel.suspended.contains(&BREAKS));
}

#[test]
fn a_suspended_game_is_passed_over_and_a_tier_with_nothing_to_play_releases_its_buy_ins() {
    let (mut sim, _, _) = breaks_table(Some(0));
    let held = sim.mine_of(&user(0));
    let sends = (0..8).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    let events = sim.run(181_000);
    assert!(
        seated(&events).is_empty(),
        "the only game of the tier is suspended"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Released { .. }))
            .count(),
        8
    );
    assert_eq!(sim.mine_of(&user(0)), held);
}

#[test]
fn a_division_the_kernel_refuses_returns_every_buy_in_in_the_next_block() {
    // The table layer is not proven. If it ever hands the kernel a division that does not add up,
    // the kernel refuses it, and the table layer's answer is to give every buy-in back.
    let (mut sim, table) = one_table(|_| {});
    let held: Vec<u128> = (0..8).map(|i| sim.mine_of(&user(i))).collect();
    until_stage(&mut sim, table, "opening");
    // Stand in for the refusal: tell the table layer its last item was refused.
    let mut items = Vec::new();
    let mut out = Vec::new();
    let seeds = sim.seeds.clone();
    let ctx = mine_table::Ctx {
        height: 0,
        time_ms: sim.time_ms + 200,
        next: mine_table::SeedId { term: 0, view: 999 },
        seeds: &seeds,
    };
    let mut forked = sim.tables.clone();
    forked.begin(&sim.kernel, &ctx, &mut items, &mut out);
    assert!(items.is_empty());
    // Force a close and refuse it.
    let mut broken = sim.tables.clone();
    broken.force_close_for_test(table, &mut items);
    broken.after(&sim.kernel, &[0usize].into_iter().collect());
    sim.tables = broken;
    let events = sim.block(200, Vec::new());
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Faulted {
            kind: mine_table::FaultKind::Division,
            standings: None,
            ..
        }
    )));
    assert!(sim.tables.table(table).is_none());
    for i in 0..8 {
        assert_eq!(sim.mine_of(&user(i)), held[i as usize] + MINE);
    }
}

#[test]
fn the_catalogue_names_each_game_with_the_hash_of_its_source() {
    let roulette = mine_table::games::game(mine_table::games::SKILL_ROULETTE).unwrap();
    assert_eq!(roulette.source_hash.len(), 64);
    // Eight spins, and the tie spin for a paid place.
    assert_eq!(roulette.openings, 9);
    assert!(roulette.openings <= mine_table::entropy::MAX_LINKS);
    assert_eq!(mine_table::games::ENGINE_SOURCE_HASH.len(), 64);
    let _ = DELAY.name();
}

/// Every game in the catalogue has a number and a name of its own, and `game` finds each by its
/// number. Sprint, The Well and Hold the Line were each built as number 10 on their own lanes:
/// merged as they were, `game` would open all three as the first, and a table opened as one would
/// be played and paid on another's rules.
#[test]
fn every_game_in_the_catalogue_has_a_number_and_a_name_of_its_own() {
    use mine_table::games::{catalogue, game, SKILL_HOLD_THE_LINE, SKILL_SPRINT, SKILL_THE_WELL};
    let all = catalogue();
    for (i, g) in all.iter().enumerate() {
        for h in &all[..i] {
            assert_ne!(g.id, h.id, "{} and {} share a number", g.name, h.name);
            assert_ne!(g.name, h.name, "two games are named {}", g.name);
        }
        assert_eq!(game(g.id).map(|f| f.name), Some(g.name));
    }
    // Numbers 1 to 5 were the pool games before the redesign (docs/build/REMOVED.md): no game has
    // them, so an old lobby or leaf that names one opens nothing.
    assert!((1..=5).all(|n| game(GameId(n)).is_none()));
    let named = |id| game(id).map(|g| g.name);
    assert_eq!(named(SKILL_SPRINT), Some("skill-sprint"));
    assert_eq!(named(SKILL_THE_WELL), Some("skill-the-well"));
    assert_eq!(named(SKILL_HOLD_THE_LINE), Some("skill-hold-the-line"));
}
