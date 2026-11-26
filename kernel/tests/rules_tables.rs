//! Held buy-ins, table pools and their division, faults, gaps, rake credits, project bots, session
//! keys and mandates (GDD 9.3, 9.7, 11A; invariants 5 to 10), one rule a test.

mod common;

use common::*;
use mine_kernel::state::{Hold, Session};
use mine_kernel::{
    AccountId, Amount, ChainInput, Effect, GameId, Item, Payee, Refusal, Returned, RuleAccount,
    TableId, TableInput, TableKind, TxBody, MINE,
};

/// Tables open on the settled parameters, and accounts 1 to 8 with 250 MINE each.
fn tables() -> Chain {
    tables_with(settled())
}

fn tables_with(params: mine_kernel::Params) -> Chain {
    let mut c = Chain::new(params);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    for n in 1..=8 {
        assert_eq!(c.mine_of(u(n)), 250 * MINE);
    }
    c
}

fn leave(lobby: mine_kernel::Lobby) -> TxBody {
    TxBody::Leave { lobby }
}

fn release(lobby: mine_kernel::Lobby, key: AccountId) -> Item {
    Item::Table(TableInput::Release { lobby, key })
}

fn fault(table: u64, standings: Option<Vec<Amount>>) -> Item {
    Item::Table(TableInput::Fault {
        table: TableId(table),
        standings,
    })
}

fn eight() -> Vec<AccountId> {
    (1..=8).map(u).collect()
}

// ---- Lobbies: a buy-in is held, and is seated or released in full ----

#[test]
fn tables_are_shut_until_the_bots_account_first_holds_its_opening_balance() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(u(1), enter(LOWEST), Refusal::TablesShut);
    for _ in 0..10 {
        c.mine(&[(fleet(0), ALL_MINUTES)]);
    }
    // 10 fleet hours of 6,500 and 10% of the 250 MINE above: 65,025 MINE, short of 72,000 (GDD 9.2).
    assert_eq!(c.rule(RuleAccount::Bots), 65_025 * MINE);
    c.refuse_tx(u(1), enter(LOWEST), Refusal::TablesShut);
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(c.rule(RuleAccount::Bots), 71_525 * MINE);
    c.refuse_tx(u(1), enter(LOWEST), Refusal::TablesShut);
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    c.run(u(1), enter(LOWEST));
}

#[test]
fn entering_a_lobby_holds_the_tiers_buy_in() {
    let mut c = tables();
    let effects = c.run(u(1), enter(LOWEST));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 249 * MINE);
    assert_eq!(
        c.s.holds[&(LOWEST, u(1))],
        Hold {
            payee: Payee::Account(u(1)),
            amount: MINE,
            bound: 0,
        }
    );
    // The tiers are 1, 10, 100 and 1,000 MINE; a private room costs its tier's buy-in.
    c.ok(c.txs(&[
        (u(2), enter(batched(1))),
        (u(2), enter(batched(2))),
        (u(2), enter(room(2, 9))),
    ]));
    assert_eq!(c.mine_of(u(2)), (250 - 10 - 100 - 100) * MINE);
    assert_eq!(c.s.holds[&(batched(2), u(2))].amount, 100 * MINE);
    assert_eq!(c.s.holds.len(), 4);
}

#[test]
fn a_tier_that_does_not_exist_cannot_be_entered_or_seated() {
    let mut c = tables();
    c.refuse_tx(u(1), enter(batched(4)), Refusal::NoSuchTier);
    c.refuse_tx(u(1), enter(room(255, 1)), Refusal::NoSuchTier);
    c.refuse_item(open(0, 1, batched(4), &[u(1), u(2)]), Refusal::NoSuchTier);
}

#[test]
fn a_key_holds_one_buy_in_in_a_lobby() {
    let mut c = tables();
    c.run(u(1), enter(LOWEST));
    c.refuse_tx(u(1), enter(LOWEST), Refusal::AlreadyHeld);
    assert_eq!(c.mine_of(u(1)), 249 * MINE);
}

#[test]
fn a_buy_in_the_account_cannot_cover_is_refused() {
    let mut c = tables();
    c.refuse_tx(u(1), enter(batched(3)), Refusal::Insufficient);
    c.run(u(1), enter(batched(2)));
    c.run(u(1), enter(room(2, 1)));
    // 50 MINE left: not another 100.
    c.refuse_tx(u(1), enter(room(2, 2)), Refusal::Insufficient);
    assert_eq!(c.mine_of(u(1)), 50 * MINE);
}

#[test]
fn leaving_a_lobby_before_being_seated_returns_the_buy_in_in_full() {
    let mut c = tables();
    c.run(u(1), enter(batched(1)));
    let effects = c.run(u(1), leave(batched(1)));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
    assert!(c.s.holds.is_empty());
}

#[test]
fn there_is_nothing_to_leave_or_release_where_no_buy_in_is_held() {
    let mut c = tables();
    c.refuse_tx(u(1), leave(LOWEST), Refusal::NotHeld);
    c.refuse_item(release(LOWEST, u(1)), Refusal::NotHeld);
    c.run(u(1), enter(LOWEST));
    // Held in one lobby is not held in another, nor by another key.
    c.refuse_tx(u(1), leave(room(0, 1)), Refusal::NotHeld);
    c.refuse_tx(u(2), leave(LOWEST), Refusal::NotHeld);
    c.refuse_item(release(batched(1), u(1)), Refusal::NotHeld);
    // Once seated it is no longer in the lobby.
    c.run(u(2), enter(LOWEST));
    c.ok(vec![open(0, 1, LOWEST, &[u(1), u(2)])]);
    c.refuse_tx(u(1), leave(LOWEST), Refusal::NotHeld);
    c.refuse_item(release(LOWEST, u(1)), Refusal::NotHeld);
}

