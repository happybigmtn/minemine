//! Staking, the window, the crossing, locks, weight, and the day's payment of revenue and Embers
//! (GDD 9.5 "The rule", 9.6, 9.7, 9.9; invariants 11 and 12), one rule a test.

mod common;

use common::*;
use mine_kernel::{
    weight, AccountId, Amount, Asset, Effect, Params, Refusal, Stake, TxBody, EMBER, MINE,
};

/// The first day's budget of Embers: one part in 365 of the 80,000 not yet paid.
const BUDGET: Amount = 219_178_082_191_780_821_917;

fn stake(amount: Amount, months: u8) -> TxBody {
    TxBody::Stake { amount, months }
}

fn unstake(amount: Amount) -> TxBody {
    TxBody::Unstake { amount }
}

/// Tables open and accounts 1 to 4 with 1,000 MINE each, at the first hour of the day staking
/// opens: day 7 on the settled parameters.
fn staking() -> Chain {
    staking_with(settled())
}

fn staking_with(params: Params) -> Chain {
    let mut c = Chain::new(params);
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4), (u(3), 4), (u(4), 4)]);
    c.open_staking();
    c
}

/// A heat at the lowest tier between two accounts, which leaves 0.01 MINE for stakers and earns
/// nobody credits or Embers.
fn lowest_heat(c: &mut Chain, table: u64, a: AccountId, b: AccountId) {
    c.seat(table, 1, LOWEST, &[a, b]);
    c.settle(table, vec![98 * MINE / 100, 98 * MINE / 100]);
}

/// A heat at the 10 MINE tier between two accounts: 0.1 MINE for stakers, 10 rake credits each,
/// and 0.2 MINE of rake counted for each.
fn batched_heat(c: &mut Chain, table: u64, a: AccountId, b: AccountId) {
    c.seat(table, 1, batched(1), &[a, b]);
    c.settle(table, vec![98 * MINE / 10, 98 * MINE / 10]);
}

// ---- Opening ----

#[test]
fn the_first_budget_is_219_embers() {
    assert_eq!(BUDGET, 80_000 * EMBER / 365);
    assert_eq!(BUDGET / EMBER, 219);
}

#[test]
fn staking_is_shut_until_seven_days_after_tables_open() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4)]);
    assert_eq!((c.s.day, c.s.opened.tables_day), (0, 1));
    c.refuse_tx(u(1), stake(100 * MINE, 0), Refusal::StakingShut);
    let effects = c.goto(6, 23, vec![]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::Opened(_))), 0);
    c.refuse_tx(u(1), stake(100 * MINE, 0), Refusal::StakingShut);
    let effects = c.goto(7, 0, vec![]);
    assert_eq!(count(&effects, |e| *e == Effect::Opened(3)), 1);
    assert!(c.s.opened.staking);
    c.run(u(1), stake(100 * MINE, 0));
    assert_eq!(c.staked_of(u(1)), 100 * MINE);
}

// ---- Incubation: no term, and a notice to leave ----

#[test]
fn during_incubation_a_stake_has_no_term() {
    let mut c = staking();
    let effects = c.run(u(1), stake(100 * MINE, 0));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 100 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 0,
            lock_end_day: 0,
        }
    );
    c.run(u(1), stake(50 * MINE, 0));
    assert_eq!(c.staked_of(u(1)), 150 * MINE);
    assert_eq!(c.mine_of(u(1)), 850 * MINE);
    // A term cannot be named outside the window, and never one past 48 months.
    c.refuse_tx(u(1), stake(MINE, 1), Refusal::BadTerm);
    c.refuse_tx(u(1), stake(MINE, 48), Refusal::BadTerm);
    c.refuse_tx(u(1), stake(MINE, 49), Refusal::BadTerm);
    c.refuse_tx(u(2), stake(MINE, 12), Refusal::BadTerm);
    assert!(!c.s.stakes.contains_key(&u(2)));
}

#[test]
fn a_stake_of_nothing_or_of_more_than_is_held_is_refused() {
    let mut c = staking();
    c.refuse_tx(u(1), stake(0, 0), Refusal::ZeroAmount);
    c.refuse_tx(u(1), stake(1_000 * MINE + 1, 0), Refusal::Insufficient);
    assert!(c.s.stakes.is_empty());
    c.run(u(1), stake(1_000 * MINE, 0));
    assert_eq!(c.mine_of(u(1)), 0);
}

#[test]
fn the_projects_service_keys_cannot_stake() {
    let mut c = staking();
    for key in [bot(0), fleet(0), faucet_operator()] {
        c.refuse_tx(key, stake(MINE, 0), Refusal::NotAllowed);
    }
}

