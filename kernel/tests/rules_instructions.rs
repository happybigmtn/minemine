//! Standing instructions (GDD 9.12): what an account sets once and the kernel carries out when a
//! mining share is credited, a heat pays, or Embers are paid. One rule a test.

mod common;

use common::*;
use mine_kernel::state::Waiting;
use mine_kernel::{
    Amount, Asset, Effect, EmberRule, Instructions, Refusal, Stake, TableId, TxBody, EMBER, MINE,
};

/// The pool's Embers at genesis.
const X0: Amount = 100_000 * EMBER;
/// The pool's MINE at genesis.
const Y0: Amount = 100_000_000 * MINE;
/// The first day's budget of Embers.
const BUDGET: Amount = 80_000 * EMBER / 365;

/// Tables open and accounts 1 to 4 with 1,000 MINE each, at the first hour of the day staking
/// opens (day 7). The pool is as at genesis.
fn staking() -> Chain {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4), (u(3), 4), (u(4), 4)]);
    c.open_staking();
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (X0, Y0));
    c
}

fn instruct(i: Instructions) -> TxBody {
    TxBody::Instruct(i)
}

fn stake(amount: Amount) -> TxBody {
    TxBody::Stake { amount, months: 0 }
}

/// The block's one `Instructed`.
fn instructed(effects: &[Effect]) -> Effect {
    the(effects, |e| {
        matches!(e, Effect::Instructed { .. }).then(|| e.clone())
    })
}

/// The block's one `EmbersInstructed`.
fn embers_instructed(effects: &[Effect]) -> Effect {
    the(effects, |e| {
        matches!(e, Effect::EmbersInstructed { .. }).then(|| e.clone())
    })
}

// ---- Setting them ----

#[test]
fn an_account_sets_its_own_instructions_and_a_new_set_replaces_the_old() {
    let mut c = staking();
    let first = Instructions {
        mining_stake_bps: 6_000,
        mining_swap_bps: 4_000,
        win_stake_bps: 2_000,
        win_swap_bps: 3_000,
        win_send_bps: 5_000,
        win_send_to: Some(u(2)),
        embers: EmberRule::SwapAt,
        embers_level: 1_500 * MINE,
        embers_then_stake: true,
        stake_months: 48,
    };
    let effects = c.run(u(1), instruct(first));
    assert_eq!(effects, vec![]);
    assert_eq!(c.s.accounts[&u(1)].instructions, first);
    assert_eq!(c.s.accounts[&u(2)].instructions, Instructions::default());
    c.run(u(1), instruct(Instructions::default()));
    assert_eq!(c.s.accounts[&u(1)].instructions, Instructions::default());
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
}

#[test]
fn instructions_whose_parts_pass_the_whole_or_that_name_the_account_itself_are_refused() {
    let mut c = staking();
    let bad = [
        Instructions {
            mining_stake_bps: 6_000,
            mining_swap_bps: 4_001,
            ..Instructions::default()
        },
        Instructions {
            win_stake_bps: 5_000,
            win_swap_bps: 3_000,
            win_send_bps: 2_001,
            win_send_to: Some(u(2)),
            ..Instructions::default()
        },
        // An allowance to oneself.
        Instructions {
            win_send_bps: 1_000,
            win_send_to: Some(u(1)),
            ..Instructions::default()
        },
        Instructions {
            win_send_to: Some(u(1)),
            ..Instructions::default()
        },
        // An allowance to nobody.
        Instructions {
            win_send_bps: 1,
            ..Instructions::default()
        },
        // A term past 48 months.
        Instructions {
            stake_months: 49,
            ..Instructions::default()
        },
    ];
    for i in bad {
        c.refuse_tx(u(1), instruct(i), Refusal::BadInstructions);
    }
    assert_eq!(c.s.accounts[&u(1)].instructions, Instructions::default());
    // Exactly the whole is allowed.
    c.run(
        u(1),
        instruct(Instructions {
            mining_stake_bps: 6_000,
            mining_swap_bps: 4_000,
            win_stake_bps: 5_000,
            win_swap_bps: 3_000,
            win_send_bps: 2_000,
            win_send_to: Some(u(2)),
            stake_months: 48,
            ..Instructions::default()
        }),
    );
}