#[test]
fn the_table_layers_release_returns_a_held_buy_in_in_full() {
    let mut c = tables();
    c.run(u(1), enter(batched(2)));
    let nonce = c.nonce_of(u(1));
    let effects = c.ok(vec![release(batched(2), u(1))]);
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
    assert!(c.s.holds.is_empty());
    assert_eq!(c.nonce_of(u(1)), nonce);
}

#[test]
fn a_bound_buy_in_released_or_left_returns_as_bound_mine() {
    let mut c = tables();
    c.run(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    );
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    c.run(u(9), enter(LOWEST));
    assert_eq!((c.mine_of(u(9)), c.bound_of(u(9))), (0, 19 * MINE));
    c.run(u(9), leave(LOWEST));
    assert_eq!((c.mine_of(u(9)), c.bound_of(u(9))), (0, 20 * MINE));
    c.run(u(9), enter(LOWEST));
    c.ok(vec![release(LOWEST, u(9))]);
    assert_eq!((c.mine_of(u(9)), c.bound_of(u(9))), (0, 20 * MINE));
}

// ---- Seating ----

#[test]
fn seating_moves_the_held_buy_ins_into_the_tables_pool() {
    let mut c = tables();
    let enters: Vec<_> = eight().into_iter().map(|k| (k, enter(LOWEST))).collect();
    c.ok(c.txs(&enters));
    let effects = c.ok(vec![open(7, 3, LOWEST, &eight())]);
    assert_eq!(effects, vec![]);
    assert!(c.s.holds.is_empty());
    let table = &c.s.tables[&TableId(7)];
    assert_eq!(table.pool, 8 * MINE);
    assert_eq!(table.buy_in, MINE);
    assert_eq!(table.game, GameId(3));
    assert_eq!(table.kind, TableKind::Lowest);
    assert_eq!(table.opened_ms, c.s.time_ms);
    let keys: Vec<AccountId> = table.seats.iter().map(|seat| seat.key).collect();
    assert_eq!(keys, eight());
    assert_eq!(c.s.next_table, 8);
    for n in 1..=8 {
        assert_eq!(c.mine_of(u(n)), 249 * MINE);
    }
}

#[test]
fn a_tables_number_must_not_be_below_the_next_allowed() {
    let mut c = tables();
    c.seat(5, 1, LOWEST, &[u(1), u(2)]);
    c.ok(c.txs(&[(u(3), enter(LOWEST)), (u(4), enter(LOWEST))]));
    c.refuse_item(open(5, 1, LOWEST, &[u(3), u(4)]), Refusal::NoSuchTable);
    c.refuse_item(open(0, 1, LOWEST, &[u(3), u(4)]), Refusal::NoSuchTable);
    c.refuse_item(
        open(u64::MAX, 1, LOWEST, &[u(3), u(4)]),
        Refusal::NoSuchTable,
    );
    c.ok(vec![open(6, 1, LOWEST, &[u(3), u(4)])]);
}

#[test]
fn seats_too_few_too_many_repeated_or_without_a_held_buy_in_are_refused() {
    let mut c = tables();
    let enters: Vec<_> = eight().into_iter().map(|k| (k, enter(LOWEST))).collect();
    c.ok(c.txs(&enters));
    // One seat.
    c.refuse_item(open(0, 1, LOWEST, &[u(1)]), Refusal::BadSeats);
    c.refuse_item(open(0, 1, LOWEST, &[]), Refusal::BadSeats);
    // Nine.
    let mut nine = eight();
    nine.push(u(9));
    c.refuse_item(open(0, 1, LOWEST, &nine), Refusal::BadSeats);
    // The same key twice.
    c.refuse_item(open(0, 1, LOWEST, &[u(1), u(2), u(1)]), Refusal::BadSeats);
    // A key with nothing held in this lobby, though the others have.
    c.refuse_item(open(0, 1, LOWEST, &[u(1), u(2), u(9)]), Refusal::BadSeats);
    // Held, but in another lobby.
    c.refuse_item(open(0, 1, room(0, 1), &[u(1), u(2)]), Refusal::BadSeats);
    // Every seat is seated or nothing changes: all eight are still held.
    assert_eq!(c.s.holds.len(), 8);
    assert_eq!(c.s.next_table, 0);
    c.ok(vec![open(0, 1, LOWEST, &eight())]);
}

// ---- The table pool (invariant 7) ----

#[test]
fn eight_seats_at_one_mine_pay_7_84_burn_0_08_and_send_0_04_each_to_places_and_stakers() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &eight());
    let places = c.rule(RuleAccount::Places);
    let burned = c.s.supply.burned;
    assert_eq!(c.s.revenue.mine_today, 0);
    let mut split = vec![0; 8];
    split[0] = 4 * MINE;
    split[1] = 2 * MINE;
    split[2] = 184 * MINE / 100;
    let effects = c.settle(0, split);
    assert_eq!(
        effects,
        vec![Effect::TablePaid {
            table: TableId(0),
            pool: 8 * MINE,
            paid: 784 * MINE / 100,
            burned: 8 * MINE / 100,
            places: 4 * MINE / 100,
            stakers: 4 * MINE / 100,
            fault: false,
        }]
    );
    assert_eq!(c.mine_of(u(1)), 253 * MINE);
    assert_eq!(c.mine_of(u(2)), 251 * MINE);
    assert_eq!(c.mine_of(u(3)), 249 * MINE + 184 * MINE / 100);
    for n in 4..=8 {
        assert_eq!(c.mine_of(u(n)), 249 * MINE);
    }
    assert_eq!(c.s.supply.burned, burned + 8 * MINE / 100);
    assert_eq!(c.rule(RuleAccount::Places), places + 4 * MINE / 100);
    assert_eq!(c.s.revenue.mine_today, 4 * MINE / 100);
    assert!(c.s.tables.is_empty());
    // The lowest tier earns no rake credits.
    for n in 1..=8 {
        assert_eq!(c.credits_of(u(n)), 0);
    }
}

