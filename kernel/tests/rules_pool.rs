//! The bot pool: one account that funds the house seats and receives what they win, its band,
//! its first call on staking revenue, and the rule that pays its excess to players
//! (GDD 9.3, "House seats, and the bot pool" and "The bot pool's band"; 9.6; 9.9; decisions 62,
//! 64, 65 and 69; 10.7, invariant 6). The band's numbers and the rule that pays are proposed.

mod common;

use common::*;
use mine_kernel::invariants::issued_mine;
use mine_kernel::{
    AccountId, Amount, Effect, Params, PoolPayout, Refusal, RuleAccount, TxBody, MINE,
};

fn grant(to: AccountId) -> TxBody {
    TxBody::FaucetGrant { to, daily: false }
}

fn stake(amount: Amount) -> TxBody {
    TxBody::Stake { amount, months: 0 }
}

/// A band of 0.01% and 0.02% of MINE in existence, about 10,000 and 20,000 MINE, which the pool
/// passes during the prologue; staking opens a day after tables.
fn narrow() -> Params {
    let mut p = banded();
    p.pool_floor_bps = 1;
    p.pool_top_bps = 2;
    p.staking_after_days = 1;
    p
}

fn pool_paid(effects: &[Effect]) -> (Amount, Amount, u32, bool) {
    the(effects, |e| match e {
        Effect::PoolPaid {
            excess,
            paid,
            accounts,
            bound,
        } => Some((*excess, *paid, *accounts, *bound)),
        _ => None,
    })
}

fn day_mine(effects: &[Effect]) -> (Amount, Amount, Amount) {
    the(effects, |e| match e {
        Effect::DayPaid {
            mine_taken,
            mine_paid,
            mine_pool,
            ..
        } => Some((*mine_taken, *mine_paid, *mine_pool)),
        _ => None,
    })
}

#[test]
fn the_treasurys_credit_to_the_pool_stops_while_the_pool_is_at_or_over_its_floor() {
    let mut c = Chain::new(narrow());
    // Under the floor: the fleet's third, and the treasury's 8% and 2%.
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(c.rule(RuleAccount::Bots), 6_500 * MINE);
    assert_eq!(c.rule(RuleAccount::HeldBack), 450 * MINE);
    // The fleet's next 5,000 takes the pool to 11,500, over the floor of about 10,003: the
    // treasury's 1,500 is stored with what is held back. What the fleet mines still goes to the
    // pool: decision 69 stops the treasury's credit.
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(c.rule(RuleAccount::Bots), 11_500 * MINE);
    assert_eq!(c.rule(RuleAccount::HeldBack), 2 * 450 * MINE + 1_500 * MINE);
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(c.rule(RuleAccount::Bots), 16_500 * MINE);
    assert_eq!(
        c.rule(RuleAccount::HeldBack),
        3 * 450 * MINE + 2 * 1_500 * MINE
    );
}

#[test]
fn under_its_floor_the_pool_takes_all_of_a_days_staking_revenue() {
    // The proposed band: 0.5% of MINE in existence is over 500,000 MINE, and the pool holds 91,000.
    let mut p = banded();
    p.staking_after_days = 1;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c.goto(1, 0, vec![]);
    c.run(u(1), stake(100 * MINE));
    c.seat(0, 1, batched(1), &[u(1), u(2)]);
    c.settle(0, vec![98 * MINE / 10, 98 * MINE / 10]);
    let pool = c.rule(RuleAccount::Bots);
    let mine = c.mine_of(u(1));
    let effects = c.goto(2, 23, vec![]);
    // 0.1 MINE of rake for stakers: all of it refills the pool, and the staker is paid no MINE.
    assert_eq!(day_mine(&effects), (MINE / 10, 0, MINE / 10));
    assert_eq!(c.rule(RuleAccount::Bots), pool + MINE / 10);
    assert_eq!(c.mine_of(u(1)), mine);
    // Embers are not revenue for this rule: the staker is still paid the day's Embers.
    assert!(c.embers_of(u(1)) > 0);
    assert_eq!(count(&effects, |e| matches!(e, Effect::PoolPaid { .. })), 0);
}