#[test]
fn a_stake_leaves_on_thirty_days_notice() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    let effects = c.run(u(1), unstake(40 * MINE));
    assert_eq!(effects, vec![]);
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 60 * MINE,
            leaving: 40 * MINE,
            leave_day: 37,
            months: 0,
            lock_end_day: 0,
        }
    );
    // Not before its notice has run: the last hour of day 36 is too early.
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
    c.goto(36, 22, vec![]);
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
    assert_eq!(c.s.stakes[&u(1)].leaving, 40 * MINE);
    c.goto(37, 0, vec![]);
    assert_eq!(c.mine_of(u(1)), 940 * MINE);
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 60 * MINE,
            leaving: 0,
            leave_day: 37,
            months: 0,
            lock_end_day: 0,
        }
    );
}

#[test]
fn a_stake_withdrawn_whole_is_gone_once_its_notice_has_run() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    c.run(u(1), unstake(100 * MINE));
    assert_eq!(
        (c.staked_of(u(1)), c.s.stakes[&u(1)].leaving),
        (0, 100 * MINE)
    );
    c.goto(37, 0, vec![]);
    assert!(!c.s.stakes.contains_key(&u(1)));
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
}

/// The kernel keeps one day of return for everything a stake has on notice, so a later notice
/// restarts the wait for what was already leaving. It is never returned earlier than the design's
/// notice, and may be returned later; `LANE-REPORT.md` lists this as a simplification to rule on.
#[test]
fn a_later_notice_restarts_the_wait_for_everything_on_notice() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    c.run(u(1), unstake(40 * MINE));
    c.goto(10, 0, vec![]);
    c.run(u(1), unstake(10 * MINE));
    // Notice was given for 40 MINE on day 7 and for 10 more on day 10: all 50 return on day 40.
    c.goto(37, 0, vec![]);
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
    c.goto(40, 0, vec![]);
    assert_eq!(c.mine_of(u(1)), 950 * MINE);
}

#[test]
fn notice_can_be_given_only_on_what_is_staked() {
    let mut c = staking();
    c.refuse_tx(u(1), unstake(MINE), Refusal::NoStake);
    c.run(u(1), stake(100 * MINE, 0));
    c.refuse_tx(u(1), unstake(100 * MINE + 1), Refusal::NoStake);
    c.refuse_tx(u(1), unstake(0), Refusal::ZeroAmount);
    c.run(u(1), unstake(100 * MINE));
    // What is already leaving cannot be given notice again.
    c.refuse_tx(u(1), unstake(1), Refusal::NoStake);
    assert_eq!(c.s.stakes[&u(1)].leaving, 100 * MINE);
}

// ---- The window ----

#[test]
fn the_window_opens_thirty_days_before_the_backstop_and_not_an_hour_sooner() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    let choose = TxBody::ChooseTerm { months: 12 };
    c.refuse_tx(u(1), choose.clone(), Refusal::NotInWindow);
    // The backstop is epoch 35,040, the first hour of day 1,460; the window is the 720 epochs before it.
    c.goto(1_429, 23, vec![]);
    assert_eq!(c.s.epoch, 35_040 - 721);
    c.refuse_tx(u(1), choose.clone(), Refusal::NotInWindow);
    c.refuse_tx(u(1), stake(MINE, 12), Refusal::BadTerm);
    c.goto(1_430, 0, vec![]);
    let effects = c.run(u(1), choose);
    assert_eq!(effects, vec![]);
    assert_eq!(c.s.stakes[&u(1)].months, 12);
    assert_eq!(
        c.s.stakes[&u(1)].lock_end_day,
        0,
        "the term does not run before the crossing"
    );
}

#[test]
fn in_the_window_a_term_of_one_to_forty_eight_months_is_chosen_and_cannot_be_shortened() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    c.goto(1_430, 0, vec![]);
    c.refuse_tx(u(1), TxBody::ChooseTerm { months: 0 }, Refusal::BadTerm);
    c.refuse_tx(u(1), TxBody::ChooseTerm { months: 49 }, Refusal::BadTerm);
    c.run(u(1), TxBody::ChooseTerm { months: 1 });
    c.run(u(1), TxBody::ChooseTerm { months: 12 });
    c.refuse_tx(
        u(1),
        TxBody::ChooseTerm { months: 11 },
        Refusal::LockShortened,
    );
    // The same term again is not shorter.
    c.run(u(1), TxBody::ChooseTerm { months: 12 });
    c.run(u(1), TxBody::ChooseTerm { months: 48 });
    assert_eq!(c.s.stakes[&u(1)].months, 48);
    // Nor by staking more with a shorter term.
    c.refuse_tx(u(1), stake(MINE, 47), Refusal::LockShortened);
    assert_eq!(c.staked_of(u(1)), 100 * MINE);
}