#[test]
fn the_same_two_percent_is_taken_at_every_tier_and_in_a_private_room() {
    let mut c = tables();
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.seat(1, 1, room(1, 4), &[u(3), u(4), u(5)]);
    let effects = c.ok(vec![
        settle(0, vec![98 * MINE, 98 * MINE]),
        settle(1, vec![0, 294 * MINE / 10, 0]),
    ]);
    assert_eq!(
        effects,
        vec![
            Effect::TablePaid {
                table: TableId(0),
                pool: 200 * MINE,
                paid: 196 * MINE,
                burned: 2 * MINE,
                places: MINE,
                stakers: MINE,
                fault: false,
            },
            Effect::TablePaid {
                table: TableId(1),
                pool: 30 * MINE,
                paid: 294 * MINE / 10,
                burned: 3 * MINE / 10,
                places: 15 * MINE / 100,
                stakers: 15 * MINE / 100,
                fault: false,
            },
        ]
    );
    assert_eq!(c.mine_of(u(1)), 248 * MINE);
    assert_eq!(c.mine_of(u(4)), 240 * MINE + 294 * MINE / 10);
    assert_eq!(c.s.revenue.mine_today, MINE + 15 * MINE / 100);
}

#[test]
fn a_division_that_adds_up_to_one_unit_more_than_the_pool_less_the_rake_is_refused() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &eight());
    let mut split = vec![0; 8];
    split[7] = 784 * MINE / 100 + 1;
    c.refuse_item(settle(0, split.clone()), Refusal::SplitDoesNotAddUp);
    // The whole pool, as if there were no rake.
    c.refuse_item(settle(0, vec![MINE; 8]), Refusal::SplitDoesNotAddUp);
    // Amounts whose sum does not fit.
    split[0] = Amount::MAX;
    c.refuse_item(settle(0, split), Refusal::SplitDoesNotAddUp);
    assert_eq!(c.s.tables[&TableId(0)].pool, 8 * MINE);
}

#[test]
fn a_division_must_name_every_seat_once() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &eight());
    c.refuse_item(
        settle(0, vec![784 * MINE / 100]),
        Refusal::SplitDoesNotAddUp,
    );
    let mut nine = vec![0; 9];
    nine[0] = 784 * MINE / 100;
    c.refuse_item(settle(0, nine), Refusal::SplitDoesNotAddUp);
    c.refuse_item(settle(0, vec![]), Refusal::SplitDoesNotAddUp);
}

#[test]
fn each_part_of_the_rake_rounds_down_on_a_pool_that_is_not_a_multiple_of_200_units() {
    // A ladder of 333 units: two seats make a pool of 666 (GDD 9.3, "Rounding, and dust";
    // decision 53). 1% is 6.66, and 0.5% is 3.33 twice.
    let mut p = settled();
    p.tiers = vec![333, 3_330];
    p.first_grant = 20 * 333;
    p.daily_light = 2 * 333;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    // The seats are paid the pool less the three parts, each rounded down: 654, two units more
    // than 98%. One unit over is refused.
    c.refuse_item(settle(0, vec![655, 0]), Refusal::SplitDoesNotAddUp);
    // Two seats allow four units of dust; five is refused.
    c.refuse_item(settle(0, vec![649, 0]), Refusal::SplitDoesNotAddUp);
    let effects = c.settle(0, vec![400, 250]);
    assert_eq!(
        effects,
        vec![Effect::TablePaid {
            table: TableId(0),
            pool: 666,
            paid: 650,
            // 6 of rake and 4 of dust.
            burned: 10,
            places: 3,
            stakers: 3,
            fault: false,
        }]
    );
}

#[test]
fn no_account_is_removed_however_little_it_holds() {
    let mut c = tables();
    // An account emptied to nothing, and one that was only ever credited a share's dust.
    c.run(u(1), transfer(u(2), 250 * MINE));
    assert_eq!(c.mine_of(u(1)), 0);
    c.mine(&[(u(77), 1), (u(78), 1), (u(79), 1)]);
    for day in 1..400 {
        c.goto(day, 0, vec![]);
    }
    assert!(c.s.accounts.contains_key(&u(1)));
    assert_eq!(c.credited_of(u(77)), 83_333_333_333_333_333_333);
    assert_eq!(c.nonce_of(u(1)), 1);
}

#[test]
fn dust_within_two_units_a_seat_is_burned_and_more_is_refused() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &eight());
    let payable = 784 * MINE / 100;
    // Eight seats allow 16 units of dust. Seventeen is refused.
    let mut split = vec![0; 8];
    split[0] = payable - 17;
    c.refuse_item(settle(0, split.clone()), Refusal::SplitDoesNotAddUp);
    split[0] = payable - 16;
    let burned = c.s.supply.burned;
    let effects = c.settle(0, split);
    assert_eq!(
        effects,
        vec![Effect::TablePaid {
            table: TableId(0),
            pool: 8 * MINE,
            paid: payable - 16,
            burned: 8 * MINE / 100 + 16,
            places: 4 * MINE / 100,
            stakers: 4 * MINE / 100,
            fault: false,
        }]
    );
    assert_eq!(c.s.supply.burned, burned + 8 * MINE / 100 + 16);
    assert_eq!(c.mine_of(u(1)), 249 * MINE + payable - 16);
    // With two seats the allowance is four units.
    c.seat(1, 1, LOWEST, &[u(1), u(2)]);
    c.refuse_item(
        settle(1, vec![196 * MINE / 100 - 5, 0]),
        Refusal::SplitDoesNotAddUp,
    );
    c.settle(1, vec![98 * MINE / 100 - 2, 98 * MINE / 100 - 2]);
}