#[test]
fn inside_its_band_the_pool_takes_a_part_that_falls_on_a_straight_line() {
    // A band the pool stands inside after the prologue: its floor under the pool, its top over.
    let mut p = banded();
    p.staking_after_days = 1;
    p.pool_floor_bps = 5;
    p.pool_top_bps = 15;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c.goto(1, 0, vec![]);
    c.run(u(1), stake(100 * MINE));
    c.seat(0, 1, batched(1), &[u(1), u(2)]);
    c.settle(0, vec![98 * MINE / 10, 98 * MINE / 10]);
    let pool = c.rule(RuleAccount::Bots);
    let all = issued_mine(&c.s);
    let (floor, top) = (all * 5 / 10_000, all * 15 / 10_000);
    assert!(floor < pool && pool < top);
    let effects = c.goto(2, 23, vec![]);
    let to_pool = ratio(MINE / 10, top - pool, top - floor);
    assert!(to_pool > 0 && to_pool < MINE / 10);
    assert_eq!(
        day_mine(&effects),
        (MINE / 10, MINE / 10 - to_pool, to_pool)
    );
}

/// The pool over the top of a narrow band after the prologue, staking open, account 1 staked,
/// and accounts 1 and 2 with 1,000 MINE each. Returns the chain on day 1.
fn over_the_top(p: Params) -> Chain {
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c.goto(1, 0, vec![]);
    c.run(u(1), stake(100 * MINE));
    c
}

#[test]
fn over_its_top_the_faucets_rule_pays_the_excess_equally_to_checked_accounts_that_played() {
    let mut c = over_the_top(narrow());
    c.ok(c.txs(&[
        (faucet_operator(), grant(u(3))),
        (faucet_operator(), grant(u(4))),
        (faucet_operator(), grant(u(5))),
    ]));
    // Accounts 3 and 4 passed the faucet's check and play; 5 passed it and does not; 1 and 2
    // play and never passed it.
    c.seat(0, 1, LOWEST, &[u(3), u(4)]);
    c.settle(0, vec![98 * MINE / 100, 98 * MINE / 100]);
    c.seat(1, 1, LOWEST, &[u(1), u(2)]);
    c.settle(1, vec![98 * MINE / 100, 98 * MINE / 100]);
    let pool = c.rule(RuleAccount::Bots);
    let effects = c.goto(2, 23, vec![]);
    let top = issued_mine(&c.s) * 2 / 10_000;
    let excess = pool - top;
    assert!(excess > 50_000 * MINE);
    let each = excess / 2;
    assert_eq!(pool_paid(&effects), (excess, 2 * each, 2, true));
    // It is a grant of bound MINE, to each of the two.
    assert_eq!(c.bound_of(u(3)), 19 * MINE + each);
    assert_eq!(c.bound_of(u(4)), 19 * MINE + each);
    assert_eq!(c.bound_of(u(5)), 20 * MINE);
    assert_eq!((c.bound_of(u(1)), c.bound_of(u(2))), (0, 0));
    assert_eq!(c.rule(RuleAccount::Bots), top + excess - 2 * each);
    // Stakers keep the day's revenue: the pool, over its top, takes none of it.
    assert_eq!(day_mine(&effects), (2 * MINE / 100, 2 * MINE / 100, 0));
    // The next day nobody played: nothing is paid, and the pool keeps what it has.
    let effects = c.goto(3, 23, vec![]);
    assert_eq!(
        count(
            &effects,
            |e| matches!(e, Effect::PoolPaid { paid, .. } if *paid > 0)
        ),
        0
    );
}