#[test]
fn a_term_can_be_chosen_only_for_a_stake() {
    let mut c = staking();
    c.run(u(2), stake(100 * MINE, 0));
    c.run(u(2), unstake(100 * MINE));
    c.goto(1_430, 0, vec![]);
    c.refuse_tx(u(1), TxBody::ChooseTerm { months: 12 }, Refusal::NoStake);
    // Account 2's stake left on day 37; a stake wholly on notice would be no stake either.
    assert!(!c.s.stakes.contains_key(&u(2)));
    c.refuse_tx(u(2), TxBody::ChooseTerm { months: 12 }, Refusal::NoStake);
    c.run(u(3), stake(10 * MINE, 0));
    c.run(u(3), unstake(10 * MINE));
    c.refuse_tx(u(3), TxBody::ChooseTerm { months: 12 }, Refusal::NoStake);
}

#[test]
fn in_the_window_a_stake_may_name_the_term_it_will_carry() {
    let mut c = staking();
    c.goto(1_430, 0, vec![]);
    c.run(u(1), stake(100 * MINE, 24));
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 100 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 24,
            lock_end_day: 0,
        }
    );
    // Staking more with no term named keeps the one chosen.
    c.run(u(1), stake(50 * MINE, 0));
    assert_eq!(
        (c.staked_of(u(1)), c.s.stakes[&u(1)].months),
        (150 * MINE, 24)
    );
    c.run(u(1), stake(50 * MINE, 36));
    assert_eq!(
        (c.staked_of(u(1)), c.s.stakes[&u(1)].months),
        (200 * MINE, 36)
    );
    // A stake may still be made with no term; it will leave at the crossing.
    c.run(u(2), stake(100 * MINE, 0));
    assert_eq!(c.s.stakes[&u(2)].months, 0);
}

// ---- The crossing ----

/// At the first hour of the crossing (day 1,460): account 1 chose 12 months for 100 MINE, account 2
/// chose nothing for 100 MINE, account 3 chose 48 months for 100 MINE. No day was paid on the way,
/// so nobody holds an Ember and the last batch pays nothing.
fn crossed() -> Chain {
    let mut c = staking();
    c.ok(c.txs(&[
        (u(1), stake(100 * MINE, 0)),
        (u(2), stake(100 * MINE, 0)),
        (u(3), stake(100 * MINE, 0)),
    ]));
    c.goto(1_430, 0, vec![]);
    c.ok(c.txs(&[
        (u(1), TxBody::ChooseTerm { months: 12 }),
        (u(3), TxBody::ChooseTerm { months: 48 }),
    ]));
    c.goto(1_459, 22, vec![]);
    assert!(!c.s.ending.done);
    assert_eq!(c.staked_of(u(2)), 100 * MINE);
    let effects = c.goto(1_460, 0, vec![]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::LastBatch { .. })),
        1
    );
    assert!(c.s.ending.done);
    c
}

#[test]
fn at_the_crossing_chosen_terms_begin_to_count_down_and_a_stake_that_chose_nothing_leaves() {
    let c = crossed();
    assert_eq!(c.s.ending.crossing_day, 1_460);
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 100 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 12,
            // Twelve months of thirty days from the crossing.
            lock_end_day: 1_460 + 360,
        }
    );
    assert_eq!(c.s.stakes[&u(3)].lock_end_day, 1_460 + 1_440);
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
    // The stake with no term is back in its owner's account, whole.
    assert!(!c.s.stakes.contains_key(&u(2)));
    assert_eq!(c.mine_of(u(2)), 1_000 * MINE);
}

#[test]
fn after_the_crossing_a_stake_does_not_leave_on_notice() {
    let mut c = crossed();
    c.refuse_tx(u(1), unstake(MINE), Refusal::Locked);
    c.refuse_tx(u(1), unstake(100 * MINE), Refusal::Locked);
    assert_eq!(c.staked_of(u(1)), 100 * MINE);
}

#[test]
fn a_lock_is_returned_when_it_ends_and_not_a_day_before() {
    let mut c = crossed();
    c.goto(1_819, 22, vec![]);
    assert_eq!(
        (c.staked_of(u(1)), c.mine_of(u(1))),
        (100 * MINE, 900 * MINE)
    );
    c.goto(1_820, 0, vec![]);
    assert!(!c.s.stakes.contains_key(&u(1)));
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
    // The 48-month lock is still running.
    assert_eq!(c.staked_of(u(3)), 100 * MINE);
}

#[test]
fn a_lock_can_be_extended_and_never_shortened() {
    let mut c = crossed();
    c.goto(1_470, 0, vec![]);
    // Six months from today would end before the lock does.
    c.refuse_tx(
        u(1),
        TxBody::ExtendLock { months: 6 },
        Refusal::LockShortened,
    );
    // Twelve months from today ends ten days later than it did.
    let effects = c.run(u(1), TxBody::ExtendLock { months: 12 });
    assert_eq!(effects, vec![]);
    assert_eq!(c.s.stakes[&u(1)].lock_end_day, 1_470 + 360);
    c.refuse_tx(
        u(1),
        TxBody::ExtendLock { months: 11 },
        Refusal::LockShortened,
    );
    c.run(u(1), TxBody::ExtendLock { months: 48 });
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 100 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 48,
            lock_end_day: 1_470 + 1_440,
        }
    );
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
}