#[test]
fn a_table_that_is_not_open_cannot_be_paid_or_faulted() {
    let mut c = tables();
    c.refuse_item(settle(0, vec![0, 0]), Refusal::NoSuchTable);
    c.refuse_item(fault(0, None), Refusal::NoSuchTable);
    c.refuse_item(fault(0, Some(vec![0, 0])), Refusal::NoSuchTable);
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    c.settle(0, vec![196 * MINE / 100, 0]);
    // A table pays once.
    c.refuse_item(settle(0, vec![196 * MINE / 100, 0]), Refusal::NoSuchTable);
    assert_eq!(c.mine_of(u(1)), 249 * MINE + 196 * MINE / 100);
}

// ---- Faults (invariant 8) ----

#[test]
fn a_fault_with_standings_pays_like_a_settle_gives_no_rake_credits_and_suspends_the_game() {
    let mut c = tables();
    c.seat(0, 42, batched(1), &[u(1), u(2)]);
    let effects = c.ok(vec![fault(0, Some(vec![12 * MINE, 76 * MINE / 10]))]);
    assert_eq!(
        effects,
        vec![Effect::TablePaid {
            table: TableId(0),
            pool: 20 * MINE,
            paid: 196 * MINE / 10,
            burned: 2 * MINE / 10,
            places: MINE / 10,
            stakers: MINE / 10,
            fault: true,
        }]
    );
    assert_eq!(c.mine_of(u(1)), 252 * MINE);
    assert_eq!(c.mine_of(u(2)), 240 * MINE + 76 * MINE / 10);
    // No rake credits and no week of play counted, though the tier is a batched one.
    assert_eq!((c.credits_of(u(1)), c.credits_of(u(2))), (0, 0));
    assert_eq!(c.s.accounts[&u(1)].play_weeks, 0);
    assert!(c.s.suspended.contains(&GameId(42)));
    assert_eq!(c.s.revenue.mine_today, MINE / 10);
}

#[test]
fn a_fault_whose_standings_do_not_add_up_is_refused_and_suspends_nothing() {
    let mut c = tables();
    c.seat(0, 42, batched(1), &[u(1), u(2)]);
    c.refuse_item(
        fault(0, Some(vec![196 * MINE / 10, 1])),
        Refusal::SplitDoesNotAddUp,
    );
    assert!(c.s.suspended.is_empty());
}

#[test]
fn a_fault_with_no_round_completed_returns_every_buy_in_in_full_and_suspends_the_game() {
    let mut c = tables();
    c.run(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    );
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    c.seat(0, 42, LOWEST, &[u(9), u(1), u(2)]);
    assert_eq!((c.mine_of(u(9)), c.bound_of(u(9))), (0, 19 * MINE));
    let (burned, places) = (c.s.supply.burned, c.rule(RuleAccount::Places));
    let effects = c.ok(vec![fault(0, None)]);
    assert_eq!(
        effects,
        vec![Effect::TableReturned {
            table: TableId(0),
            pool: 3 * MINE,
            why: Returned::Fault,
        }]
    );
    // Bound MINE comes back as bound MINE, and no rake is taken.
    assert_eq!((c.mine_of(u(9)), c.bound_of(u(9))), (0, 20 * MINE));
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (250 * MINE, 250 * MINE));
    assert_eq!(
        (c.s.supply.burned, c.rule(RuleAccount::Places)),
        (burned, places)
    );
    assert_eq!(c.s.revenue.mine_today, 0);
    assert!(c.s.tables.is_empty());
    assert!(c.s.suspended.contains(&GameId(42)));
}

#[test]
fn a_suspended_game_is_not_seated_until_a_release_lifts_it() {
    let mut c = tables();
    c.seat(0, 42, LOWEST, &[u(1), u(2)]);
    c.seat(1, 42, LOWEST, &[u(3), u(4)]);
    c.ok(vec![fault(0, None)]);
    c.ok(c.txs(&[(u(1), enter(LOWEST)), (u(2), enter(LOWEST))]));
    c.refuse_item(open(2, 42, LOWEST, &[u(1), u(2)]), Refusal::GameSuspended);
    // Another game is seated as before, and the suspended game's open table is still paid.
    c.ok(vec![open(2, 43, LOWEST, &[u(1), u(2)])]);
    c.settle(1, vec![98 * MINE / 100, 98 * MINE / 100]);
    c.ok(c.txs(&[(u(3), enter(LOWEST)), (u(4), enter(LOWEST))]));
    c.refuse_item(open(3, 42, LOWEST, &[u(3), u(4)]), Refusal::GameSuspended);
    // A release of another game changes nothing for this one.
    c.chain(ChainInput::GameReleased { game: GameId(43) });
    c.refuse_item(open(3, 42, LOWEST, &[u(3), u(4)]), Refusal::GameSuspended);
    let effects = c.chain(ChainInput::GameReleased { game: GameId(42) });
    assert_eq!(effects, vec![]);
    assert!(c.s.suspended.is_empty());
    c.ok(vec![open(3, 42, LOWEST, &[u(3), u(4)])]);
    assert_eq!(c.s.tables[&TableId(3)].pool, 2 * MINE);
}