#[test]
fn under_the_faucets_rule_one_owner_draws_an_equal_part_for_each_account_it_gets_past_the_check() {
    // Two people and one owner of six accounts, each playing one heat at the lowest tier.
    let farm: Vec<AccountId> = (30..36).map(u).collect();
    let run = |checked: bool| {
        let mut c = over_the_top(narrow());
        c.ok(c.txs(&[
            (faucet_operator(), grant(u(3))),
            (faucet_operator(), grant(u(4))),
        ]));
        for account in &farm {
            if checked {
                c.run(faucet_operator(), grant(*account));
            } else {
                c.run(u(2), transfer(*account, 5 * MINE));
            }
        }
        c.seat(0, 1, LOWEST, &[u(3), u(4)]);
        c.settle(0, vec![98 * MINE / 100, 98 * MINE / 100]);
        for (i, pair) in farm.chunks(2).enumerate() {
            c.seat(1 + i as u64, 1, LOWEST, pair);
            c.settle(1 + i as u64, vec![98 * MINE / 100, 98 * MINE / 100]);
        }
        let before: Amount = farm.iter().map(|a| c.bound_of(*a)).sum();
        let effects = c.goto(2, 23, vec![]);
        let (excess, _, accounts, _) = pool_paid(&effects);
        let drawn = farm.iter().map(|a| c.bound_of(*a)).sum::<Amount>() - before;
        (excess, drawn, accounts)
    };
    // Accounts that never passed the faucet's check draw nothing, however many there are.
    let (_, drawn, accounts) = run(false);
    assert_eq!((drawn, accounts), (0, 2));
    // Accounts that passed it draw six eighths of the excess, about 39,700 MINE, for six heats
    // that cost 0.12 MINE of rake. The rule is exactly as strong as the faucet's check, which
    // the project runs off the chain (GDD 9.3).
    let (excess, drawn, accounts) = run(true);
    assert_eq!(accounts, 8);
    assert_eq!(drawn, 6 * (excess / 8));
    assert!(drawn > 39_000 * MINE);
}

/// The rule that pays net losers back, on a narrow band.
fn net_losers(house_seats: u8) -> Params {
    let mut p = narrow();
    p.pool_payout = PoolPayout::NetLosers;
    p.net_loss_house_seats = house_seats;
    p
}

#[test]
fn the_rule_for_net_losers_repays_two_fifths_of_a_net_loss_at_tables_with_a_house_seat_once() {
    let mut c = over_the_top(net_losers(1));
    // A house seat, account 1 and account 2 at the 100 MINE tier: account 2 takes the table.
    c.ok(c.txs(&[
        (bot(0), enter(batched(2))),
        (u(1), enter(batched(2))),
        (u(2), enter(batched(2))),
    ]));
    c.ok(vec![open(0, 1, batched(2), &[bot(0), u(1), u(2)])]);
    c.settle(0, vec![0, 0, 294 * MINE]);
    let mine = c.mine_of(u(1));
    let effects = c.goto(2, 23, vec![]);
    // Account 1 lost 100 net: it is paid 40 back, in ordinary MINE. Account 2 won, and is paid nothing.
    let (_, paid, accounts, bound) = pool_paid(&effects);
    assert_eq!((paid, accounts, bound), (40 * MINE, 1, false));
    assert_eq!(c.s.accounts[&u(1)].repaid, 40 * MINE);
    assert!(c.mine_of(u(1)) >= mine + 40 * MINE);
    // Playing again without losing more draws nothing more: the two fifths are paid.
    c.goto(3, 0, vec![]);
    c.ok(c.txs(&[
        (bot(0), enter(batched(1))),
        (u(1), enter(batched(1))),
        (u(2), enter(batched(1))),
    ]));
    c.ok(vec![open(1, 1, batched(1), &[bot(0), u(1), u(2)])]);
    c.settle(1, vec![98 * MINE / 10, 98 * MINE / 10, 98 * MINE / 10]);
    let effects = c.goto(4, 23, vec![]);
    // 0.2 more lost to the rake: two fifths of it.
    assert_eq!(pool_paid(&effects).1, 8 * MINE / 100);
}

