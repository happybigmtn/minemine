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
    // The excess payout itself is credited as bound MINE to each of the two checked players.
    assert_eq!(c.bound_of(u(3)), each);
    assert_eq!(c.bound_of(u(4)), each);
    assert_eq!(c.bound_of(u(5)), 0);
    assert_eq!(c.mine_of(u(5)), 20 * MINE);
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
fn net_losers() -> Params {
    let mut p = narrow();
    p.pool_payout = PoolPayout::NetLosers;
    p
}

/// A house seat, account 1 and account 2 at the 100 MINE tier, paid as given, on day 1; then the
/// payment of day 2. Returns what the pool paid out, and what accounts 1 and 2 were repaid.
fn house_table(split: [Amount; 3]) -> (Amount, Amount, Amount, Chain) {
    let mut c = over_the_top(net_losers());
    c.ok(c.txs(&[
        (bot(0), enter(batched(2))),
        (u(1), enter(batched(2))),
        (u(2), enter(batched(2))),
    ]));
    c.ok(vec![open(0, 1, batched(2), &[bot(0), u(1), u(2)])]);
    c.settle(0, split.to_vec());
    let effects = c.goto(2, 23, vec![]);
    let paid = pool_paid(&effects).1;
    let repaid = |n: u8| c.s.accounts[&u(n)].repaid;
    (paid, repaid(1), repaid(2), c)
}

#[test]
fn the_rule_for_net_losers_repays_two_fifths_of_what_the_pool_itself_won_from_an_account() {
    // The house seat takes the table: it wins 194, half from each of the two accounts.
    let (paid, first, second, mut c) = house_table([294 * MINE, 0, 0]);
    assert_eq!(c.s.accounts[&u(1)].lost_to_pool, 97 * MINE);
    assert_eq!((first, second), (388 * MINE / 10, 388 * MINE / 10));
    assert_eq!(paid, 776 * MINE / 10);
    // It is paid in ordinary MINE, once: playing again without losing more to the pool draws
    // nothing more. Here every seat is paid 9.8 of 10: what each lost went to the rake.
    c.goto(3, 0, vec![]);
    c.ok(c.txs(&[
        (bot(0), enter(batched(1))),
        (u(1), enter(batched(1))),
        (u(2), enter(batched(1))),
    ]));
    c.ok(vec![open(1, 1, batched(1), &[bot(0), u(1), u(2)])]);
    c.settle(1, vec![98 * MINE / 10, 98 * MINE / 10, 98 * MINE / 10]);
    let effects = c.goto(4, 23, vec![]);
    assert_eq!(pool_paid(&effects).1, 0);
}

#[test]
fn two_accounts_of_one_owner_are_never_repaid_more_than_the_pool_took_from_them() {
    // One owner, accounts 1 and 2, beside a house seat: account 1 throws its buy-in away.
    // If account 2 takes the table, account 1's loss went to account 2 and the pool lost 100:
    // there is nothing to repay.
    let (paid, first, second, _) = house_table([0, 0, 294 * MINE]);
    assert_eq!((paid, first, second), (0, 0, 0));
    // If the house seat takes a part of it, the pool won 50 from the pair, all of it from
    // account 1. The pair is repaid two fifths of that, 20, and not two fifths of the 100
    // that account 1 "lost".
    let (paid, first, second, c) = house_table([150 * MINE, 0, 144 * MINE]);
    assert_eq!(c.s.accounts[&u(1)].lost_to_pool, 50 * MINE);
    assert_eq!((paid, first, second), (20 * MINE, 20 * MINE, 0));
    // With no house seat at the table the pool won nothing, whatever passed between the two.
    let mut c = over_the_top(net_losers());
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.settle(0, vec![0, 196 * MINE]);
    let effects = c.goto(2, 23, vec![]);
    assert_eq!(pool_paid(&effects).1, 0);
    assert_eq!(c.s.accounts[&u(1)].lost_to_pool, 0);
}