// ---- Gaps and old tables (invariant 6) ----

#[test]
fn a_gap_of_more_than_an_hour_between_blocks_returns_every_open_table_in_full() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &[u(1), u(2), u(3)]);
    c.after(30 * MINUTE, vec![]);
    c.seat(1, 2, batched(1), &[u(4), u(5)]);
    c.run(u(6), enter(batched(1)));
    let burned = c.s.supply.burned;
    let effects = c.after(HOUR + 1, vec![]);
    assert_eq!(
        effects,
        vec![
            Effect::TableReturned {
                table: TableId(0),
                pool: 3 * MINE,
                why: Returned::Gap,
            },
            Effect::TableReturned {
                table: TableId(1),
                pool: 20 * MINE,
                why: Returned::Gap,
            },
        ]
    );
    for n in 1..=5 {
        assert_eq!(c.mine_of(u(n)), 250 * MINE);
    }
    assert!(c.s.tables.is_empty());
    assert_eq!(c.s.supply.burned, burned);
    assert_eq!(c.credits_of(u(4)), 0);
    // A buy-in still waiting in a lobby is not a table: it stays held.
    assert_eq!(c.mine_of(u(6)), 240 * MINE);
    assert!(c.s.holds.contains_key(&(batched(1), u(6))));
    // A returned table cannot then be paid.
    c.refuse_item(settle(0, vec![0, 0, 0]), Refusal::NoSuchTable);
}

#[test]
fn a_gap_of_exactly_an_hour_returns_nothing() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    let effects = c.after(HOUR, vec![]);
    assert_eq!(effects, vec![]);
    assert_eq!(c.s.tables.len(), 1);
    c.settle(0, vec![196 * MINE / 100, 0]);
}

#[test]
fn a_table_open_longer_than_its_limit_is_returned_in_full_and_younger_ones_stay() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    c.after(40 * MINUTE, vec![]);
    c.seat(1, 1, LOWEST, &[u(3), u(4)]);
    // An hour after table 0 was seated, to the millisecond: it is at its limit, not past it.
    let effects = c.after(20 * MINUTE, vec![]);
    assert_eq!(effects, vec![]);
    let effects = c.after(1, vec![]);
    assert_eq!(
        effects,
        vec![Effect::TableReturned {
            table: TableId(0),
            pool: 2 * MINE,
            why: Returned::TooOld,
        }]
    );
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (250 * MINE, 250 * MINE));
    assert_eq!(c.s.tables.len(), 1);
    assert!(c.s.tables.contains_key(&TableId(1)));
    // No game is suspended for it.
    assert!(c.s.suspended.is_empty());
}

// ---- Rake credits (invariant 10) ----

#[test]
fn a_heat_settled_at_a_batched_tier_earns_each_seat_its_buy_in_in_rake_credits() {
    let mut c = tables();
    c.seat(0, 1, batched(1), &[u(1), u(2), u(3)]);
    c.seat(1, 1, batched(2), &[u(3), u(4)]);
    c.ok(vec![
        settle(0, vec![294 * MINE / 10, 0, 0]),
        settle(1, vec![0, 196 * MINE]),
    ]);
    // Whoever won: one credit for each MINE of buy-in.
    assert_eq!(c.credits_of(u(1)), 10 * MINE);
    assert_eq!(c.credits_of(u(2)), 10 * MINE);
    assert_eq!(c.credits_of(u(3)), 110 * MINE);
    assert_eq!(c.credits_of(u(4)), 100 * MINE);
    // Each heat counts toward a kept newcomer's week for every seat, with the rake its seat
    // paid: 2% of its buy-in (GDD 9.5). Nothing is paid back for it.
    let played = |n: u8| {
        (
            c.s.accounts[&u(n)].week_heats,
            c.s.accounts[&u(n)].rake_paid,
        )
    };
    assert_eq!(played(1), (1, 2 * MINE / 10));
    assert_eq!(played(3), (2, 2 * MINE / 10 + 2 * MINE));
    assert_eq!(played(4), (1, 2 * MINE));
    // One heat is not yet a week that counts: a week needs three (proposed).
    assert_eq!(c.s.accounts[&u(1)].play_weeks, 0);
}

#[test]
fn nothing_is_earned_at_the_lowest_tier_or_in_a_private_room() {
    let mut c = tables();
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    c.seat(1, 1, room(1, 1), &[u(3), u(4)]);
    c.seat(2, 1, room(0, 1), &[u(5), u(6)]);
    c.ok(vec![
        settle(0, vec![196 * MINE / 100, 0]),
        settle(1, vec![196 * MINE / 10, 0]),
        settle(2, vec![196 * MINE / 100, 0]),
    ]);
    for n in 1..=6 {
        assert_eq!(c.credits_of(u(n)), 0);
        assert_eq!(c.s.accounts[&u(n)].play_weeks, 0);
    }
}

#[test]
fn rake_credits_lose_a_fixed_part_each_day() {
    let mut c = tables();
    c.seat(0, 1, batched(1), &[u(1), u(2)]);
    c.settle(0, vec![98 * MINE / 10, 98 * MINE / 10]);
    assert_eq!(c.credits_of(u(1)), 10 * MINE);
    // One day: 998,102,795 parts in a billion are kept.
    c.goto(1, 0, vec![]);
    assert_eq!(c.credits_of(u(1)), 9_981_027_950_000_000_000);
    // Three total days of lazy decay from day 0: 998_102_795^3 / 1e18 = 994_319_175 in a billion.
    c.goto(3, 0, vec![]);
    assert_eq!(
        c.credits_of(u(1)),
        10 * MINE * 994_319_175 / 1_000_000_000
    );
    assert_eq!(c.credits_of(u(1)), c.credits_of(u(2)));
}