#[test]
fn accounts_that_earn_no_embers_have_nothing_to_set() {
    let mut c = staking();
    c.refuse_tx(
        treasury(),
        instruct(Instructions::default()),
        Refusal::NotAllowed,
    );
    c.refuse_tx(
        bot(0),
        instruct(Instructions {
            mining_stake_bps: 1,
            ..Instructions::default()
        }),
        Refusal::NotAllowed,
    );
}

// ---- A mining share ----

#[test]
fn of_a_mining_share_the_part_set_is_staked_and_none_is_swapped_because_it_arrives_bound() {
    let mut c = staking();
    c.run(
        u(1),
        instruct(Instructions {
            mining_stake_bps: 5_000,
            mining_swap_bps: 2_500,
            ..Instructions::default()
        }),
    );
    let epoch = c.s.mining.next_epoch;
    let effects = c.mine(&[(u(1), minutes(0, 4))]);
    // 1,000 MINE arrive, bound: 500 staked, and the part set to be swapped stays, since mined
    // MINE cannot be traded before it has been through a public table (GDD 9.1, decision 67).
    assert_eq!(
        effects,
        vec![
            Effect::Instructed {
                account: u(1),
                arrived: 1_000 * MINE,
                staked: 500 * MINE,
                swapped: 0,
                sent: 0,
                kept: 500 * MINE,
            },
            Effect::Mined {
                epoch,
                miners: 1_000 * MINE,
                treasury: 1_000 * MINE,
                builders: 500 * MINE,
                shares: 4,
            },
        ]
    );
    // What the account already held is not touched: only what arrived is divided.
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
    assert_eq!(c.mined_of(u(1)), (500 * MINE, 0));
    assert_eq!(c.staked_of(u(1)), 500 * MINE);
    // The stake remembers that it is mined MINE: a stake earns but does not free.
    assert_eq!(c.s.stakes[&u(1)].bound, 500 * MINE);
    assert_eq!(c.embers_of(u(1)), 0);
    // It costs no transaction: the nonce is where the one instruction left it.
    assert_eq!(c.nonce_of(u(1)), 1);
}

#[test]
fn the_part_to_be_staked_is_kept_while_staking_is_shut() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.run(
        u(1),
        instruct(Instructions {
            mining_stake_bps: 5_000,
            mining_swap_bps: 2_500,
            ..Instructions::default()
        }),
    );
    let effects = c.mine(&[(u(1), minutes(0, 4))]);
    assert_eq!(
        instructed(&effects),
        Effect::Instructed {
            account: u(1),
            arrived: 1_000 * MINE,
            staked: 0,
            swapped: 0,
            sent: 0,
            kept: 1_000 * MINE,
        }
    );
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
    assert_eq!(c.mined_of(u(1)), (1_000 * MINE, 0));
    assert!(c.s.stakes.is_empty());
    assert_eq!(c.embers_of(u(1)), 0);
}

#[test]
fn an_instruction_never_moves_more_than_arrived() {
    let mut c = staking();
    c.run(
        u(1),
        instruct(Instructions {
            mining_stake_bps: 10_000,
            ..Instructions::default()
        }),
    );
    let effects = c.mine(&[(u(1), minutes(0, 1))]);
    assert_eq!(
        instructed(&effects),
        Effect::Instructed {
            account: u(1),
            arrived: 250 * MINE,
            staked: 250 * MINE,
            swapped: 0,
            sent: 0,
            kept: 0,
        }
    );
    // The 1,000 MINE it held before are all still there.
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
    assert_eq!(c.staked_of(u(1)), 250 * MINE);
    // Winnings are not a mining share: the mining parts do not act on them, nor the other way.
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    let effects = c.settle(0, vec![196 * MINE / 100, 0]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::Instructed { .. })),
        0
    );
    assert_eq!(c.staked_of(u(1)), 250 * MINE);
}

// ---- Winnings ----