#[test]
fn an_account_that_won_from_the_pool_is_repaid_only_its_net_loss_to_it() {
    // Day 1: the house seat wins 97 from account 1. The same day account 1 wins a table from a
    // house seat: 96 of the house seat's buy-in. Net, the pool has won 1 from it.
    let mut c = over_the_top(net_losers());
    c.ok(c.txs(&[
        (bot(0), enter(batched(2))),
        (u(1), enter(batched(2))),
        (u(2), enter(batched(2))),
    ]));
    c.ok(vec![open(0, 1, batched(2), &[bot(0), u(1), u(2)])]);
    c.settle(0, vec![294 * MINE, 0, 0]);
    c.ok(c.txs(&[(bot(0), enter(batched(2))), (u(1), enter(batched(2)))]));
    c.ok(vec![open(1, 1, batched(2), &[bot(0), u(1)])]);
    c.settle(1, vec![0, 196 * MINE]);
    let account = &c.s.accounts[&u(1)];
    assert_eq!(
        (account.lost_to_pool, account.won_from_pool),
        (97 * MINE, 96 * MINE)
    );
    c.goto(2, 23, vec![]);
    assert_eq!(c.s.accounts[&u(1)].repaid, 4 * MINE / 10);
}

#[test]
fn the_pools_first_call_never_takes_more_than_brings_it_to_its_top() {
    use mine_kernel::payout::first_call;
    // Under the floor it takes all of the revenue, but no more than the gap to its top.
    assert_eq!(first_call(40, 100, 200, 30), 30);
    assert_eq!(first_call(40, 100, 200, 500), 160);
    assert_eq!(first_call(99, 100, 101, 50), 2);
    // Inside the band: a part on the straight line, and no more than the gap.
    assert_eq!(first_call(150, 100, 200, 30), 15);
    assert_eq!(first_call(199, 100, 200, 1_000), 1);
    // At the floor it takes all; at or over the top, nothing.
    assert_eq!(first_call(100, 100, 200, 30), 30);
    assert_eq!(first_call(200, 100, 200, 30), 0);
    assert_eq!(first_call(900, 100, 200, 30), 0);
}

#[test]
fn revenue_taken_from_stakers_is_never_paid_out_as_the_pools_excess() {
    // The pool stands a thousandth of a MINE under its top when the day is paid. (The test moves
    // what the pool holds above that into what is held back, by hand: both are rule-bound.)
    let mut c = over_the_top(narrow());
    c.run(faucet_operator(), grant(u(3)));
    c.run(faucet_operator(), grant(u(4)));
    c.seat(0, 1, LOWEST, &[u(3), u(4)]);
    c.settle(0, vec![98 * MINE / 100, 98 * MINE / 100]);
    c.seat(1, 1, batched(2), &[u(1), u(2)]);
    c.settle(1, vec![98 * MINE, 98 * MINE]);
    let top = issued_mine(&c.s) * 2 / 10_000;
    let gap = MINE / 1_000;
    let (bots, held) = (RuleAccount::Bots.index(), RuleAccount::HeldBack.index());
    let over = c.s.rule[bots] - (top - gap);
    c.s.rule[bots] -= over;
    c.s.rule[held] += over;
    let effects = c.goto(2, 23, vec![]);
    // The day took in 1.01 MINE for stakers. The pool, inside its band, takes its part on the
    // line, which is under the gap; it ends under its top, and pays nothing out.
    let (taken, paid, to_pool) = day_mine(&effects);
    assert_eq!(taken, 101 * MINE / 100);
    assert!(to_pool <= gap && paid == taken - to_pool);
    assert_eq!(count(&effects, |e| matches!(e, Effect::PoolPaid { .. })), 0);
    assert!(c.rule(RuleAccount::Bots) <= top);
    assert_eq!((c.bound_of(u(3)), c.bound_of(u(4))), (0, 0));
}

#[test]
fn a_table_kept_waiting_sits_only_at_the_lowest_tier_beside_a_grants_bound_mine() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4)]);
    c.run(faucet_operator(), grant(u(9)));
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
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