#[test]
fn rake_credits_halve_in_365_days() {
    let mut c = tables();
    c.seat(0, 1, batched(1), &[u(1), u(2)]);
    c.settle(0, vec![98 * MINE / 10, 98 * MINE / 10]);
    c.goto(365, 0, vec![]);
    let left = c.credits_of(u(1));
    // Half of 10 MINE, to within a few parts in a hundred thousand (the daily part is itself rounded).
    assert!(left > 4_999_900 * MINE / 1_000_000 && left < 5_000_100 * MINE / 1_000_000);
}

// ---- Project bots ----

#[test]
fn a_bot_buys_in_from_the_bots_account_and_is_paid_back_into_it() {
    let mut c = tables();
    let bots = c.rule(RuleAccount::Bots);
    c.run(bot(0), enter(LOWEST));
    assert_eq!(c.rule(RuleAccount::Bots), bots - MINE);
    assert_eq!(
        c.s.holds[&(LOWEST, bot(0))],
        Hold {
            payee: Payee::Bots,
            amount: MINE,
            bound: 0,
        }
    );
    assert_eq!(c.s.budgets.bots_spent, MINE);
    // The bot's own key holds nothing.
    assert_eq!((c.mine_of(bot(0)), c.bound_of(bot(0))), (0, 0));
    c.run(u(1), enter(LOWEST));
    c.ok(vec![open(0, 1, LOWEST, &[bot(0), u(1)])]);
    c.settle(0, vec![196 * MINE / 100, 0]);
    assert_eq!(c.rule(RuleAccount::Bots), bots - MINE + 196 * MINE / 100);
    assert_eq!(c.s.budgets.bots_back, 196 * MINE / 100);
    assert_eq!(c.mine_of(bot(0)), 0);
    assert_eq!(c.credits_of(bot(0)), 0);
    // Leaving a lobby returns a bot's buy-in to the bots' account.
    c.run(bot(1), enter(LOWEST));
    c.run(bot(1), TxBody::Leave { lobby: LOWEST });
    assert_eq!(c.rule(RuleAccount::Bots), bots - MINE + 196 * MINE / 100);
}

#[test]
fn house_seats_sit_at_a_public_table_of_any_tier_and_never_in_a_private_room() {
    let mut c = tables();
    let pool = c.rule(RuleAccount::Bots);
    c.run(bot(0), enter(LOWEST));
    c.run(bot(0), enter(batched(1)));
    c.run(bot(0), enter(batched(3)));
    // Each buy-in comes from the bot pool (GDD 9.3; decisions 62 and 64).
    assert_eq!(c.rule(RuleAccount::Bots), pool - 1_011 * MINE);
    c.refuse_tx(bot(1), enter(room(0, 1)), Refusal::BotsOut);
    c.refuse_tx(bot(1), enter(room(2, 9)), Refusal::BotsOut);
}

#[test]
fn bots_are_out_once_they_have_lost_the_days_budget() {
    let mut p = settled();
    p.bots_daily_budget = 2 * MINE;
    let mut c = tables_with(p);
    c.run(bot(0), enter(LOWEST));
    c.run(bot(1), enter(LOWEST));
    // Two MINE are out; a third would pass the budget.
    c.refuse_tx(bot(2), enter(LOWEST), Refusal::BotsOut);
    // What comes back counts against what went out.
    c.run(bot(0), TxBody::Leave { lobby: LOWEST });
    c.run(bot(2), enter(LOWEST));
    // A lost heat does not come back: bot 1 and bot 2 lose 2 MINE to account 1.
    c.run(u(1), enter(LOWEST));
    c.ok(vec![open(0, 1, LOWEST, &[bot(1), bot(2), u(1)])]);
    c.settle(0, vec![0, 0, 294 * MINE / 100]);
    c.refuse_tx(bot(0), enter(LOWEST), Refusal::BotsOut);
    // The budget is the day's.
    c.goto(1, 0, vec![]);
    c.run(bot(0), enter(LOWEST));
}

#[test]
fn the_projects_other_service_keys_cannot_sit() {
    let mut c = tables();
    c.refuse_tx(fleet(0), enter(LOWEST), Refusal::NotAllowed);
    c.refuse_tx(faucet_operator(), enter(LOWEST), Refusal::NotAllowed);
}

// ---- Session keys (invariant 9) ----

fn delegate(key: AccountId, budget: Amount, expires_epoch: u64, agent_bps: u16) -> TxBody {
    TxBody::Delegate {
        key,
        budget,
        expires_epoch,
        agent_bps,
    }
}

fn revoke(key: AccountId) -> TxBody {
    TxBody::Revoke { key }
}

#[test]
fn delegating_sets_the_budget_aside_from_the_owner() {
    let mut c = tables();
    let effects = c.run(u(1), delegate(u(50), 3 * MINE, 500, 0));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 247 * MINE);
    assert_eq!(
        c.s.sessions[&u(50)],
        Session {
            owner: u(1),
            escrow: 3 * MINE,
            funded: 3 * MINE,
            expires_epoch: 500,
            agent_bps: 0,
            open: 0,
        }
    );
    // The key has an account to sign with, and nothing in it.
    assert_eq!((c.mine_of(u(50)), c.nonce_of(u(50))), (0, 0));
}