#[test]
fn a_lock_is_extended_by_one_to_forty_eight_months_only_after_the_crossing_and_only_on_a_stake() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    c.refuse_tx(u(1), TxBody::ExtendLock { months: 12 }, Refusal::BadTerm);
    let mut c = crossed();
    c.refuse_tx(u(1), TxBody::ExtendLock { months: 0 }, Refusal::BadTerm);
    c.refuse_tx(u(1), TxBody::ExtendLock { months: 49 }, Refusal::BadTerm);
    c.refuse_tx(u(2), TxBody::ExtendLock { months: 12 }, Refusal::NoStake);
    assert_eq!(c.s.stakes[&u(1)].lock_end_day, 1_460 + 360);
}

#[test]
fn after_the_crossing_a_new_stake_needs_a_term_and_is_locked_for_it() {
    let mut c = crossed();
    c.goto(1_465, 0, vec![]);
    c.refuse_tx(u(2), stake(100 * MINE, 0), Refusal::BadTerm);
    c.refuse_tx(u(2), stake(100 * MINE, 49), Refusal::BadTerm);
    let effects = c.run(u(2), stake(100 * MINE, 3));
    assert_eq!(effects, vec![]);
    assert_eq!(
        c.s.stakes[&u(2)],
        Stake {
            staked: 100 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 3,
            lock_end_day: 1_465 + 90,
        }
    );
    c.goto(1_465 + 89, 0, vec![]);
    assert_eq!(c.mine_of(u(2)), 900 * MINE);
    c.goto(1_465 + 90, 0, vec![]);
    assert_eq!(c.mine_of(u(2)), 1_000 * MINE);
}

#[test]
fn adding_to_a_lock_keeps_its_end_or_moves_it_later() {
    let mut c = crossed();
    c.goto(1_470, 0, vec![]);
    c.run(u(1), stake(50 * MINE, 0));
    assert_eq!(
        (c.staked_of(u(1)), c.s.stakes[&u(1)].lock_end_day),
        (150 * MINE, 1_460 + 360)
    );
    c.refuse_tx(u(1), stake(50 * MINE, 11), Refusal::LockShortened);
    c.run(u(1), stake(50 * MINE, 24));
    assert_eq!(
        c.s.stakes[&u(1)],
        Stake {
            staked: 200 * MINE,
            leaving: 0,
            leave_day: 0,
            months: 24,
            lock_end_day: 1_470 + 720,
        }
    );
}

// ---- Weight ----

#[test]
fn weight_in_incubation_is_the_stake_plus_rake_credits_up_to_the_stake_again() {
    let mut c = staking();
    batched_heat(&mut c, 0, u(1), u(3));
    c.ok(c.txs(&[
        (u(1), stake(100 * MINE, 0)),
        (u(2), stake(100 * MINE, 0)),
        (u(3), stake(5 * MINE, 0)),
    ]));
    let of = |c: &Chain, n: u8| weight(&c.s, &u(n), &c.s.stakes[&u(n)]);
    // 10 credits on 100 MINE: a boost of 1.1.
    assert_eq!(of(&c, 1), 110 * MINE);
    // No credits: the stake.
    assert_eq!(of(&c, 2), 100 * MINE);
    // 10 credits on 5 MINE: the boost stops at 2.
    assert_eq!(of(&c, 3), 10 * MINE);
    // What is leaving weighs nothing.
    c.run(u(2), unstake(25 * MINE));
    assert_eq!(of(&c, 2), 75 * MINE);
}

#[test]
fn weight_after_the_crossing_is_multiplied_by_the_months_left_on_the_lock() {
    let mut c = crossed();
    let of = |c: &Chain, n: u8| weight(&c.s, &u(n), &c.s.stakes[&u(n)]);
    assert_eq!(of(&c, 1), 12 * 100 * MINE);
    assert_eq!(of(&c, 3), 48 * 100 * MINE);
    // 331 days left is still a twelfth month begun; 330 is eleven.
    c.goto(1_489, 0, vec![]);
    assert_eq!(of(&c, 1), 12 * 100 * MINE);
    c.goto(1_490, 0, vec![]);
    assert_eq!(of(&c, 1), 11 * 100 * MINE);
    assert_eq!(of(&c, 3), 47 * 100 * MINE);
    // Extending restores it.
    c.run(u(1), TxBody::ExtendLock { months: 48 });
    assert_eq!(of(&c, 1), 48 * 100 * MINE);
    // In its last month a lock still weighs once.
    c.goto(1_490 + 1_439, 0, vec![]);
    assert_eq!(of(&c, 1), 100 * MINE);
}