#[test]
fn of_winnings_the_parts_set_are_staked_swapped_and_sent_as_an_allowance() {
    let mut c = staking();
    c.run(
        u(1),
        instruct(Instructions {
            win_stake_bps: 2_000,
            win_swap_bps: 3_000,
            win_send_bps: 1_000,
            win_send_to: Some(u(3)),
            ..Instructions::default()
        }),
    );
    c.seat(0, 1, batched(1), &[u(1), u(2)]);
    let effects = c.settle(0, vec![196 * MINE / 10, 0]);
    // 19.6 MINE arrive: 3.92 staked, 5.88 swapped, 1.96 sent, 7.84 kept.
    let swapped = 588 * MINE / 100;
    let fee = swapped / 400;
    let net = swapped - fee;
    let bought = ratio(net, X0, Y0 + net);
    assert_eq!(
        effects,
        vec![
            Effect::Instructed {
                account: u(1),
                arrived: 196 * MINE / 10,
                staked: 392 * MINE / 100,
                swapped,
                sent: 196 * MINE / 100,
                kept: 784 * MINE / 100,
            },
            Effect::TablePaid {
                table: TableId(0),
                pool: 20 * MINE,
                paid: 196 * MINE / 10,
                burned: 2 * MINE / 10,
                places: MINE / 10,
                stakers: MINE / 10,
                fault: false,
            },
            Effect::BatchCleared {
                mine_in: net,
                embers_in: 0,
                mine_out: 0,
                embers_out: bought,
                fee_mine: fee,
                fee_embers: 0,
                cleared: 1,
                unmet: 0,
            },
        ]
    );
    assert_eq!(c.mine_of(u(1)), 990 * MINE + 784 * MINE / 100);
    assert_eq!(c.staked_of(u(1)), 392 * MINE / 100);
    assert_eq!(c.embers_of(u(1)), bought);
    assert_eq!(c.mine_of(u(3)), 1_000 * MINE + 196 * MINE / 100);
    // The loser was paid nothing, so nothing of its was instructed.
    assert_eq!(c.mine_of(u(2)), 990 * MINE);
}

#[test]
fn an_allowance_to_an_account_that_does_not_exist_or_to_a_service_key_stays_with_the_winner() {
    let mut c = staking();
    c.ok(c.txs(&[
        (
            u(1),
            instruct(Instructions {
                win_send_bps: 5_000,
                win_send_to: Some(u(77)),
                ..Instructions::default()
            }),
        ),
        (
            u(2),
            instruct(Instructions {
                win_send_bps: 5_000,
                win_send_to: Some(bot(0)),
                ..Instructions::default()
            }),
        ),
    ]));
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    let effects = c.settle(0, vec![98 * MINE / 100, 98 * MINE / 100]);
    for n in [1, 2] {
        assert!(effects.contains(&Effect::Instructed {
            account: u(n),
            arrived: 98 * MINE / 100,
            staked: 0,
            swapped: 0,
            sent: 0,
            kept: 98 * MINE / 100,
        }));
        assert_eq!(c.mine_of(u(n)), 999 * MINE + 98 * MINE / 100);
    }
    assert!(!c.s.accounts.contains_key(&u(77)));
    assert_eq!(c.mine_of(bot(0)), 0);
}

#[test]
fn a_session_keys_winnings_follow_its_owners_instructions() {
    let mut c = staking();
    c.ok(c.txs(&[
        (
            u(1),
            instruct(Instructions {
                win_stake_bps: 10_000,
                ..Instructions::default()
            }),
        ),
        (
            u(1),
            TxBody::Delegate {
                key: u(50),
                budget: 10 * MINE,
                expires_epoch: u64::MAX,
                agent_bps: 0,
            },
        ),
    ]));
    c.seat(0, 1, batched(1), &[u(50), u(2)]);
    let effects = c.settle(0, vec![196 * MINE / 10, 0]);
    assert_eq!(
        instructed(&effects),
        Effect::Instructed {
            account: u(1),
            arrived: 196 * MINE / 10,
            staked: 196 * MINE / 10,
            swapped: 0,
            sent: 0,
            kept: 0,
        }
    );
    assert_eq!(c.staked_of(u(1)), 196 * MINE / 10);
    assert_eq!(c.mine_of(u(1)), 990 * MINE);
    assert_eq!(c.mine_of(u(50)), 0);
}

// ---- Embers ----

/// Account 1 the only staker, with 100 MINE staked and these instructions, on day 7.
fn lone_staker(i: Instructions) -> Chain {
    let mut c = staking();
    c.ok(c.txs(&[(u(1), stake(100 * MINE)), (u(1), instruct(i))]));
    c
}

#[test]
fn embers_are_held_unless_the_account_says_otherwise() {
    let mut c = lone_staker(Instructions::default());
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        count(&effects, |e| matches!(
            e,
            Effect::EmbersInstructed { .. } | Effect::BatchCleared { .. }
        )),
        0
    );
    assert_eq!(c.embers_of(u(1)), BUDGET);
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
}