#[test]
fn a_session_key_spends_at_most_its_budget_and_only_on_buy_ins() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 3 * MINE, 500, 0));
    c.ok(c.txs(&[
        (u(50), enter(LOWEST)),
        (u(50), enter(room(0, 1))),
        (u(50), enter(room(0, 2))),
    ]));
    let session = c.s.sessions[&u(50)];
    assert_eq!((session.escrow, session.open), (0, 3));
    assert_eq!(c.s.holds[&(LOWEST, u(50))].payee, Payee::Session(u(50)));
    // The budget is spent: not one more buy-in, though the owner holds 247 MINE.
    c.refuse_tx(u(50), enter(room(0, 3)), Refusal::SessionRefused);
    // A buy-in above what is left of the budget is refused too.
    c.run(u(50), TxBody::Leave { lobby: room(0, 2) });
    c.refuse_tx(u(50), enter(batched(1)), Refusal::SessionRefused);
    // And it buys nothing else: the key holds no MINE of its own to send, stake or swap.
    c.refuse_tx(u(50), transfer(u(2), MINE), Refusal::Insufficient);
    c.refuse_tx(
        u(50),
        swap(mine_kernel::Asset::Mine, MINE, 0),
        Refusal::Insufficient,
    );
    c.refuse_tx(u(50), delegate(u(51), MINE, 500, 0), Refusal::SessionState);
    assert_eq!(c.mine_of(u(1)), 247 * MINE);
    assert_eq!(c.s.sessions[&u(50)].escrow, MINE);
}

#[test]
fn a_session_keys_winnings_go_to_its_owner_and_never_back_to_the_key() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 20 * MINE, 500, 0));
    c.seat(0, 1, batched(1), &[u(50), u(2)]);
    c.settle(0, vec![196 * MINE / 10, 0]);
    assert_eq!(c.mine_of(u(1)), 230 * MINE + 196 * MINE / 10);
    assert_eq!(c.mine_of(u(50)), 0);
    let session = c.s.sessions[&u(50)];
    assert_eq!((session.escrow, session.open), (10 * MINE, 0));
    // The play is the owner's: its rake credits and its week of play.
    assert_eq!((c.credits_of(u(1)), c.credits_of(u(50))), (10 * MINE, 0));
    assert_eq!(
        (
            c.s.accounts[&u(1)].week_heats,
            c.s.accounts[&u(50)].week_heats
        ),
        (1, 0)
    );
}

#[test]
fn a_session_keys_buy_in_released_left_or_returned_goes_back_to_its_budget() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 3 * MINE, 500, 0));
    c.ok(c.txs(&[
        (u(50), enter(LOWEST)),
        (u(50), enter(room(0, 1))),
        (u(50), enter(room(0, 2))),
    ]));
    c.run(u(50), TxBody::Leave { lobby: LOWEST });
    c.ok(vec![release(room(0, 1), u(50))]);
    assert_eq!(
        (c.s.sessions[&u(50)].escrow, c.s.sessions[&u(50)].open),
        (2 * MINE, 1)
    );
    c.run(u(2), enter(room(0, 2)));
    c.ok(vec![open(0, 9, room(0, 2), &[u(50), u(2)])]);
    c.ok(vec![fault(0, None)]);
    assert_eq!(
        (c.s.sessions[&u(50)].escrow, c.s.sessions[&u(50)].open),
        (3 * MINE, 0)
    );
    assert_eq!(c.mine_of(u(1)), 247 * MINE);
}

#[test]
fn revoking_a_session_key_returns_what_is_left_of_its_budget_to_the_owner() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 20 * MINE, 500, 0));
    c.seat(0, 1, batched(1), &[u(50), u(2)]);
    c.settle(0, vec![0, 196 * MINE / 10]);
    let effects = c.run(u(1), revoke(u(50)));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 240 * MINE);
    assert_eq!(c.mine_of(u(50)), 0);
    assert!(c.s.sessions.is_empty());
    // The key is an ordinary empty account again.
    c.refuse_tx(u(50), enter(LOWEST), Refusal::Insufficient);
}

#[test]
fn a_delegation_with_a_buy_in_still_held_cannot_be_revoked() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 3 * MINE, 500, 0));
    c.run(u(50), enter(LOWEST));
    c.refuse_tx(u(1), revoke(u(50)), Refusal::SessionState);
    c.run(u(2), enter(LOWEST));
    c.ok(vec![open(0, 1, LOWEST, &[u(50), u(2)])]);
    c.refuse_tx(u(1), revoke(u(50)), Refusal::SessionState);
    c.settle(0, vec![196 * MINE / 100, 0]);
    c.run(u(1), revoke(u(50)));
    assert_eq!(c.mine_of(u(1)), 249 * MINE + 196 * MINE / 100);
}

#[test]
fn only_the_owner_revokes_before_the_expiry_and_anyone_after() {
    let mut c = tables();
    let expires = c.s.epoch;
    c.run(u(1), delegate(u(50), 3 * MINE, expires, 0));
    c.refuse_tx(u(2), revoke(u(50)), Refusal::NotAllowed);
    c.refuse_tx(u(50), revoke(u(50)), Refusal::NotAllowed);
    // In its last epoch the key still buys in.
    c.run(u(50), enter(LOWEST));
    c.after(HOUR, vec![]);
    assert_eq!(c.s.epoch, expires + 1);
    // Expired: it buys in no more, but what it holds can still be left.
    c.refuse_tx(u(50), enter(room(0, 1)), Refusal::SessionRefused);
    c.run(u(50), TxBody::Leave { lobby: LOWEST });
    c.run(u(2), revoke(u(50)));
    // Whoever revokes, the money goes to the owner.
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (250 * MINE, 250 * MINE));
    assert!(c.s.sessions.is_empty());
}