// ---- The day's payment: MINE ----

#[test]
fn a_days_revenue_and_embers_are_divided_among_stakes_by_weight() {
    let mut c = staking();
    c.ok(c.txs(&[(u(1), stake(300 * MINE, 0)), (u(2), stake(100 * MINE, 0))]));
    lowest_heat(&mut c, 0, u(3), u(4));
    assert_eq!(c.s.revenue.mine_today, MINE / 100);
    // The day closes at midnight and is paid in the next day's last hour when no beacon drew one.
    let effects = c.goto(8, 22, vec![]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::DayPaid { .. })), 0);
    let effects = c.goto(8, 23, vec![]);
    let to_a = BUDGET * 3 / 4;
    let to_b = BUDGET / 4;
    assert_eq!(
        (to_a, to_b),
        (164_383_561_643_835_616_437, 54_794_520_547_945_205_479)
    );
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: MINE / 100,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: to_a + to_b,
        }
    );
    assert_eq!(c.mine_of(u(1)), 700 * MINE + 75 * MINE / 10_000);
    assert_eq!(c.mine_of(u(2)), 900 * MINE + 25 * MINE / 10_000);
    assert_eq!((c.embers_of(u(1)), c.embers_of(u(2))), (to_a, to_b));
    // What was paid left the Embers not yet paid; the unit rounding left stays there.
    assert_eq!(c.s.incentives, 80_000 * EMBER - to_a - to_b);
    assert_eq!((c.s.revenue.mine_closed, c.s.revenue.mine_today), (0, 0));
    assert!(!c.s.revenue.pending);
}

#[test]
fn the_next_days_budget_is_one_part_in_365_of_what_is_still_unpaid() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: 0,
            mine_paid: 0,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET,
        }
    );
    let second = (80_000 * EMBER - BUDGET) / 365;
    let effects = c.goto(9, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: 0,
            mine_paid: 0,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: second,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: second,
        }
    );
    assert_eq!(c.embers_of(u(1)), BUDGET + second);
    assert_eq!(c.s.incentives, 80_000 * EMBER - BUDGET - second);
}

#[test]
fn a_stake_on_notice_earns_nothing_while_it_leaves() {
    let mut c = staking();
    c.ok(c.txs(&[
        (u(1), stake(100 * MINE, 0)),
        (u(1), unstake(75 * MINE)),
        (u(2), stake(75 * MINE, 0)),
    ]));
    lowest_heat(&mut c, 0, u(3), u(4));
    c.goto(8, 23, vec![]);
    // Weights 25 and 75.
    assert_eq!(c.mine_of(u(1)), 900 * MINE + 25 * MINE / 10_000);
    assert_eq!(c.mine_of(u(2)), 925 * MINE + 75 * MINE / 10_000);
    assert_eq!(
        (c.embers_of(u(1)), c.embers_of(u(2))),
        (BUDGET / 4, BUDGET * 3 / 4)
    );
}

#[test]
fn revenue_taken_before_staking_opened_waits_and_is_paid_with_the_first_payment() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4), (u(3), 4), (u(4), 4)]);
    lowest_heat(&mut c, 0, u(3), u(4));
    // Days close with nobody to pay: nothing is paid, nothing is lost.
    let effects = c.goto(3, 23, vec![]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::DayPaid { .. })), 0);
    assert_eq!(c.s.revenue.mine_closed, MINE / 100);
    assert_eq!(c.s.incentives, 80_000 * EMBER);
    c.goto(7, 0, vec![]);
    c.run(u(1), stake(100 * MINE, 0));
    let effects = c.goto(7, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: MINE / 100,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET,
        }
    );
    assert_eq!(c.mine_of(u(1)), 900 * MINE + MINE / 100);
}

#[test]
fn a_day_with_nobody_staked_carries_its_revenue_and_leaves_its_embers_unpaid() {
    let mut c = staking();
    lowest_heat(&mut c, 0, u(3), u(4));
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: 0,
            mine_treasury: 0,
            mine_carried: MINE / 100,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: 0,
        }
    );
    assert_eq!(c.s.revenue.mine_today, MINE / 100);
    assert_eq!(c.s.incentives, 80_000 * EMBER);
    // The next day's staker receives it.
    c.goto(9, 0, vec![]);
    c.run(u(1), stake(MINE, 0));
    let effects = c.goto(10, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: MINE / 100,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET,
        }
    );
    assert_eq!(c.mine_of(u(1)), 999 * MINE + MINE / 100);
}