#[test]
fn embers_set_to_be_swapped_are_sold_in_the_block_they_are_paid() {
    let mut c = lone_staker(Instructions {
        embers: EmberRule::Swap,
        ..Instructions::default()
    });
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        embers_instructed(&effects),
        Effect::EmbersInstructed {
            account: u(1),
            arrived: BUDGET,
            swapped: BUDGET,
            waiting: 0,
            kept: 0,
        }
    );
    let fee = BUDGET * 25 / 10_000;
    let net = BUDGET - fee;
    let paid = ratio(net, Y0, X0 + net);
    assert_eq!(
        batch_cleared(&effects),
        Effect::BatchCleared {
            mine_in: 0,
            embers_in: net,
            mine_out: paid,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: fee,
            cleared: 1,
            unmet: 0,
        }
    );
    assert_eq!((c.embers_of(u(1)), c.mine_of(u(1))), (0, 900 * MINE + paid));
    assert_eq!(c.staked_of(u(1)), 100 * MINE);
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (X0 + net, Y0 - paid));
    assert_eq!(c.s.revenue.embers_today, fee);
    // About 218,000 MINE for the day's 219 Embers.
    assert!(paid > 217_000 * MINE && paid < 219_000 * MINE);
}

#[test]
fn mine_bought_with_embers_is_then_staked_when_the_account_says_so() {
    let mut c = lone_staker(Instructions {
        embers: EmberRule::Swap,
        embers_then_stake: true,
        ..Instructions::default()
    });
    c.goto(8, 23, vec![]);
    let net = BUDGET - BUDGET * 25 / 10_000;
    let paid = ratio(net, Y0, X0 + net);
    assert_eq!((c.embers_of(u(1)), c.mine_of(u(1))), (0, 900 * MINE));
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 100 * MINE + paid,
            leaving: 0,
            leave_day: 0,
            months: 0,
            lock_end_day: 0,
            bound: 0,
        }
    );
}

#[test]
fn embers_set_to_be_swapped_at_a_level_are_left_as_the_accounts_waiting_swap() {
    let mut c = lone_staker(Instructions {
        embers: EmberRule::SwapAt,
        embers_level: 2_000 * MINE,
        ..Instructions::default()
    });
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        embers_instructed(&effects),
        Effect::EmbersInstructed {
            account: u(1),
            arrived: BUDGET,
            swapped: 0,
            waiting: BUDGET,
            kept: 0,
        }
    );
    // The price is 1,000 MINE an Ember, under the level: nothing is sold.
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::BatchCleared { .. })),
        0
    );
    assert_eq!(c.embers_of(u(1)), 0);
    assert_eq!(
        c.s.waiting[&u(1)],
        Waiting {
            sell: Asset::Ember,
            amount: BUDGET,
            // 2,000 MINE for each Ember.
            min_out: 2_000 * BUDGET,
            then_stake: false,
            price_key: 2_000 * MINE,
        }
    );
    // The next day's Embers are added to the same waiting swap, at the same level.
    let second = (80_000 * EMBER - BUDGET) / 365;
    let effects = c.goto(9, 23, vec![]);
    assert_eq!(
        embers_instructed(&effects),
        Effect::EmbersInstructed {
            account: u(1),
            arrived: second,
            swapped: 0,
            waiting: second,
            kept: 0,
        }
    );
    assert_eq!(c.s.waiting.len(), 1);
    assert_eq!(c.s.waiting[&u(1)].amount, BUDGET + second);
    assert_eq!(c.s.waiting[&u(1)].min_out, 2_000 * (BUDGET + second));
    // The account can take them back like any waiting swap.
    c.run(u(1), TxBody::CancelWaiting);
    assert_eq!(c.embers_of(u(1)), BUDGET + second);
}

#[test]
fn embers_set_to_be_swapped_at_a_level_the_price_already_meets_are_sold_at_once() {
    let mut c = lone_staker(Instructions {
        embers: EmberRule::SwapAt,
        embers_level: 900 * MINE,
        ..Instructions::default()
    });
    let effects = c.goto(8, 23, vec![]);
    let net = BUDGET - BUDGET * 25 / 10_000;
    let paid = ratio(net, Y0, X0 + net);
    assert!(paid >= 900 * BUDGET);
    assert_eq!(
        embers_instructed(&effects),
        Effect::EmbersInstructed {
            account: u(1),
            arrived: BUDGET,
            swapped: 0,
            waiting: BUDGET,
            kept: 0,
        }
    );
    assert_eq!((c.embers_of(u(1)), c.mine_of(u(1))), (0, 900 * MINE + paid));
    assert!(c.s.waiting.is_empty());
}