#[test]
fn delegations_that_are_not_allowed() {
    let mut c = tables();
    // To oneself, to the treasury, to or from a service key.
    c.refuse_tx(u(1), delegate(u(1), MINE, 500, 0), Refusal::NotAllowed);
    c.refuse_tx(
        u(1),
        delegate(treasury(), MINE, 500, 0),
        Refusal::NotAllowed,
    );
    c.refuse_tx(u(1), delegate(bot(0), MINE, 500, 0), Refusal::NotAllowed);
    c.refuse_tx(fleet(0), delegate(u(50), MINE, 500, 0), Refusal::NotAllowed);
    // Nothing set aside, or more than the owner holds.
    c.refuse_tx(u(1), delegate(u(50), 0, 500, 0), Refusal::ZeroAmount);
    c.refuse_tx(
        u(1),
        delegate(u(50), 250 * MINE + 1, 500, 0),
        Refusal::Insufficient,
    );
    // An agent's share above the whole.
    c.refuse_tx(
        u(1),
        delegate(u(50), MINE, 500, 10_001),
        Refusal::SessionState,
    );
    assert!(c.s.sessions.is_empty());
    assert!(!c.s.accounts.contains_key(&u(50)));
}

#[test]
fn a_key_is_delegated_once_and_there_is_nothing_to_revoke_where_nothing_is_delegated() {
    let mut c = tables();
    c.refuse_tx(u(1), revoke(u(50)), Refusal::SessionState);
    c.run(u(1), delegate(u(50), MINE, 500, 0));
    c.refuse_tx(u(1), delegate(u(50), MINE, 500, 0), Refusal::SessionState);
    c.refuse_tx(u(2), delegate(u(50), MINE, 500, 0), Refusal::SessionState);
    assert_eq!(c.s.sessions[&u(50)].escrow, MINE);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (249 * MINE, 250 * MINE));
    c.run(u(1), revoke(u(50)));
    c.refuse_tx(u(1), revoke(u(50)), Refusal::SessionState);
}

#[test]
fn a_delegated_keys_entries_count_against_its_owners_allowance() {
    let mut p = settled();
    p.enters_a_minute = 2;
    let mut c = tables_with(p);
    c.run(u(1), delegate(u(50), 5 * MINE, 500, 0));
    c.ok(c.txs(&[(u(1), enter(room(0, 1))), (u(50), enter(room(0, 2)))]));
    c.refuse_tx(u(50), enter(room(0, 3)), Refusal::AllowanceSpent);
    c.refuse_tx(u(1), enter(room(0, 3)), Refusal::AllowanceSpent);
    assert_eq!(c.s.sessions[&u(50)].escrow, 4 * MINE);
}

// ---- Mandates ----

#[test]
fn a_mandate_buys_in_only_where_the_chain_chooses_the_table() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 30 * MINE, 500, 2_000));
    c.refuse_tx(u(50), enter(LOWEST), Refusal::SessionRefused);
    c.refuse_tx(u(50), enter(room(1, 7)), Refusal::SessionRefused);
    c.refuse_tx(u(50), enter(room(0, 7)), Refusal::SessionRefused);
    c.run(u(50), enter(batched(1)));
    assert_eq!(c.s.holds[&(batched(1), u(50))].payee, Payee::Mandate(u(50)));
    assert_eq!(
        (c.s.sessions[&u(50)].escrow, c.s.sessions[&u(50)].open),
        (20 * MINE, 1)
    );
}

#[test]
fn a_mandates_winnings_return_to_its_escrow_and_at_the_end_the_agent_takes_its_share_of_the_net_gain(
) {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 30 * MINE, 500, 2_000));
    c.seat(0, 1, batched(1), &[u(50), u(2)]);
    c.settle(0, vec![196 * MINE / 10, 0]);
    // 30 - 10 + 19.6 in the escrow; nothing has reached the owner or the agent yet.
    assert_eq!(c.s.sessions[&u(50)].escrow, 396 * MINE / 10);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(50))), (220 * MINE, 0));
    // The play is the owner's.
    assert_eq!((c.credits_of(u(1)), c.credits_of(u(50))), (10 * MINE, 0));
    let effects = c.run(u(1), revoke(u(50)));
    assert_eq!(effects, vec![]);
    // Net gain 9.6 MINE; 20% of it, 1.92, to the agent; the rest, 37.68, to the owner.
    assert_eq!(c.mine_of(u(50)), 192 * MINE / 100);
    assert_eq!(c.mine_of(u(1)), 220 * MINE + 3_768 * MINE / 100);
    assert!(c.s.sessions.is_empty());
}

#[test]
fn an_agent_takes_nothing_of_a_mandate_that_made_no_net_gain() {
    let mut c = tables();
    c.run(u(1), delegate(u(50), 30 * MINE, 500, 10_000));
    c.seat(0, 1, batched(1), &[u(50), u(2)]);
    c.seat(1, 1, batched(1), &[u(50), u(2)]);
    // One heat won and one lost: 30 - 20 + 19.6 = 29.6, under what was put in.
    c.ok(vec![
        settle(0, vec![196 * MINE / 10, 0]),
        settle(1, vec![0, 196 * MINE / 10]),
    ]);
    assert_eq!(c.s.sessions[&u(50)].escrow, 296 * MINE / 10);
    c.run(u(1), revoke(u(50)));
    assert_eq!(c.mine_of(u(50)), 0);
    assert_eq!(c.mine_of(u(1)), 220 * MINE + 296 * MINE / 10);
}