#[test]
fn under_the_rule_for_net_losers_two_accounts_of_one_owner_alone_at_a_table_draw_nothing() {
    // One owner, accounts 1 and 2, alone at a public table: account 1 passes 100 MINE to account
    // 2 for 4 MINE of rake.
    let ring = |house_seats: u8| {
        let mut c = over_the_top(net_losers(house_seats));
        let before = c.mine_of(u(1)) + c.mine_of(u(2));
        c.seat(0, 1, batched(2), &[u(1), u(2)]);
        c.settle(0, vec![0, 196 * MINE]);
        let effects = c.goto(2, 23, vec![]);
        let after = c.mine_of(u(1)) + c.mine_of(u(2));
        // Account 1 is also paid the day's staking revenue, which is the 1 MINE its own rake
        // sent to stakers.
        (pool_paid(&effects).1, after + 4 * MINE - before)
    };
    // With every public heat counted, the owner is repaid two fifths of what it passed to
    // itself: 40 MINE for 4 MINE of rake, of which it gets 1 back as the only staker.
    assert_eq!(ring(0), (40 * MINE, 41 * MINE));
    // With the proposed guard, a heat with no house seat at the table is no loss to repay.
    assert_eq!(ring(1), (0, MINE));
}

#[test]
fn a_table_kept_waiting_sits_only_at_the_lowest_tier_beside_a_grants_bound_mine() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4)]);
    c.run(faucet_operator(), grant(u(9)));
    let bots: Vec<AccountId> = (0..3).map(bot).collect();
    // Three house seats, the most a game's minimum asks for, sit beside anyone, at any tier.
    c.ok(c.txs(&[
        (bot(0), enter(batched(1))),
        (bot(1), enter(batched(1))),
        (bot(2), enter(batched(1))),
        (u(1), enter(batched(1))),
    ]));
    c.ok(vec![open(
        0,
        1,
        batched(1),
        &[bots[0], bots[1], bots[2], u(1)],
    )]);
    c.settle(0, vec![98 * MINE / 10; 4]);
    // More than that is a table kept waiting. The settled parameters name three bot keys; a
    // fourth house seat needs a fourth key, so the test lowers the minimum to two.
    c.s.params.house_seats_most = 2;
    c.ok(c.txs(&[
        (bot(0), enter(LOWEST)),
        (bot(1), enter(LOWEST)),
        (bot(2), enter(LOWEST)),
        (u(1), enter(LOWEST)),
        (u(9), enter(LOWEST)),
    ]));
    // Beside ordinary MINE: refused (10.7, invariant 6).
    c.refuse_item(
        open(1, 1, LOWEST, &[bots[0], bots[1], bots[2], u(1)]),
        Refusal::BadSeats,
    );
    c.refuse_item(
        open(1, 1, LOWEST, &[bots[0], bots[1], bots[2], u(9), u(1)]),
        Refusal::BadSeats,
    );
    // Beside a grant's bound MINE: seated.
    c.ok(vec![open(1, 1, LOWEST, &[bots[0], bots[1], bots[2], u(9)])]);
    // And never above the lowest tier.
    c.ok(c.txs(&[
        (bot(0), enter(batched(1))),
        (bot(1), enter(batched(1))),
        (bot(2), enter(batched(1))),
        (u(1), enter(batched(1))),
    ]));
    c.refuse_item(
        open(2, 1, batched(1), &[bots[0], bots[1], bots[2], u(1)]),
        Refusal::BadSeats,
    );
}

#[test]
fn the_pool_receives_what_its_house_seats_win() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4)]);
    let pool = c.rule(RuleAccount::Bots);
    c.ok(c.txs(&[(bot(0), enter(batched(2))), (u(1), enter(batched(2)))]));
    c.ok(vec![open(0, 1, batched(2), &[bot(0), u(1)])]);
    assert_eq!(c.rule(RuleAccount::Bots), pool - 100 * MINE);
    c.settle(0, vec![196 * MINE, 0]);
    assert_eq!(c.rule(RuleAccount::Bots), pool + 96 * MINE);
    // A house seat earns no rake credits, and plays for no account.
    assert_eq!(c.credits_of(bot(0)), 0);
    assert_eq!(c.mine_of(bot(0)), 0);
}