#[test]
fn embers_stay_put_when_the_accounts_one_waiting_swap_sells_mine() {
    let mut c = lone_staker(Instructions {
        embers: EmberRule::SwapAt,
        embers_level: 2_000 * MINE,
        ..Instructions::default()
    });
    c.run(
        u(1),
        TxBody::SetWaiting {
            sell: Asset::Mine,
            amount: 10 * MINE,
            min_out: EMBER,
            then_stake: false,
        },
    );
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        embers_instructed(&effects),
        Effect::EmbersInstructed {
            account: u(1),
            arrived: BUDGET,
            swapped: 0,
            waiting: 0,
            kept: BUDGET,
        }
    );
    assert_eq!(c.embers_of(u(1)), BUDGET);
    assert_eq!(c.s.waiting[&u(1)].sell, Asset::Mine);
}

#[test]
fn a_waiting_sale_of_embers_can_have_its_mine_staked() {
    let mut c = staking();
    c.run(u(2), swap(Asset::Mine, 500 * MINE, 0));
    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let mine = c.mine_of(u(2));
    // A tenth of an Ember for any price at all: the price already meets it, so it is made in
    // this block's batch.
    let effects = c.run(
        u(2),
        TxBody::SetWaiting {
            sell: Asset::Ember,
            amount: EMBER / 10,
            min_out: 1,
            then_stake: true,
        },
    );
    let fee = EMBER / 10 / 400;
    let net = EMBER / 10 - fee;
    let paid = ratio(net, y, x + net);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 0,
            embers_in: net,
            mine_out: paid,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: fee,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!(c.staked_of(u(2)), paid);
    assert_eq!(c.mine_of(u(2)), mine);
    assert!(c.s.waiting.is_empty());
}

// ---- The term an instruction carries ----

#[test]
fn a_stake_made_by_instruction_carries_no_term_before_the_window_and_the_instructions_term_in_it() {
    let mut c = staking();
    c.run(
        u(1),
        instruct(Instructions {
            mining_stake_bps: 10_000,
            stake_months: 12,
            ..Instructions::default()
        }),
    );
    c.mine(&[(u(1), minutes(0, 1))]);
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 250 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 0,
            lock_end_day: 0,
            bound: 250 * MINE,
        }
    );
    c.goto(1_430, 0, vec![]);
    c.mine(&[(u(1), minutes(0, 1))]);
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 500 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 12,
            lock_end_day: 0,
            bound: 500 * MINE,
        }
    );
}

#[test]
fn after_the_crossing_an_instruction_to_stake_carries_its_term_and_without_one_the_mine_is_kept() {
    let mut c = staking();
    c.ok(c.txs(&[
        (
            u(1),
            instruct(Instructions {
                mining_stake_bps: 10_000,
                mining_swap_bps: 0,
                stake_months: 6,
                ..Instructions::default()
            }),
        ),
        (
            u(2),
            instruct(Instructions {
                mining_stake_bps: 5_000,
                mining_swap_bps: 5_000,
                ..Instructions::default()
            }),
        ),
    ]));
    c.goto(1_460, 0, vec![]);
    assert!(c.s.ending.done);
    let effects = c.mine(&[(u(1), minutes(0, 1)), (u(2), minutes(1, 1))]);
    assert!(effects.contains(&Effect::Instructed {
        account: u(1),
        arrived: 250 * MINE,
        staked: 250 * MINE,
        swapped: 0,
        sent: 0,
        kept: 0,
    }));
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 250 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 6,
            lock_end_day: 1_460 + 180,
            bound: 250 * MINE,
        }
    );
    // No term to carry, and no Ember left to buy: all of it is kept.
    assert!(effects.contains(&Effect::Instructed {
        account: u(2),
        arrived: 250 * MINE,
        staked: 0,
        swapped: 0,
        sent: 0,
        kept: 250 * MINE,
    }));
    assert!(!c.s.stakes.contains_key(&u(2)));
    assert_eq!(c.credited_of(u(2)), 1_250 * MINE);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::BatchCleared { .. })),
        0
    );
    // Adding to the lock by instruction keeps its end.
    c.goto(1_470, 0, vec![]);
    c.mine(&[(u(1), minutes(0, 1))]);
    assert_eq!(
        (c.staked_of(u(1)), c.s.stakes[&u(1)].lock_end_day),
        (500 * MINE, 1_460 + 180)
    );
}