#[test]
fn what_division_by_weight_leaves_over_is_carried_to_the_next_day() {
    let mut c = staking();
    c.ok(c.txs(&[
        (u(1), stake(100 * MINE, 0)),
        (u(2), stake(100 * MINE, 0)),
        (u(3), stake(100 * MINE, 0)),
    ]));
    lowest_heat(&mut c, 0, u(3), u(4));
    let effects = c.goto(8, 23, vec![]);
    // 0.01 MINE in three: one unit is left.
    let each = MINE / 100 / 3;
    assert_eq!(MINE / 100 - 3 * each, 1);
    let each_embers = BUDGET / 3;
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: 3 * each,
            mine_treasury: 0,
            mine_carried: 1,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: 3 * each_embers,
        }
    );
    assert_eq!(c.s.revenue.mine_today, 1);
    assert_eq!(c.mine_of(u(1)), 900 * MINE + each);
    assert_eq!(c.s.incentives, 80_000 * EMBER - 3 * each_embers);
}

#[test]
fn the_days_payment_lands_at_the_hour_the_beacon_drew() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    lowest_heat(&mut c, 0, u(3), u(4));
    // The day's first beacon draws the hour from bytes 17 and 18: 29 mod 24 is hour 5.
    let effects = c.goto_with(8, 0, beacon_with(8 * 24, 1, 0, 29));
    assert_eq!(count(&effects, |e| matches!(e, Effect::DayPaid { .. })), 0);
    assert_eq!(c.s.revenue.pay_epoch, 8 * 24 + 5 + 1);
    // A later beacon of the same day does not draw again.
    let effects = c.goto_with(8, 1, beacon_with(8 * 24 + 1, 1, 0, 2));
    assert_eq!(count(&effects, |e| matches!(e, Effect::DayPaid { .. })), 0);
    assert_eq!(c.s.revenue.pay_epoch, 8 * 24 + 5 + 1);
    let effects = c.goto(8, 4, vec![]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::DayPaid { .. })), 0);
    let effects = c.goto(8, 5, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: MINE / 100,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET,
        }
    );
    // Paid once: the day's last hour pays nothing more.
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::DayPaid { .. })), 0);
}

#[test]
fn swap_fees_of_the_day_are_paid_to_stakers_in_the_asset_they_were_taken_in() {
    let mut c = staking();
    c.run(u(1), stake(100 * MINE, 0));
    // 0.25% of 400 MINE sold is 1 MINE; 0.25% of 0.2 Embers sold is 0.0005 Embers.
    c.run(u(2), swap(Asset::Mine, 400 * MINE, 0));
    c.run(u(2), swap(Asset::Ember, EMBER / 5, 0));
    assert_eq!(
        (c.s.revenue.mine_today, c.s.revenue.embers_today),
        (MINE, EMBER / 2_000)
    );
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE,
            mine_paid: MINE,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET + EMBER / 2_000,
        }
    );
    assert_eq!(c.mine_of(u(1)), 901 * MINE);
    assert_eq!(c.embers_of(u(1)), BUDGET + EMBER / 2_000);
    // The fee was never part of the Embers not yet paid.
    assert_eq!(c.s.incentives, 80_000 * EMBER - BUDGET);
    assert_eq!(c.s.revenue.embers_closed, 0);
}

// ---- The treasury's stake ----

#[test]
fn the_treasurys_stake_receives_at_most_a_fifth_of_a_days_revenue_and_no_embers() {
    let mut c = staking();
    assert!(c.mine_of(treasury()) > 10_000 * MINE);
    let treasury_before = c.mine_of(treasury());
    c.ok(c.txs(&[
        (treasury(), stake(10_000 * MINE, 0)),
        (u(1), stake(100 * MINE, 0)),
    ]));
    lowest_heat(&mut c, 0, u(3), u(4));
    let effects = c.goto(8, 23, vec![]);
    // By weight the treasury would take 100 parts in 101; it takes 20%, and the rest is the others'.
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: 8 * MINE / 1_000,
            mine_treasury: 2 * MINE / 1_000,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET,
        }
    );
    assert_eq!(
        c.mine_of(treasury()),
        treasury_before - 10_000 * MINE + 2 * MINE / 1_000
    );
    assert_eq!(c.mine_of(u(1)), 900 * MINE + 8 * MINE / 1_000);
    assert_eq!(c.embers_of(treasury()), 0);
    assert_eq!(c.embers_of(u(1)), BUDGET);
}

#[test]
fn under_its_cap_the_treasurys_stake_is_paid_by_weight() {
    let mut c = staking();
    c.ok(c.txs(&[
        (treasury(), stake(100 * MINE, 0)),
        (u(1), stake(900 * MINE, 0)),
    ]));
    lowest_heat(&mut c, 0, u(3), u(4));
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: 9 * MINE / 1_000,
            mine_treasury: MINE / 1_000,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: BUDGET,
        }
    );
    assert_eq!(c.embers_of(treasury()), 0);
    assert_eq!(c.embers_of(u(1)), BUDGET);
}

#[test]
fn a_treasury_staked_alone_takes_its_fifth_and_the_rest_waits_for_other_stakers() {
    let mut c = staking();
    c.run(treasury(), stake(10_000 * MINE, 0));
    lowest_heat(&mut c, 0, u(3), u(4));
    let effects = c.goto(8, 23, vec![]);
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: 0,
            mine_treasury: 2 * MINE / 1_000,
            mine_carried: 8 * MINE / 1_000,
            embers_budget: BUDGET,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: 0,
        }
    );
    assert_eq!(c.embers_of(treasury()), 0);
    assert_eq!(c.s.incentives, 80_000 * EMBER);
    assert_eq!(c.s.revenue.mine_today, 8 * MINE / 1_000);
}

// ---- The day's payment: Embers for play and invitations ----

#[test]
fn play_is_paid_embers_worth_half_its_rake_and_the_rest_goes_to_stakers_by_boosted_weight() {
    let mut c = staking();
    c.ok(c.txs(&[
        (u(1), stake(100 * MINE, 0)),
        (u(2), stake(100 * MINE, 0)),
        (u(3), stake(5 * MINE, 0)),
    ]));
    batched_heat(&mut c, 0, u(1), u(3));
    assert_eq!(c.s.revenue.play_today[&u(1)], 2 * MINE / 10);
    let effects = c.goto(8, 23, vec![]);

    // Credits faded one day before the payment: 9.98102795 each.
    let credits = 9_981_027_950_000_000_000u128;
    assert_eq!(c.credits_of(u(1)), credits);
    let w1 = 100 * MINE + credits;
    let w2 = 100 * MINE;
    let w3 = 10 * MINE;
    let all = w1 + w2 + w3;
    // MINE: 0.1 from the heat, by weight.
    let taken = MINE / 10;
    let mine = [w1, w2, w3].map(|w| ratio(taken, w, all));
    // Embers for play: half of 0.2 MINE of rake, at 1,000 MINE an Ember (the pool never moved).
    let play = EMBER / 10_000;
    let pot = BUDGET - 2 * play;
    let embers = [w1, w2, w3].map(|w| ratio(pot, w, all));
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: taken,
            mine_paid: mine.iter().sum(),
            mine_treasury: 0,
            mine_carried: taken - mine.iter().sum::<Amount>(),
            embers_budget: BUDGET,
            embers_play: 2 * play,
            embers_invites: 0,
            embers_stakers: embers.iter().sum(),
        }
    );
    assert_eq!(c.embers_of(u(1)), play + embers[0]);
    assert_eq!(c.embers_of(u(2)), embers[1]);
    assert_eq!(c.embers_of(u(3)), play + embers[2]);
    // 1,000 - 100 staked - 10 bought in + 9.8 paid, and the day's MINE.
    assert_eq!(c.mine_of(u(1)), 8_998 * MINE / 10 + mine[0]);
    assert_eq!(c.mine_of(u(2)), 900 * MINE + mine[1]);
    assert_eq!(c.mine_of(u(3)), 9_948 * MINE / 10 + mine[2]);
    assert_eq!(
        c.s.incentives,
        80_000 * EMBER - 2 * play - embers.iter().sum::<Amount>()
    );
    assert!(c.s.revenue.play_closed.is_empty());
}

/// Staking a day after tables, and an invited account counted from its first day to its third.
fn inviting(incentive_embers: Amount) -> Params {
    let mut p = settled();
    p.staking_after_days = 1;
    p.invite_from_day = 1;
    p.invite_to_day = 3;
    p.incentive_embers = incentive_embers;
    p
}

#[test]
fn an_inviter_is_paid_embers_worth_a_quarter_of_the_rake_of_accounts_it_invited_while_they_are_of_age(
) {
    let mut c = Chain::new(inviting(80_000 * EMBER));
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c.run(
        u(1),
        TxBody::Invite {
            to: u(30),
            amount: 50 * MINE,
        },
    );
    // Day 0: the newcomer is not yet a day old. Its play counts for itself, not for its inviter.
    batched_heat(&mut c, 0, u(30), u(2));
    assert!(c.s.revenue.invite_today.is_empty());
    assert_eq!(c.s.revenue.play_today[&u(30)], 2 * MINE / 10);
    // Day 1: of age.
    c.goto(1, 0, vec![]);
    assert!(c.s.opened.staking);
    c.run(u(2), stake(100 * MINE, 0));
    batched_heat(&mut c, 1, u(30), u(2));
    assert_eq!(c.s.revenue.invite_today[&u(1)], 2 * MINE / 10);
    let effects = c.goto(2, 23, vec![]);
    // Two heats of play each: half of 0.4 MINE at 1,000 MINE an Ember. One heat for the inviter:
    // a quarter of 0.2 MINE.
    let play = 2 * EMBER / 10_000;
    let invite = EMBER / 20_000;
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: 2 * MINE / 10,
            mine_paid: 2 * MINE / 10,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: BUDGET,
            embers_play: 2 * play,
            embers_invites: invite,
            embers_stakers: BUDGET - 2 * play - invite,
        }
    );
    assert_eq!(c.embers_of(u(1)), invite);
    assert_eq!(c.embers_of(u(30)), play);
    assert_eq!(c.embers_of(u(2)), play + BUDGET - 2 * play - invite);
    assert_eq!(c.s.incentives, 80_000 * EMBER - BUDGET);

    // Day 3: the newcomer has passed the last day that counts.
    c.goto(3, 0, vec![]);
    batched_heat(&mut c, 2, u(30), u(2));
    assert!(c.s.revenue.invite_today.is_empty());
    let effects = c.goto(4, 23, vec![]);
    let second = (80_000 * EMBER - BUDGET) / 365;
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 10,
            mine_paid: MINE / 10,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: second,
            embers_play: 2 * (EMBER / 10_000),
            embers_invites: 0,
            embers_stakers: second - 2 * (EMBER / 10_000),
        }
    );
    assert_eq!(c.embers_of(u(1)), invite);
}

#[test]
fn play_and_invitations_that_ask_for_more_than_the_budget_are_scaled_down_alike() {
    // A budget of 0.00015 Embers a day, against asks of 0.0001, 0.0001 and 0.00005.
    let budget = 150_000_000_000_000u128;
    let mut c = Chain::new(inviting(365 * budget));
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4), (u(3), 4)]);
    c.run(
        u(1),
        TxBody::Invite {
            to: u(30),
            amount: 50 * MINE,
        },
    );
    c.goto(1, 0, vec![]);
    c.run(u(3), stake(100 * MINE, 0));
    batched_heat(&mut c, 0, u(30), u(2));
    let effects = c.goto(2, 23, vec![]);
    // Each ask keeps the same 150 parts in 250.
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 10,
            mine_paid: MINE / 10,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: budget,
            embers_play: 120_000_000_000_000,
            embers_invites: 30_000_000_000_000,
            // Nothing is left for holding.
            embers_stakers: 0,
        }
    );
    assert_eq!(c.embers_of(u(2)), 60_000_000_000_000);
    assert_eq!(c.embers_of(u(30)), 60_000_000_000_000);
    assert_eq!(c.embers_of(u(1)), 30_000_000_000_000);
    assert_eq!(c.embers_of(u(3)), 0);
    assert_eq!(c.s.incentives, 364 * budget);
}

#[test]
fn asks_far_above_the_budget_are_still_scaled_down_alike() {
    // A budget of 12 units of an Ember a day. Account 1 plays three heats, account 2 one, account
    // 3 two: asks of 3, 1 and 2 ten-thousandths of an Ember, every one far above the budget.
    let mut c = Chain::new(inviting(365 * 12));
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4), (u(3), 4), (u(4), 4)]);
    c.goto(1, 0, vec![]);
    c.run(u(4), stake(100 * MINE, 0));
    batched_heat(&mut c, 0, u(1), u(2));
    batched_heat(&mut c, 1, u(1), u(3));
    batched_heat(&mut c, 2, u(1), u(3));
    assert_eq!(c.s.revenue.play_today[&u(1)], 6 * MINE / 10);
    assert_eq!(c.s.revenue.play_today[&u(2)], 2 * MINE / 10);
    assert_eq!(c.s.revenue.play_today[&u(3)], 4 * MINE / 10);
    let effects = c.goto(2, 23, vec![]);
    // Scaled alike, 12 units divide 3 : 1 : 2.
    assert_eq!(
        (c.embers_of(u(1)), c.embers_of(u(2)), c.embers_of(u(3))),
        (6, 2, 4)
    );
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: 3 * MINE / 10,
            mine_paid: 3 * MINE / 10,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: 12,
            embers_play: 12,
            embers_invites: 0,
            embers_stakers: 0,
        }
    );
}

#[test]
fn after_the_crossing_revenue_is_divided_by_months_left_and_no_embers_are_paid() {
    let mut c = crossed();
    lowest_heat(&mut c, 0, u(2), u(4));
    let effects = c.goto(1_461, 23, vec![]);
    // 12 months against 48: one fifth and four fifths of 0.01 MINE.
    assert_eq!(
        day_paid(&effects),
        Effect::DayPaid {
            mine_taken: MINE / 100,
            mine_paid: MINE / 100,
            mine_treasury: 0,
            mine_carried: 0,
            embers_budget: 0,
            embers_play: 0,
            embers_invites: 0,
            embers_stakers: 0,
        }
    );
    assert_eq!(c.mine_of(u(1)), 900 * MINE + 2 * MINE / 1_000);
    assert_eq!(c.mine_of(u(3)), 900 * MINE + 8 * MINE / 1_000);
    assert_eq!((c.embers_of(u(1)), c.embers_of(u(3))), (0, 0));
}
