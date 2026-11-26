//! The casino's money: the EDGE-1 economy at stage 1 (GDD decision 144; `docs/build/HOUSE-API.md`;
//! `src/house.rs`): the genesis allocation, a book's admission by A1 to A4, its settlement with
//! principal first and the FIFO queue, EDGE issued and activated, the daily close's tiered split,
//! the floor's gate, the reward index and claims, and the kinds of MINE, one
//! rule a test.

mod common;

use common::*;
use mine_kernel::house::{self, SCALE};
use mine_kernel::state::HouseRound;
use mine_kernel::{
    AccountId, Amount, Effect, GameId, Item, Params, Refusal, TableInput, TxBody, MINE,
};

const ROULETTE: GameId = GameId(100);
const CRAPS: GameId = GameId(101);

/// Tables open on the settled parameters with a house of `allocation`, and accounts 1 to 4
/// with 250 MINE each.
fn house_of(allocation: Amount) -> Chain {
    let mut p = settled();
    p.house.allocation = allocation;
    house_with(p)
}

fn house_with(p: Params) -> Chain {
    let mut c = Chain::new(p);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=4).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    c
}

fn house() -> Chain {
    house_of(1_000_000 * MINE)
}

/// A book: a stake, its maximum profit and its C in whole units of MINE / 10^6 for brevity.
fn bet(round: u64, game: GameId, stake: Amount, max_profit: Amount, cost: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game,
        stake,
        most_stake: stake,
        max_profit,
        cost,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

fn settle(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot: None,
    })
}

/// Takes `amount` out of house cash (and the allocation) into the treasury between blocks, so
/// that a test can stand the house near empty without a hundred losing books.
fn drain(c: &mut Chain, amount: Amount) {
    c.s.house.cash -= amount;
    c.s.house.allocation -= amount;
    c.s.accounts
        .get_mut(&treasury())
        .expect("the treasury")
        .mine += amount;
}

/// To the first block of the next day: that day's close runs.
fn next_day(c: &mut Chain) -> Vec<Effect> {
    let day = c.s.day + 1;
    c.goto(day, 0, vec![])
}

fn closed(effects: &[Effect]) -> Vec<Effect> {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::HouseClosed { .. }))
        .cloned()
        .collect()
}

#[test]
fn the_house_holds_its_genesis_allocation() {
    let c = Chain::new(Params::settled(mine_kernel::testkit::keys(), GENESIS_MS));
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(house::equity(&c.s), 0);
    // Zero-bankroll Papertrade genesis: house starts at tier 1 (`0 < 2.5M`) with 5M LP target.
    assert_eq!(house::tier(&c.s, house::equity(&c.s)), 1);
    assert_eq!(
        c.s.supply.genesis,
        850_000_000 * MINE + c.s.params.faucet_reserve
    );
}

#[test]
fn a_book_locks_its_stake_and_a_loss_is_house_cash() {
    let mut c = house();
    assert_eq!(
        c.run(u(1), bet(0, ROULETTE, 10 * MINE, 350 * MINE, MINE / 2)),
        vec![]
    );
    assert_eq!(c.mine_of(u(1)), 240 * MINE);
    assert_eq!(
        c.s.house_rounds[&0],
        HouseRound {
            hand: None,
            account: u(1),
            game: ROULETTE,
            stake: 10 * MINE,
            max_profit: 350 * MINE,
            most_stake: 10 * MINE,
            cost: MINE / 2,
            cost_frac: 0,
            opened_ms: c.s.time_ms,
            decided: false,
            shared: None,
            long: false,
            feed: 0,
        }
    );
    assert_eq!(c.s.house.open_profit, 350 * MINE);
    let effects = c.ok(vec![settle(0, 0)]);
    assert!(
        matches!(effects[..], [Effect::HouseSettled { returned: 0, paid: 0, queued: 0, edge, .. }] if edge == MINE / 2)
    );
    assert_eq!(c.s.house.cash, 1_000_010 * MINE);
    assert_eq!(c.s.house.open_profit, 0);
}

#[test]
fn a_win_returns_the_stake_first_and_the_profit_from_house_cash() {
    let mut c = house();
    c.run(u(1), bet(0, ROULETTE, 10 * MINE, 350 * MINE, MINE / 2));
    let effects = c.ok(vec![settle(0, 360 * MINE)]);
    assert!(
        matches!(effects[..], [Effect::HouseSettled { paid, queued: 0, .. }] if paid == 350 * MINE)
    );
    assert_eq!(c.mine_of(u(1)), 600 * MINE);
    assert_eq!(c.s.house.cash, 999_650 * MINE);
}

#[test]
fn a_book_returns_at_most_its_stake_and_maximum_profit() {
    let mut c = house();
    c.run(u(1), bet(0, ROULETTE, MINE, 35 * MINE, 0));
    c.refuse_item(settle(0, 36 * MINE + 1), Refusal::HouseStake);
    c.ok(vec![settle(0, 36 * MINE)]);
}

#[test]
fn a_book_stakes_at_least_the_least_and_costs_no_more_than_its_stake() {
    let mut c = house();
    c.refuse_tx(
        u(1),
        bet(0, ROULETTE, MINE / 10 - 1, 0, 0),
        Refusal::HouseStake,
    );
    c.refuse_tx(
        u(1),
        bet(0, ROULETTE, MINE, MINE, MINE + 1),
        Refusal::HouseStake,
    );
    c.run(u(1), bet(0, ROULETTE, MINE / 10, 0, 0));
}

#[test]
fn a_books_number_is_new_and_a_settlement_names_an_open_book() {
    let mut c = house();
    c.run(u(1), bet(4, ROULETTE, MINE, MINE, 0));
    c.refuse_tx(u(2), bet(4, ROULETTE, MINE, MINE, 0), Refusal::HouseRound);
    c.refuse_tx(u(2), bet(3, ROULETTE, MINE, MINE, 0), Refusal::HouseRound);
    c.refuse_item(settle(5, 0), Refusal::HouseRound);
    c.refuse_item(
        Item::Table(TableInput::HouseReturn { round: 5 }),
        Refusal::HouseRound,
    );
    c.run(u(2), bet(5, ROULETTE, MINE, MINE, 0));
}

#[test]
fn admission_refuses_a_whole_book_over_a1_to_a4() {
    // K = max(K_min, E) = 1,000,000 MINE: A1 20,000 a book, A2 and A3 100,000 a table, A4 all of K.
    let mut p = settled();
    p.house.allocation = 1_000_000 * MINE;
    p.house.k_min = 250_000 * MINE;
    let mut c = house_with(p);
    assert_eq!(house::capacity(&c.s), 1_000_000 * MINE);
    c.refuse_tx(
        u(1),
        bet(0, ROULETTE, 25 * MINE, 20_000 * MINE + 1, 0),
        Refusal::HouseLimit,
    );
    assert_eq!(
        house::admission(&c.s, ROULETTE, 20_000 * MINE + 1, 20_000 * MINE + 1, false),
        Some(1)
    );
    // Five books of 20,000 fill the table's hour; a sixth is over A2.
    let items: Vec<(AccountId, TxBody)> = (0..5)
        .map(|i| {
            (
                u(1 + i as u8 % 4),
                bet(i, ROULETTE, 25 * MINE, 20_000 * MINE, 0),
            )
        })
        .collect();
    let items = c.txs(&items);
    c.ok(items);
    assert_eq!(house::admission(&c.s, ROULETTE, 1, 1, false), Some(2));
    c.refuse_tx(u(1), bet(5, ROULETTE, MINE, 1, 0), Refusal::HouseLimit);
    // Settled, the books leave the table's open exposure, and an hour later the hour is new.
    c.ok((0..5).map(|i| settle(i, 0)).collect());
    assert_eq!(
        house::admission(&c.s, ROULETTE, 20_000 * MINE, 20_000 * MINE, false),
        Some(2)
    );
    c.after(3_600_000, vec![]);
    assert_eq!(
        house::admission(&c.s, ROULETTE, 20_000 * MINE, 20_000 * MINE, false),
        None
    );
    // A3: open exposure at one table; A4: open exposure in all, at a K of K_min.
    let mut p = settled();
    p.house.allocation = 0;
    let c = house_with(p);
    assert_eq!(house::capacity(&c.s), 700_000 * MINE);
    assert_eq!(
        house::admission(&c.s, CRAPS, 14_000 * MINE, 14_000 * MINE, false),
        None
    );
    assert_eq!(
        house::admission(&c.s, CRAPS, 14_000 * MINE + 1, 14_000 * MINE + 1, false),
        Some(1)
    );
}

#[test]
fn a_win_the_house_cannot_pay_waits_in_the_queue_in_order() {
    let mut c = house_of(300_000 * MINE);
    drain(&mut c, 300_000 * MINE - 100 * MINE);
    // 100 MINE of cash: the first win of 150 is paid 100 now and queues 50; the second queues 30.
    c.run(u(1), bet(0, ROULETTE, MINE, 150 * MINE, 0));
    c.run(u(2), bet(1, ROULETTE, MINE, 150 * MINE, 0));
    let effects = c.ok(vec![settle(0, 151 * MINE), settle(1, 31 * MINE)]);
    assert!(
        matches!(effects[0], Effect::HouseSettled { paid, queued, .. } if paid == 100 * MINE && queued == 50 * MINE)
    );
    assert!(
        matches!(effects[1], Effect::HouseSettled { paid: 0, queued, .. } if queued == 30 * MINE)
    );
    assert_eq!(c.s.house.queue_debt, 80 * MINE);
    assert_eq!(c.s.house.cash, 0);
    // A lost stake of 60 pays the head first, in full, then 10 of the next.
    c.run(u(3), bet(2, ROULETTE, 60 * MINE, MINE, 0));
    let before = (c.mine_of(u(1)), c.mine_of(u(2)));
    let effects = c.ok(vec![settle(2, 0)]);
    let paid: Vec<(u64, Amount)> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::HouseQueuePaid { entry, amount, .. } => Some((*entry, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(paid, vec![(0, 50 * MINE), (1, 10 * MINE)]);
    assert_eq!(
        (c.mine_of(u(1)) - before.0, c.mine_of(u(2)) - before.1),
        (50 * MINE, 10 * MINE)
    );
    assert_eq!(c.s.house.queue_debt, 20 * MINE);
    // A new winner waits behind the queue, even with cash coming in the same block after it.
    c.run(u(4), bet(3, ROULETTE, MINE, 5 * MINE, 0));
    let effects = c.ok(vec![settle(3, 6 * MINE)]);
    assert!(
        matches!(effects[0], Effect::HouseSettled { paid: 0, queued, .. } if queued == 5 * MINE)
    );
    assert_eq!(
        c.s.house_queue.keys().copied().collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[test]
fn edge_is_issued_win_or_lose_and_is_eligible_after_the_next_close() {
    let mut c = house();
    c.run(
        u(1),
        bet(0, ROULETTE, 10 * MINE, 350 * MINE, 526_315_789_473_684_210),
    );
    c.ok(vec![settle(0, 360 * MINE)]);
    c.run(
        u(2),
        bet(1, ROULETTE, 10 * MINE, 350 * MINE, 526_315_789_473_684_210),
    );
    c.ok(vec![settle(1, 0)]);
    let a = house::edge_of(&c.s, &u(1));
    assert_eq!(a.pending, vec![(c.s.day, 526_315_789_473_684_210)]);
    assert_eq!(house::edge_of(&c.s, &u(2)).pending, a.pending);
    assert_eq!(c.s.house.issued, 2 * 526_315_789_473_684_210);
    // Not at this day's close; at the next.
    next_day(&mut c);
    assert_eq!(c.s.house.supply, 0);
    assert!(house::edge_of(&c.s, &u(1)).eligible == 0);
    next_day(&mut c);
    assert_eq!(c.s.house.supply, 2 * 526_315_789_473_684_210);
    assert_eq!(
        house::edge_of(&c.s, &u(1)).eligible,
        526_315_789_473_684_210
    );
}

#[test]
fn the_tiers_split_earnings_piecewise_and_exactly() {
    let c = house();
    let (t2, t3) = (13_333_334 * MINE, 40_000_000 * MINE);
    // Wholly in a tier.
    assert_eq!(house::split(&c.s, 0, 1_000), (1_000, 0));
    assert_eq!(house::split(&c.s, t2, 1_001), (500, 501));
    assert_eq!(house::split(&c.s, t3, 1_001), (0, 1_001));
    // From tier 1 into tier 2: the house is filled to the edge first, then halves the rest.
    assert_eq!(house::split(&c.s, t2 - 10, 30), (10 + 10, 10));
    // From tier 2 into tier 3: 10 fills the house by 5 to the edge, the rest is the stakers'.
    assert_eq!(house::split(&c.s, t3 - 5, 30), (5, 25));
    for (e, x) in [
        (0, 7),
        (t2 - 1, 3),
        (t2 - 1, 4),
        (t3 - 1, 1),
        (t3 - 1, 2),
        (t2 - 7, t3),
    ] {
        let (h, s) = house::split(&c.s, e, x);
        assert_eq!(h + s, x, "at {e} and {x}");
    }
}

#[test]
fn a_close_pays_holders_through_the_index_with_its_carry_to_players_edge_alone() {
    // A house in tier 3: every unit of earnings is the stakers', and all of it goes to the
    // players' eligible EDGE. No genesis stake takes a part (the owner, 2026-11-15).
    let mut c = house_of(150_000_000 * MINE);
    let cost = 3 * MINE;
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, MINE, cost));
    c.ok(vec![settle(0, 0)]);
    next_day(&mut c);
    next_day(&mut c);
    assert_eq!(c.s.house.supply, cost);
    // The first day's 100 MINE closed while S was zero: all of it was retained.
    let before = c.s.house.retained;
    assert_eq!(before, 100 * MINE);
    // A day with 70 MINE of earnings.
    c.run(u(2), bet(1, ROULETTE, 70 * MINE, MINE, 0));
    c.ok(vec![settle(1, 0)]);
    let effects = next_day(&mut c);
    let [Effect::HouseClosed {
        earnings,
        house: h,
        stakers,
        holders,
        retained,
        step,
        ..
    }] = closed(&effects)[..]
    else {
        panic!("one close");
    };
    assert_eq!((earnings, h, stakers), (70 * MINE, 0, 70 * MINE));
    assert_eq!((holders, retained), (70 * MINE, 0));
    assert_eq!(c.s.house.retained, before);
    // The index: holders x 10^18 = step x S + carry.
    assert_eq!(holders * SCALE, step * cost + c.s.house.carry);
    // The sole holder's accrual, with the carry, is exactly what was committed.
    let a = house::edge_of(&c.s, &u(1));
    assert_eq!(
        a.accrued * SCALE + a.accrued_frac + c.s.house.carry,
        c.s.house.committed * SCALE
    );
    // Claimed into ordinary MINE.
    let before = c.mine_of(u(1));
    c.run(u(1), TxBody::HouseClaim);
    assert_eq!(c.mine_of(u(1)), before + a.accrued);
    c.refuse_tx(u(1), TxBody::HouseClaim, Refusal::ZeroAmount);
}

/// MINE moved into account `n` from the genesis pool between blocks, for a book larger than the
/// 250 each test account starts with.
fn pay(c: &mut Chain, n: u8, amount: Amount) {
    c.s.pool.mine -= amount;
    c.s.accounts.get_mut(&u(n)).expect("the account").mine += amount;
}

/// All the MINE the house has had, and where it is: `cash + paid + committed = allocation + won`.
fn the_house_adds_up(c: &Chain) {
    let h = &c.s.house;
    assert_eq!(h.cash + h.paid + h.committed, h.allocation + h.won);
}

#[test]
fn a_close_with_earnings_for_holders_and_no_eligible_edge_keeps_them_in_the_house() {
    // The first day: a book is lost, and its player's EDGE is not yet a day old. Nothing is
    // eligible, so the holders' part stays with the house as retained capital: no index step, no
    // carry, no MINE made or lost.
    let mut c = house_of(150_000_000 * MINE);
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, MINE, 3 * MINE));
    c.ok(vec![settle(0, 0)]);
    let cash = c.s.house.cash;
    let effects = next_day(&mut c);
    let [Effect::HouseClosed {
        earnings,
        stakers,
        holders,
        retained,
        step,
        supply,
        ..
    }] = closed(&effects)[..]
    else {
        panic!("one close");
    };
    assert_eq!(supply, 0);
    assert_eq!((earnings, stakers), (100 * MINE, 100 * MINE));
    assert_eq!((holders, retained, step), (0, 100 * MINE, 0));
    assert_eq!(
        (c.s.house.index, c.s.house.carry, c.s.house.committed),
        (0, 0, 0)
    );
    assert_eq!(c.s.house.retained, 100 * MINE);
    assert_eq!(c.s.house.cash, cash);
    the_house_adds_up(&c);
    // Nothing to claim, then or after the EDGE becomes eligible at the next close.
    c.refuse_tx(u(1), TxBody::HouseClaim, Refusal::ZeroAmount);
    next_day(&mut c);
    c.refuse_tx(u(1), TxBody::HouseClaim, Refusal::ZeroAmount);
}

#[test]
fn a_tiny_eligible_edge_takes_a_large_holders_part_exactly() {
    // One player's EDGE, the least that shares (0.001 EDGE) and a little over it, against a
    // close of 1,000,000 MINE for holders: the index step is exact, the carry is under one
    // unit of S, and the holder claims all of it but the carry.
    for extra in [0, 7, 999_999_999] {
        let tiny = house::MIN_SHARING + extra;
        let mut c = house_of(150_000_000 * MINE);
        c.run(u(1), bet(0, ROULETTE, MINE, MINE, tiny));
        c.ok(vec![settle(0, 0)]);
        next_day(&mut c);
        next_day(&mut c);
        assert_eq!(c.s.house.supply, tiny);
        let big = 1_000_000 * MINE;
        pay(&mut c, 2, big);
        c.run(u(2), bet(1, ROULETTE, big, MINE, 0));
        c.ok(vec![settle(1, 0)]);
        let carry = c.s.house.carry;
        let effects = next_day(&mut c);
        let [Effect::HouseClosed {
            stakers,
            holders,
            retained,
            step,
            ..
        }] = closed(&effects)[..]
        else {
            panic!("one close");
        };
        assert_eq!(stakers, big);
        assert_eq!(
            (holders, retained),
            (big, 0),
            "{extra}: all of it to the one holder"
        );
        // holders x 10^18 + the carry before = step x S + the carry after, and the carry is
        // less than S.
        let (pay_hi, pay_lo) = mine_kernel::num::mul_wide(holders, SCALE);
        let (lo, over) = pay_lo.overflowing_add(carry);
        let (step_hi, step_lo) = mine_kernel::num::mul_wide(step, tiny);
        let (lo2, over2) = step_lo.overflowing_add(c.s.house.carry);
        assert_eq!(
            (pay_hi + u128::from(over), lo),
            (step_hi + u128::from(over2), lo2)
        );
        assert!(c.s.house.carry < tiny);
        let a = house::edge_of(&c.s, &u(1));
        // What the holder accrued is what was committed, less under one unit of MINE.
        assert!(a.accrued <= c.s.house.committed && c.s.house.committed - a.accrued <= 1);
        let before = c.mine_of(u(1));
        c.run(u(1), TxBody::HouseClaim);
        assert_eq!(c.mine_of(u(1)), before + a.accrued);
        the_house_adds_up(&c);
    }
}

#[test]
fn eligible_edge_under_the_least_that_shares_keeps_the_holders_part_in_the_house() {
    // A single unit of EDGE (10^-18) against 1,000,000 MINE would step the index by 10^42, past
    // what it holds; under `MIN_SHARING` the close keeps the holders' part as retained capital,
    // so no account can make the index unusable for everyone after it.
    let mut c = house_of(150_000_000 * MINE);
    c.run(u(1), bet(0, ROULETTE, MINE, MINE, house::MIN_SHARING - 1));
    c.ok(vec![settle(0, 0)]);
    next_day(&mut c);
    next_day(&mut c);
    let big = 1_000_000 * MINE;
    pay(&mut c, 2, big);
    c.run(u(2), bet(1, ROULETTE, big, MINE, 0));
    c.ok(vec![settle(1, 0)]);
    let retained = c.s.house.retained;
    let effects = next_day(&mut c);
    assert!(matches!(
        closed(&effects)[..],
        [Effect::HouseClosed {
            holders: 0,
            step: 0,
            ..
        }]
    ));
    assert_eq!(c.s.house.retained, retained + big);
    assert_eq!(c.s.house.index, 0);
    the_house_adds_up(&c);
    // Once more EDGE is eligible, the next close pays holders again.
    c.run(u(3), bet(2, ROULETTE, 10 * MINE, MINE, MINE));
    c.ok(vec![settle(2, 0)]);
    next_day(&mut c);
    c.run(u(4), bet(3, ROULETTE, 10 * MINE, MINE, 0));
    c.ok(vec![settle(3, 0)]);
    let effects = next_day(&mut c);
    assert!(matches!(
        closed(&effects)[..],
        [Effect::HouseClosed { holders, .. }] if holders == 10 * MINE
    ));
}

#[test]
fn a_losing_day_splits_nothing_and_nothing_is_split_while_a_winner_waits() {
    let mut c = house_of(150_000_000 * MINE);
    c.run(u(1), bet(0, ROULETTE, 10 * MINE, 350 * MINE, MINE));
    c.ok(vec![settle(0, 360 * MINE)]);
    let effects = next_day(&mut c);
    // A close that earned nothing and activated nothing has no record.
    assert!(closed(&effects).is_empty());
    assert_eq!(c.s.house.committed, 0);
    // A queued winner: earnings stay in the house, which pays the queue first.
    let mut c = house_of(300_000 * MINE);
    drain(&mut c, 300_000 * MINE - 10 * MINE);
    c.run(u(1), bet(0, ROULETTE, MINE, 100 * MINE, 0));
    c.ok(vec![settle(0, 101 * MINE)]);
    assert!(c.s.house.queue_debt > 0);
    next_day(&mut c);
    // The next day earns 5, which pays the queue in part: 85 still waits, and nothing is split.
    c.run(u(2), bet(1, ROULETTE, 5 * MINE, MINE, 0));
    c.ok(vec![settle(1, 0)]);
    assert_eq!(c.s.house.queue_debt, 85 * MINE);
    let effects = next_day(&mut c);
    assert!(
        matches!(closed(&effects)[..], [Effect::HouseClosed { earnings, stakers: 0, holders: 0, .. }] if earnings == 5 * MINE)
    );
}

/// The close that follows a day whose only book, `x` staked, lost into a house whose equity
/// stood at `start` that morning, with EDGE in circulation: the reported
/// split and the house's equity after it.
fn close_from(start: Amount, x: Amount) -> (Amount, Amount, Amount) {
    let mut p = settled();
    p.house.allocation = 150_000_000 * MINE;
    let mut c = house_with(p);
    // A first book's EDGE, eligible from the second close on.
    c.run(u(1), bet(0, ROULETTE, 10 * MINE, MINE, MINE));
    c.ok(vec![settle(0, 0)]);
    next_day(&mut c);
    next_day(&mut c);
    assert_eq!(c.s.house.supply, MINE);
    // Stand the house at `start` this morning.
    let cash = c.s.house.cash;
    drain(&mut c, cash - start);
    assert_eq!(house::equity(&c.s), start);
    c.run(u(2), bet(1, ROULETTE, x, MINE, 0));
    c.ok(vec![settle(1, 0)]);
    let effects = next_day(&mut c);
    let [Effect::HouseClosed {
        earnings,
        house: h,
        stakers,
        holders,
        ..
    }] = closed(&effects)[..]
    else {
        panic!("one close");
    };
    assert_eq!(earnings, x);
    assert_eq!(holders, stakers, "the floor far below");
    (h, stakers, house::equity(&c.s))
}

#[test]
fn a_close_splits_from_the_equity_the_day_began_with() {
    // CASINO-GRILL review, the tiers' split: a day's earnings are split from the house's equity
    // before them, so they are not counted twice. A house at T3 - 70 that earns 70 fills itself
    // half the way to T3: 35 to the house, 35 to the stakers, and it ends in tier 2 at T3 - 35.
    let (t2, t3) = (13_333_334 * MINE, 40_000_000 * MINE);
    assert_eq!(
        close_from(t3 - 70 * MINE, 70 * MINE),
        (35 * MINE, 35 * MINE, t3 - 35 * MINE)
    );
    // Across the tier-2 edge: 10 fills the house to T2 at the rate of tier 1, the other 20 are
    // halved.
    assert_eq!(
        close_from(t2 - 10 * MINE, 30 * MINE),
        (20 * MINE, 10 * MINE, t2 + 10 * MINE)
    );
    // Whatever the start, the house ends where the split from that start says, and in its tier.
    let c = house();
    for (start, x) in [
        (t2 - 40 * MINE, 30 * MINE),
        (t2 - 30 * MINE, 30 * MINE),
        (t3 - 2 * MINE, 30 * MINE),
        (t3, 30 * MINE),
    ] {
        let (h, s, after) = close_from(start, x);
        assert_eq!((h, s), house::split(&c.s, start, x), "from {start}");
        assert_eq!(after, start + h, "from {start}");
        if start + x <= t2 {
            assert_eq!(s, 0, "a house that stays in tier 1 keeps it all");
        }
    }
}

#[test]
fn no_staker_share_leaves_the_house_below_its_floor() {
    // A house in tier 2 whose floor is 80 MINE under its cash earns 100: half, 50, is the
    // stakers', and the gate pays only the 20 the house holds above its floor.
    let mut p = settled();
    p.house.allocation = 20_000_000 * MINE;
    p.house.floor = 20_000_000 * MINE + 80 * MINE;
    let mut c = house_with(p);
    c.run(u(2), bet(0, ROULETTE, 100 * MINE, MINE, 0));
    c.ok(vec![settle(0, 0)]);
    let effects = next_day(&mut c);
    let [Effect::HouseClosed {
        stakers,
        holders,
        retained,
        ..
    }] = closed(&effects)[..]
    else {
        panic!("one close");
    };
    assert_eq!(stakers, 50 * MINE);
    assert_eq!(holders + retained, 20 * MINE);
    assert!(c.s.house.cash >= c.s.params.house.floor);
}

#[test]
fn a_grants_bound_mine_is_never_staked_and_mined_mine_is_at_once() {
    let mut c = house();
    c.ok(vec![c.tx(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    )]);
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let bound = c.bound_of(u(9));
    assert!(bound > 0 && c.mine_of(u(9)) == 0);
    c.refuse_tx(
        u(9),
        bet(0, ROULETTE, 2 * MINE, 2 * MINE, 0),
        Refusal::Insufficient,
    );
    assert_eq!(c.bound_of(u(9)), bound);
    // Mined MINE is ordinary MINE the moment it lands (decision 150, superseding G21 for it).
    c.mine(&[(u(9), minutes(0, 1))]);
    assert_eq!(c.mine_of(u(9)), 250 * MINE);
    assert_eq!(c.run(u(9), bet(0, ROULETTE, 2 * MINE, 2 * MINE, 0)), vec![]);
    assert_eq!((c.bound_of(u(9)), c.mine_of(u(9))), (bound, 248 * MINE));
}

#[test]
fn the_projects_keys_and_a_delegated_key_play_no_book_and_tables_must_be_open() {
    let mut c = house();
    c.refuse_tx(
        treasury(),
        bet(0, ROULETTE, MINE, MINE, 0),
        Refusal::NotAllowed,
    );
    c.run(
        u(1),
        TxBody::Delegate {
            key: u(7),
            budget: 10 * MINE,
            expires_epoch: 1_000,
            agent_bps: 0,
        },
    );
    c.refuse_tx(u(7), bet(0, ROULETTE, MINE, MINE, 0), Refusal::NotAllowed);
    // A tournament game's fault does not shut the casino: their numbers are apart.
    c.s.suspended.insert(ROULETTE);
    c.s.suspended.insert(GameId(6));
    c.run(u(1), bet(0, ROULETTE, MINE, MINE, 0));
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(u(1), bet(0, ROULETTE, MINE, 0, 0), Refusal::TablesShut);
}

#[test]
fn a_casino_game_takes_books_only_while_switched_on() {
    let mut c = house();
    // The settled genesis switches on American Roulette, Dragon Tiger (Mist), Craps (Ridge),
    // Crash (Evermore), Blackjack (Span), Baccarat (Zenith), Limbo (Reach), Sic Bo (Pour), Dice
    // (Vane) and coin flip (Equinox) only.
    assert!(house::is_on(&c.s, GameId(100)) && house::is_on(&c.s, GameId(101)));
    assert!(house::is_on(&c.s, GameId(102)) && house::is_on(&c.s, GameId(103)));
    assert!(house::is_on(&c.s, GameId(104)) && house::is_on(&c.s, GameId(105)));
    // Limbo (Reach) and Sic Bo (Pour).
    assert!(house::is_on(&c.s, GameId(106)) && house::is_on(&c.s, GameId(107)));
    // Dice (Vane) and coin flip (Equinox).
    assert!(house::is_on(&c.s, GameId(108)) && house::is_on(&c.s, GameId(109)));
    assert!(!house::is_on(&c.s, GameId(110)));
    c.refuse_tx(u(1), bet(0, GameId(110), MINE, MINE, 0), Refusal::HouseShut);
    // A tournament game's number is no casino game.
    c.refuse_tx(u(1), bet(0, GameId(6), MINE, MINE, 0), Refusal::HouseShut);
    c.refuse_item(
        Item::Chain(mine_kernel::ChainInput::HouseGame {
            game: GameId(6),
            on: true,
        }),
        Refusal::HouseShut,
    );
    // The team switches Roulette off: no new book, and an open one still settles.
    c.run(u(1), bet(0, ROULETTE, MINE, 35 * MINE, 0));
    c.ok(vec![Item::Chain(mine_kernel::ChainInput::HouseGame {
        game: ROULETTE,
        on: false,
    })]);
    c.refuse_tx(u(2), bet(1, ROULETTE, MINE, MINE, 0), Refusal::HouseShut);
    c.ok(vec![settle(0, 36 * MINE)]);
    c.ok(vec![Item::Chain(mine_kernel::ChainInput::HouseGame {
        game: GameId(102),
        on: true,
    })]);
    c.run(u(2), bet(1, GameId(102), MINE, MINE, 0));
}

/// A day's close that pays holders, with account 1 holding EDGE from a book lost the day before.
fn with_accrual() -> Chain {
    let mut c = house_of(120_000_000 * MINE);
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, 3_500 * MINE, 5 * MINE));
    c.ok(vec![settle(0, 0)]);
    next_day(&mut c);
    c.run(u(2), bet(1, ROULETTE, 100 * MINE, 3_500 * MINE, 0));
    c.ok(vec![settle(1, 0)]);
    next_day(&mut c);
    assert!(house::edge_of(&c.s, &u(1)).accrued > 0);
    c
}

#[test]
fn a_claim_costs_no_more_than_the_claiming_accounts_own_record() {
    let mut c = with_accrual();
    let before = c.mine_of(u(1));
    let owed = house::edge_of(&c.s, &u(1)).accrued;
    let others = (c.s.house_edge.get(&u(2)).cloned(), c.s.house_closes.clone());
    let item = c.tx(u(1), TxBody::HouseClaim);
    let inputs = mine_kernel::BlockInputs {
        height: c.s.height + 1,
        time_ms: c.s.time_ms,
        beacon: None,
        seed: [0; 32],
        items: vec![item],
    };
    let mut s = c.s.clone();
    let (effects, changed) = mine_kernel::apply_tracked(&mut s, &inputs);
    assert_clean(&effects);
    c.s = s;
    assert_eq!(c.mine_of(u(1)), before + owed);
    // It writes the account, its EDGE record and the house's totals, and reads only the index and
    // the closes its own entries name: nothing of any other account moves.
    for key in &changed {
        assert!(
            matches!(
                key,
                mine_kernel::Key::Account(a) | mine_kernel::Key::HouseEdge(a) if *a == u(1)
            ) || matches!(key, mine_kernel::Key::HouseBank | mine_kernel::Key::Globals),
            "a claim wrote {key:?}"
        );
    }
    assert_eq!(
        (c.s.house_edge.get(&u(2)).cloned(), c.s.house_closes.clone()),
        others
    );
    // A second claim has nothing to take and changes nothing.
    c.refuse_tx(u(1), TxBody::HouseClaim, Refusal::ZeroAmount);
}

#[test]
fn a_claim_runs_in_the_general_lane_with_the_accounts_allowance() {
    let mut c = with_accrual();
    // Spend the account's allowance for the epoch on ordinary transfers.
    let mut sent = 0;
    loop {
        let item = c.tx(u(1), transfer(u(2), 1));
        if !refusals(&c.block(vec![item])).is_empty() {
            break;
        }
        sent += 1;
        assert!(sent < 10_000, "an allowance runs out");
    }
    assert!(sent > 0);
    c.refuse_item(c.tx(u(1), TxBody::HouseClaim), Refusal::AllowanceSpent);
}

#[test]
fn a_book_open_past_its_limit_is_returned_whole_and_earns_nothing() {
    let mut c = house();
    c.run(u(1), bet(0, ROULETTE, MINE, MINE, MINE / 10));
    let limit = c.s.params.house.round_max_ms;
    c.after(limit, vec![]);
    let effects = c.after(1, vec![]);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::HouseReturned { round: 0, .. })));
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
    assert_eq!(c.s.house.issued, 0);
}

/// A book of a round that may stay open: its stake may grow to `most`, its worst case reserved.
fn open_bet(round: u64, stake: Amount, most: Amount, max_profit: Amount, cost: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: most,
        max_profit,
        cost,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

fn step(round: u64, cost: Amount) -> Item {
    Item::Table(TableInput::HouseStep {
        round,
        cost,
        cost_frac: 0,
    })
}

#[test]
fn a_round_stays_open_across_steps_with_its_worst_case_reserved_at_acceptance() {
    let mut c = house();
    // Blackjack's shape: one unit staked, up to eight by doubles and splits, eight won at worst.
    c.run(
        u(1),
        open_bet(0, 10 * MINE, 80 * MINE, 80 * MINE, MINE / 10),
    );
    assert_eq!(c.s.house.open_profit, 80 * MINE);
    // A step credits C on what is at risk next and marks the round decided.
    c.ok(vec![step(0, MINE / 20)]);
    assert!(c.s.house_rounds[&0].decided);
    assert_eq!(c.s.house_rounds[&0].cost, MINE / 10 + MINE / 20);
    // A double: the player's own MINE locked in the round, up to its frozen most and no more.
    let raise = |round, amount| {
        Item::Table(TableInput::HouseRaise {
            round,
            amount,
            key: None,
        })
    };
    let effects = c.ok(vec![raise(0, 10 * MINE)]);
    assert!(matches!(effects[..], [Effect::HouseRaised { amount, .. }] if amount == 10 * MINE));
    assert_eq!(c.s.house_rounds[&0].stake, 20 * MINE);
    assert_eq!(c.mine_of(u(1)), 230 * MINE);
    assert_eq!(
        c.s.house.open_profit,
        80 * MINE,
        "a raise reserves nothing more"
    );
    c.refuse_item(raise(0, 60 * MINE + 1), Refusal::HouseStake);
    c.refuse_item(raise(1, MINE), Refusal::HouseRound);
    // A later step may put more than the stake at risk (a ladder's value), and its C is credited
    // on it; a decided round's step is never refused for its size, so no round is left with no
    // way to end (CASINO-GRILL review): its C is held to the most the round can have at risk,
    // its stake and its frozen maximum profit.
    c.ok(vec![step(0, 30 * MINE)]);
    assert_eq!(c.s.house_rounds[&0].cost, MINE / 10 + MINE / 20 + 30 * MINE);
    c.ok(vec![step(0, 1_000 * MINE)]);
    let c_so_far = MINE / 10 + MINE / 20 + 30 * MINE + 100 * MINE;
    assert_eq!(c.s.house_rounds[&0].cost, c_so_far);
    // It settles on its whole stake, the C of every step issued as EDGE.
    let effects = c.ok(vec![settle(0, 40 * MINE)]);
    assert!(
        matches!(effects[..], [Effect::HouseSettled { stake, edge, paid, .. }] if stake == 20 * MINE && edge == c_so_far && paid == 20 * MINE)
    );
    assert_eq!(c.mine_of(u(1)), 270 * MINE);
    assert_eq!(c.s.house.open_profit, 0);
}

#[test]
fn a_raise_and_a_settlement_in_one_block_hold_the_invariants() {
    // A raise grows the book's stake, and the same block may settle it: the settlement's stake
    // is the raised one, and the block check must read the raise before it judges the settle.
    let mut c = house();
    c.run(
        u(1),
        open_bet(0, 10 * MINE, 80 * MINE, 80 * MINE, MINE / 10),
    );
    let effects = c.ok(vec![
        Item::Table(TableInput::HouseRaise {
            round: 0,
            amount: 10 * MINE,
            key: None,
        }),
        settle(0, 40 * MINE),
    ]);
    assert!(matches!(
        effects[..],
        [Effect::HouseRaised { .. }, Effect::HouseSettled { stake, paid, .. }]
            if stake == 20 * MINE && paid == 20 * MINE
    ));
    assert_eq!(c.mine_of(u(1)), 270 * MINE);
}

#[test]
fn the_hour_sweep_and_a_gap_never_refund_a_round_after_any_outcome_exists() {
    let mut c = house();
    c.run(u(1), open_bet(0, MINE, 2 * MINE, 2 * MINE, 0));
    c.run(u(2), open_bet(1, MINE, 2 * MINE, 2 * MINE, 0));
    c.ok(vec![step(0, 0)]);
    let limit = c.s.params.house.round_max_ms;
    c.after(limit, vec![]);
    let effects = c.after(1, vec![]);
    // The undecided round goes back whole; the decided one stays open, past the limit.
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::HouseReturned { round: 1, .. })));
    assert!(c.s.house_rounds.contains_key(&0));
    // Across a gap too.
    let gap = c.s.params.gap_ms;
    c.after(gap + 1, vec![]);
    assert!(c.s.house_rounds.contains_key(&0));
    // Nor may the house layer give it back: it settles by its rule.
    c.refuse_item(
        Item::Table(TableInput::HouseReturn { round: 0 }),
        Refusal::HouseRound,
    );
    c.ok(vec![settle(0, 0)]);
    assert_eq!(c.mine_of(u(1)), 249 * MINE);
}

#[test]
fn a_gap_never_returns_a_round_whose_outcome_this_block_settles() {
    // CASINO-GRILL review, the gap sweep: a round of one draw is not `decided` until it
    // settles. The block that carries its seed settles it, even when that block comes after a
    // gap; only what is still open after the block's items goes back whole.
    let mut c = house();
    c.run(u(1), bet(0, ROULETTE, MINE, 35 * MINE, 0));
    c.run(u(2), bet(1, ROULETTE, MINE, 35 * MINE, 0));
    let gap = c.s.params.gap_ms;
    let opened = c.tx(u(3), bet(2, ROULETTE, MINE, 35 * MINE, 0));
    let effects = c.after(gap + 1, vec![settle(0, 36 * MINE), opened]);
    assert!(effects.iter().any(
        |e| matches!(e, Effect::HouseSettled { round: 0, returned, .. } if *returned == 36 * MINE)
    ));
    assert!(!effects
        .iter()
        .any(|e| matches!(e, Effect::HouseReturned { round: 0, .. })));
    assert_eq!(c.mine_of(u(1)), 285 * MINE);
    // The round with no outcome goes back whole; the book this block opened stays.
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::HouseReturned { round: 1, .. })));
    assert_eq!(c.mine_of(u(2)), 250 * MINE);
    assert!(c.s.house_rounds.contains_key(&2));
    assert_eq!(c.s.house.open_profit, 35 * MINE);
}

#[test]
fn no_bet_returns_more_than_a_thousand_times_and_a_long_shot_is_held_to_half_a_percent() {
    let mut c = house_of(500_000 * MINE);
    // 999 to 1 at most: a 1,000-times return.
    c.refuse_tx(
        u(1),
        bet(0, ROULETTE, MINE, 999 * MINE + 1, 0),
        Refusal::HouseStake,
    );
    c.run(u(1), bet(0, ROULETTE, MINE, 999 * MINE, 0));
    // K is 700,000 (K_min): A1 is 14,000, and 3,500 for a book with a bet above 100 times.
    assert_eq!(house::capacity(&c.s), 700_000 * MINE);
    let long = |round, max_profit| TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake: 20 * MINE,
        most_stake: 20 * MINE,
        max_profit,
        cost: 0,
        cost_frac: 0,
        long: true,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    c.refuse_tx(u(2), long(1, 3_500 * MINE + 1), Refusal::HouseLimit);
    c.run(u(2), long(1, 3_500 * MINE));
    assert_eq!(
        house::admission(&c.s, CRAPS, 3_501 * MINE, 3_501 * MINE, false),
        None
    );
    assert_eq!(
        house::admission(&c.s, CRAPS, 3_501 * MINE, 3_501 * MINE, true),
        Some(1)
    );
}

#[test]
fn a2_is_also_summed_across_the_whole_casino() {
    // Allocation 1,000,000 (> k_min 700,000 under D-304): K = 1,000,000, so A1 is 20,000 (2%)
    // and each table's hour and the casino's hour are 100,000 each (10%).
    let mut c = house();
    let at = |round, game, max_profit| TxBody::HouseBet {
        hand: None,
        round,
        game,
        stake: 100 * MINE,
        most_stake: 100 * MINE,
        max_profit,
        cost: 0,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    let books: Vec<(AccountId, TxBody)> = (0..4)
        .map(|i| {
            let game = [ROULETTE, CRAPS][i as usize / 2];
            (u(1 + i as u8), at(i, game, 20_000 * MINE))
        })
        .collect();
    let items = c.txs(&books);
    c.ok(items);
    // 80,000 accepted in the hour across two tables: each table has 60,000 of room left,
    // but the casino only 20,000.
    assert_eq!(c.s.house.hour_profit, 80_000 * MINE);
    assert_eq!(
        house::admission(&c.s, GameId(102), 20_000 * MINE, 20_000 * MINE, false),
        None
    );
    assert_eq!(
        house::admission(&c.s, GameId(102), 20_000 * MINE, 20_000 * MINE + 1, false),
        Some(2)
    );
    assert_eq!(house::headroom(&c.s, GameId(102), false), 20_000 * MINE);
    // A new hour starts the casino's count again.
    c.after(3_600_000, vec![]);
    assert_eq!(
        house::admission(&c.s, GameId(102), 20_000 * MINE, 100_000 * MINE, false),
        None
    );
    assert_eq!(
        house::admission(&c.s, GameId(102), 20_000 * MINE, 100_000 * MINE + 1, false),
        Some(2)
    );
}

/// A book of shared round 0 in a draw of three outcomes (a pocket, red, black): its stake, its
/// maximum profit, and what it returns on each outcome.
fn join(round: u64, stake: Amount, max_profit: Amount, returns: [Amount; 3]) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit,
        cost: stake / 100,
        cost_frac: 0,
        long: false,
        shared: Some(0),
        returns: returns.to_vec(),
        feed: 0,
    }
}

#[test]
fn the_books_of_a_shared_round_are_one_exposure_for_a1_and_a3() {
    let mut c = house();
    let pocket = |round| join(round, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]);
    let red = |round| join(round, 10 * MINE, 10 * MINE, [0, 20 * MINE, 0]);
    // The first book opens shared round 0; a shared round's number is its first book's.
    let mut stray = pocket(0);
    if let TxBody::HouseBet { shared, .. } = &mut stray {
        *shared = Some(7);
    }
    c.refuse_tx(u(1), stray, Refusal::HouseRound);
    c.run(u(1), pocket(0));
    assert_eq!(c.s.house_shared[&0].exposure, 350 * MINE);
    // Red against the pocket: on the pocket the house takes red's 10, so together they risk
    // 340; the round's exposure never shrinks as books join, and stays at 350.
    c.run(u(2), red(1));
    assert_eq!(c.s.house_shared[&0].worst(), 340 * MINE);
    assert_eq!(c.s.house_shared[&0].exposure, 350 * MINE);
    assert_eq!(c.s.house.open_profit, 350 * MINE);
    // A second pocket: 720 back on 30 staked, one exposure of 690, not 350 + 350 + 10.
    c.run(u(3), pocket(2));
    let sh = c.s.house_shared[&0].clone();
    assert_eq!(
        (sh.books, sh.staked, sh.exposure),
        (3, 30 * MINE, 690 * MINE)
    );
    assert_eq!(sh.returns, vec![720 * MINE, 20 * MINE, 0]);
    assert_eq!(c.s.house.open_profit, 690 * MINE);
    assert_eq!(c.s.house_tables[&ROULETTE].open, 690 * MINE);
    // The kernel takes no figure for the round from the house layer: a book brings what it
    // returns on each outcome, within its own stake and maximum profit, one per outcome.
    c.refuse_tx(
        u(4),
        join(3, 10 * MINE, 350 * MINE, [361 * MINE, 0, 0]),
        Refusal::HouseStake,
    );
    let mut short = pocket(3);
    if let TxBody::HouseBet { returns, .. } = &mut short {
        returns.pop();
    }
    c.refuse_tx(u(4), short, Refusal::HouseRound);
    let mut none = pocket(3);
    if let TxBody::HouseBet { returns, .. } = &mut none {
        returns.clear();
    }
    c.refuse_tx(u(4), none, Refusal::HouseStake);
    // A1 judges the round whole: 690 and 35,000 more is past 2% of K.
    c.refuse_tx(
        u(4),
        join(3, 50 * MINE, 35_000 * MINE, [35_050 * MINE, 0, 0]),
        Refusal::HouseLimit,
    );
    // Settled together, losers first: the books win at most the exposure net of what lost.
    c.ok(vec![
        settle(1, 0),
        settle(0, 360 * MINE),
        settle(2, 360 * MINE),
    ]);
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.open_profit, 0);
    assert_eq!(c.s.house_tables.get(&ROULETTE).map_or(0, |t| t.open), 0);
    assert_eq!(c.mine_of(u(1)), 600 * MINE);
    assert_eq!(c.mine_of(u(3)), 600 * MINE);
}

#[test]
fn a_shared_round_pays_no_more_than_its_exposure_whatever_its_books_claim() {
    let mut c = house();
    // Two pockets: one of them at most can come up.
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    c.run(u(2), join(1, 10 * MINE, 350 * MINE, [0, 360 * MINE, 0]));
    assert_eq!(c.s.house_shared[&0].exposure, 350 * MINE);
    // Two winners of 350 each are more than one pocket can pay: the second is refused.
    c.ok(vec![settle(0, 360 * MINE)]);
    c.refuse_item(settle(1, 360 * MINE), Refusal::HouseStake);
    c.ok(vec![settle(1, 0)]);
}

#[test]
fn a_refused_book_never_counts_in_its_shared_rounds_exposure() {
    // CASINO-GRILL finding 6: a pocket, a red book the kernel refuses, then the same pocket
    // again, in one block. Only what the kernel accepted counts: two pockets, 700 at worst.
    let mut c = house();
    let broke = AccountId([77; 32]);
    let items = vec![
        c.tx(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0])),
        c.tx(broke, join(1, 10 * MINE, 10 * MINE, [0, 20 * MINE, 0])),
        c.tx(u(2), join(1, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0])),
    ];
    let effects = c.block(items);
    assert_eq!(refusals(&effects).len(), 1);
    assert_eq!(refusals(&effects)[0].0, 1);
    let sh = c.s.house_shared[&0].clone();
    assert_eq!((sh.books, sh.exposure), (2, 700 * MINE));
    assert_eq!(c.s.house.open_profit, 700 * MINE);
    // The pocket comes up: both winners are paid in full.
    c.ok(vec![settle(0, 360 * MINE), settle(1, 360 * MINE)]);
    assert_eq!(c.mine_of(u(1)), 600 * MINE);
    assert_eq!(c.mine_of(u(2)), 600 * MINE);
}

#[test]
fn a_refused_first_book_leaves_its_rounds_number_to_the_next_book_the_kernel_accepts() {
    // The review's case: the book that gave shared round 0 its number is refused, and the books
    // after it in the block still join round 0; the first the kernel accepts opens it.
    let mut c = house();
    let broke = AccountId([77; 32]);
    let items = vec![
        c.tx(broke, join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0])),
        c.tx(u(1), join(1, 10 * MINE, 10 * MINE, [0, 20 * MINE, 0])),
        c.tx(u(2), join(2, 10 * MINE, 10 * MINE, [0, 0, 20 * MINE])),
    ];
    let effects = c.block(items);
    assert_eq!(refusals(&effects).len(), 1);
    assert_eq!(refusals(&effects)[0].0, 0);
    let sh = c.s.house_shared[&0].clone();
    // Red opened it at 10 of exposure, and black against it never shrinks it.
    assert_eq!(
        (sh.books, sh.staked, sh.exposure),
        (2, 20 * MINE, 10 * MINE)
    );
    assert_eq!(c.s.house.next_round, 3);
    // A number an accepted book holds, or one no book has reached, opens nothing: round 1's
    // number is taken (below the next round), and 9 is past the book's own.
    let mut taken = join(3, MINE, MINE, [0, 2 * MINE, 0]);
    if let TxBody::HouseBet { shared, .. } = &mut taken {
        *shared = Some(1);
    }
    c.refuse_tx(u(3), taken, Refusal::HouseRound);
    let mut ahead = join(3, MINE, MINE, [0, 2 * MINE, 0]);
    if let TxBody::HouseBet { shared, .. } = &mut ahead {
        *shared = Some(9);
    }
    c.refuse_tx(u(3), ahead, Refusal::HouseRound);
    // Settled together: red wins, black loses.
    c.ok(vec![settle(2, 0), settle(1, 20 * MINE)]);
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.open_profit, 0);
}

fn give_back(round: u64) -> Item {
    Item::Table(TableInput::HouseReturn { round })
}

fn returned(effects: &[Effect]) -> Vec<u64> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::HouseReturned { round, .. } => Some(*round),
            _ => None,
        })
        .collect()
}

#[test]
fn a_shared_round_is_given_back_whole_or_not_at_all() {
    // CASINO-GRILL finding 10: the round's sums were never reduced when one of its books was
    // given back, so a pocket left alone in a round that still counted red's 100 staked let a
    // second pocket join at 600 of exposure where the two pockets can win 700. Now giving back
    // one book of a shared round gives back every book of it, and its number takes no more.
    let mut c = house();
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    c.run(u(2), join(1, 100 * MINE, 100 * MINE, [0, 200 * MINE, 0]));
    assert_eq!(c.s.house_shared[&0].exposure, 350 * MINE);
    let effects = c.ok(vec![give_back(1)]);
    assert_eq!(returned(&effects), vec![0, 1]);
    assert!(c.s.house_rounds.is_empty());
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.open_profit, 0);
    assert_eq!(c.s.house_tables.get(&ROULETTE).map_or(0, |t| t.open), 0);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (250 * MINE, 250 * MINE));
    c.refuse_tx(
        u(3),
        join(2, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]),
        Refusal::HouseRound,
    );
}

#[test]
fn a_shared_round_with_a_decided_book_is_not_given_back_in_part() {
    // A ladder's riders are decided from their first rung: no book of their round goes back
    // while one of them is open, and once those have settled the rest goes back together.
    let mut c = house();
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    c.run(u(2), join(1, 10 * MINE, 10 * MINE, [0, 20 * MINE, 0]));
    c.run(u(3), join(2, 10 * MINE, 10 * MINE, [0, 0, 20 * MINE]));
    c.ok(vec![step(0, 0)]);
    c.refuse_item(give_back(1), Refusal::HouseRound);
    c.ok(vec![settle(0, 0)]);
    let effects = c.ok(vec![give_back(2)]);
    assert_eq!(returned(&effects), vec![1, 2]);
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.open_profit, 0);
}

#[test]
fn a_gap_returns_a_shared_round_whole_with_the_books_its_block_accepted() {
    // The sweep returns no book its block accepted, but a shared round goes back whole: a book
    // of the gap's block joins the round it returns and goes back with it.
    let mut c = house();
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    let gap = c.s.params.gap_ms;
    let joined = c.tx(u(2), join(1, 100 * MINE, 100 * MINE, [0, 200 * MINE, 0]));
    let effects = c.after(gap + 1, vec![joined]);
    assert_clean(&effects);
    assert_eq!(returned(&effects), vec![0, 1]);
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.open_profit, 0);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (250 * MINE, 250 * MINE));
    // A round with only books of the gap's block is not returned.
    let gap = c.s.params.gap_ms;
    let mut first = join(2, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]);
    if let TxBody::HouseBet { shared, .. } = &mut first {
        *shared = Some(2);
    }
    let alone = c.tx(u(3), first);
    let effects = c.after(gap + 1, vec![alone]);
    assert_clean(&effects);
    assert!(returned(&effects).is_empty());
    assert_eq!(c.s.house_shared[&2].books, 1);
}

#[test]
fn no_book_joins_a_shared_round_once_one_of_its_books_has_settled() {
    let mut c = house();
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    c.run(u(2), join(1, 10 * MINE, 10 * MINE, [0, 20 * MINE, 0]));
    c.ok(vec![settle(1, 0)]);
    assert_eq!(c.s.house_shared[&0].settled, 1);
    c.refuse_tx(
        u(3),
        join(2, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]),
        Refusal::HouseRound,
    );
    c.ok(vec![settle(0, 360 * MINE)]);
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.open_profit, 0);
}

mod economy {
    //! Over random books, closes and claims across accounts: every invariant after every block
    //! (`Chain::apply`), players' ordinary MINE moved only by the books' own returns and claims,
    //! no account's bound or unchecked MINE moved, and every account's accrual with the
    //! carry exactly what closes committed.
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 16, .. ProptestConfig::default() })]
        #[test]
        fn books_closes_and_claims_conserve(
            steps in proptest::collection::vec((0u8..5, 1u128..300, 0u8..3, 0u8..10), 1..40)
        ) {
            let mut c = house_of(120_000_000 * MINE);
            c.ok(vec![c.tx(faucet_operator(), TxBody::FaucetGrant { to: u(9), daily: false })]);
            let players = [u(1), u(2), u(3), u(4), u(9)];
            let kinds = |c: &Chain, p: AccountId| (c.bound_of(p), c.unchecked_of(p));
            let start: Vec<_> = players.iter().map(|p| kinds(&c, *p)).collect();
            for (who, stake, outcome, what) in steps {
                let round = c.s.house.next_round;
                let stake = stake * MINE / 10;
                let item = c.tx(players[who as usize], bet(round, ROULETTE, stake, 2 * stake, stake / 20));
                if c.block(vec![item]).is_empty() {
                    let returned = [0, stake, 3 * stake][outcome as usize];
                    assert_clean(&c.block(vec![settle(round, returned)]));
                }
                match what {
                    0 => { next_day(&mut c); }
                    1 => { let item = c.tx(players[who as usize], TxBody::HouseClaim); c.block(vec![item]); }
                    _ => {}
                }
            }
            for (i, p) in players.iter().enumerate() {
                prop_assert_eq!(kinds(&c, *p), start[i]);
            }
            // The index: everyone's accrual and the carry are what closes committed.
            let mut owed: u128 = 0;
            for p in players {
                let a = house::edge_of(&c.s, &p);
                owed += (a.accrued + a.claimed) * SCALE + a.accrued_frac;
            }
            prop_assert_eq!(owed + c.s.house.carry, c.s.house.committed * SCALE);
        }
    }
}

/// The chain digest's finding 1 in the kernel: a book a session key sends counts its stake
/// against the key's day, and each raise counts when it is made, against the key's day and
/// terms as they then stand. The account's own signature counts against no key; a key the
/// account does not have raises nothing.
#[test]
fn a_raise_by_a_session_key_counts_against_its_day_and_terms_now() {
    use mine_kernel::keys::EVERY_SCOPE;
    use mine_kernel::{Authority, KeyGrant, Tx};
    let mut c = house();
    let key = mine_kernel::testkit::id(61);
    let terms = |c: &Chain, limit| TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key,
            scope: EVERY_SCOPE,
            limit,
            tips: 0,
            expires: c.s.height + 10_000,
        },
    };
    let grant = terms(&c, 50 * MINE);
    c.run(u(1), grant);
    let nonce = |c: &Chain| c.s.keys[&u(1)].get(&key).unwrap().nonce;
    let spent = |c: &Chain| c.s.keys[&u(1)].get(&key).unwrap().spent;
    let item = Item::Session {
        key,
        tx: Tx {
            signer: u(1),
            nonce: nonce(&c),
            body: open_bet(0, 10 * MINE, 80 * MINE, 80 * MINE, MINE / 10),
        },
    };
    c.ok(vec![item]);
    assert_eq!(spent(&c), 10 * MINE, "the book counts what it takes now");
    let raise = |amount, key| {
        Item::Table(TableInput::HouseRaise {
            round: 0,
            amount,
            key,
        })
    };
    c.ok(vec![raise(30 * MINE, Some(key))]);
    assert_eq!(
        (spent(&c), c.s.house_rounds[&0].stake),
        (40 * MINE, 40 * MINE)
    );
    // Past the day's limit: refused, nothing locked or counted.
    c.refuse_item(raise(20 * MINE, Some(key)), Refusal::OverLimit);
    assert_eq!(
        (spent(&c), c.s.house_rounds[&0].stake),
        (40 * MINE, 40 * MINE)
    );
    // The owner's own signature.
    c.ok(vec![raise(20 * MINE, None)]);
    assert_eq!(
        (spent(&c), c.s.house_rounds[&0].stake),
        (40 * MINE, 60 * MINE)
    );
    // A key the account does not have.
    let stranger = mine_kernel::testkit::id(62);
    c.refuse_item(raise(MINE, Some(stranger)), Refusal::NoSuchKey);
    // Terms lowered under what it spent today: it adds nothing more today.
    let lower = terms(&c, 40 * MINE);
    c.run(u(1), lower);
    c.refuse_item(raise(MINE, Some(key)), Refusal::OverLimit);
    // The next day counts from nothing, against the terms now.
    let day = c.s.key_day();
    while c.s.key_day() == day {
        c.block(vec![]);
    }
    c.ok(vec![raise(10 * MINE, Some(key))]);
    assert_eq!(
        (spent(&c), c.s.house_rounds[&0].stake),
        (10 * MINE, 70 * MINE)
    );
}

/// A book that joins a hand (Ridge: a shooter's hand). The hand's books watch the same rolls, so
/// A1 judges a joining book with every open book of its hand, and at 0.5% while any of them holds
/// a long shot; A2 to A4 count each book's own maximum profit, as for any book. A hand is one
/// account's at one game.
#[test]
fn a1_and_its_long_shot_rule_judge_a_hand_as_one_exposure() {
    // K = 1,000,000 MINE: A1 20,000 a book, 5,000 a book holding a long shot.
    let mut p = settled();
    p.house.allocation = 1_000_000 * MINE;
    p.house.k_min = 250_000 * MINE;
    let mut c = house_with(p);
    // A stake its maximum profit is within 1,000 times of.
    let stake = |max_profit: Amount| (max_profit / (999 * MINE) + 1) * MINE;
    let joins = |round: u64, hand: u64, max_profit: Amount| TxBody::HouseBet {
        round,
        game: CRAPS,
        stake: stake(max_profit),
        most_stake: stake(max_profit),
        max_profit,
        cost: 0,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
        hand: Some(hand),
    };
    // The hand's first book, then a book joining it: together at A1.
    let items = c.txs(&[(u(1), bet(0, CRAPS, stake(12_000 * MINE), 12_000 * MINE, 0))]);
    c.ok(items);
    let items = c.txs(&[(u(1), joins(1, 0, 8_000 * MINE))]);
    c.ok(items);
    assert_eq!(c.s.house_rounds[&1].hand, Some(0));
    assert_eq!(c.s.house_rounds[&0].hand, None);
    // One more unit over A1 for the hand: refused, though alone it is a small book.
    c.refuse_tx(u(1), joins(2, 0, 1), Refusal::HouseLimit);
    // The same book alone, as a round of its own, is admitted: A1 is per exposure.
    let items = c.txs(&[(u(1), bet(2, CRAPS, MINE, 1, 0))]);
    c.ok(items);
    // Once the hand's first book settles, the hand holds only the joined book.
    c.ok(vec![settle(0, 0)]);
    let items = c.txs(&[(u(1), joins(3, 0, 12_000 * MINE))]);
    c.ok(items);
    // A hand is one account's: another account cannot join it.
    c.refuse_tx(u(2), joins(4, 0, MINE), Refusal::HouseRound);
    // A hand whose book holds a long shot holds every book joining it to 0.5%.
    let mut long = bet(10, CRAPS, stake(4_000 * MINE), 4_000 * MINE, 0);
    if let TxBody::HouseBet { long: l, .. } = &mut long {
        *l = true;
    }
    let items = c.txs(&[(u(3), long)]);
    c.ok(items);
    // The house won the first book's stake: K, and A1 with it, moved a little.
    let room = house::capacity(&c.s) * 50 / 10_000 - 4_000 * MINE;
    assert_eq!(
        house::admission(&c.s, CRAPS, 4_000 * MINE + room, room, true),
        None
    );
    c.refuse_tx(u(3), joins(11, 10, room + 1), Refusal::HouseLimit);
    let items = c.txs(&[(u(3), joins(11, 10, room))]);
    c.ok(items);
    // A2 to A4 count each book's own maximum profit.
    let open: Amount = c.s.house_rounds.values().map(|r| r.max_profit).sum();
    assert_eq!(c.s.house.open_profit, open);
}

/// Review item 20 (EDGE accounting): the sub-unit remainder of a book's expected cost C is
/// never rounded away. It accumulates in the account's `frac` — inside a stepped round's
/// `cost_frac` before that — and becomes a whole unit on a later credit, so the EDGE an
/// account holds is the exact floor of its books' summed expected cost, win or lose, across
/// books, steps and days.
#[test]
fn the_sub_unit_remainder_of_cost_carries_exactly_across_books_and_steps() {
    let mut c = house();
    // A bet whose whole C is zero but whose remainder is SCALE/2 + 1 (10^-18 units).
    let half = SCALE / 2 + 1;
    let book = |round: u64, cost: Amount, frac: u128| TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake: 10 * MINE,
        most_stake: 10 * MINE,
        max_profit: MINE,
        cost,
        cost_frac: frac,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    // Two books of (SCALE/2 + 1) each: their exact C sums to SCALE + 2, so one whole unit is
    // pending and the remainder is 2 — nothing of the first book's half was lost.
    for round in 0..2 {
        c.run(u(1), book(round, 0, half));
        c.ok(vec![settle(round, 0)]);
    }
    let a = house::edge_of(&c.s, &u(1));
    assert_eq!(a.pending, vec![(c.s.day, 1)]);
    assert_eq!(a.frac, 2);
    assert_eq!(c.s.house.issued, 1);
    // A stepped book: acceptance remainder SCALE - 1, then a step of the same. Inside the
    // round the two remainders carry to cost 1 and remainder SCALE - 2; settling adds 1 unit
    // and that remainder to the account's 2, exactly SCALE: one more unit, remainder 0.
    c.run(u(1), book(2, 0, SCALE - 1));
    c.ok(vec![Item::Table(TableInput::HouseStep {
        round: 2,
        cost: 0,
        cost_frac: SCALE - 1,
    })]);
    let r = &c.s.house_rounds[&2];
    assert_eq!((r.cost, r.cost_frac), (1, SCALE - 2));
    c.ok(vec![settle(2, 0)]);
    let a = house::edge_of(&c.s, &u(1));
    // The three books' exact C summed to exactly 3 units: the account holds 3, remainder 0.
    assert_eq!(a.pending, vec![(c.s.day, 3)]);
    assert_eq!(a.frac, 0);
    assert_eq!(c.s.house.issued, 3);
    // At the activation boundary the whole 3 become eligible and join the supply.
    next_day(&mut c);
    next_day(&mut c);
    let a = house::edge_of(&c.s, &u(1));
    assert_eq!((a.eligible, a.pending.len(), a.frac), (3, 0, 0));
    assert_eq!(c.s.house.supply, 3);
}

/// The same carry under a take from the Hearth: the take cancels whole pending units only and
/// leaves the account's sub-unit remainder, so what stands afterwards is still the exact
/// floor of the expected cost less what was handed back.
#[test]
fn a_hearth_take_cancels_whole_units_and_keeps_the_exact_remainder() {
    let mut c = house();
    let gift = c.tx(u(2), TxBody::HearthGive { amount: 100 * MINE });
    c.ok(vec![gift]);
    // C = MINE/10 + SCALE/2: one tenth of a MINE whole, plus half a unit of remainder.
    let book = |round: u64| TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake: 40 * MINE,
        most_stake: 40 * MINE,
        max_profit: MINE,
        cost: MINE / 10,
        cost_frac: SCALE / 2,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    c.run(u(1), book(0));
    c.ok(vec![settle(0, 0)]);
    // Pending: MINE/10 whole units (the half unit is still only a remainder).
    let a = house::edge_of(&c.s, &u(1));
    assert_eq!(a.pending, vec![(c.s.day, MINE / 10)]);
    assert_eq!(a.frac, SCALE / 2);
    assert_eq!(c.s.house.issued, MINE / 10);
    // Down by the whole stake: the take is the day's whole-unit C, MINE/10, and it cancels
    // exactly that much of today's pending EDGE.
    let fx = c.run(u(1), TxBody::HearthTake);
    assert!(fx.contains(&Effect::HearthTaken {
        account: u(1),
        amount: MINE / 10,
        edge: MINE / 10,
    }));
    let a = house::edge_of(&c.s, &u(1));
    assert!(a.pending.is_empty());
    assert_eq!(
        a.frac,
        SCALE / 2,
        "the sub-unit remainder is never cancelled"
    );
    assert_eq!(c.s.house.issued, 0);
    // The next book's exact C (MINE/10 + 1/2 unit) joins the standing half unit: exactly
    // MINE/10 + 1 whole units, remainder 0.
    c.run(u(1), book(1));
    c.ok(vec![settle(1, 0)]);
    let a = house::edge_of(&c.s, &u(1));
    assert_eq!(a.pending, vec![(c.s.day, MINE / 10 + 1)]);
    assert_eq!(a.frac, 0);
    assert_eq!(c.s.house.issued, MINE / 10 + 1);
}

#[test]
fn aud09_house_hour_ms_stays_60m_under_20m_mining_epochs() {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.house.allocation = 1_000_000 * MINE;
    let mut c = house_with(p);
    c.fund(&[(u(1), 2)]);
    assert_eq!(c.s.params.epoch_ms, 1_200_000);
    assert_eq!(c.s.params.house.hour_ms, 3_600_000);

    // Align cleanly to the start of the next 60-minute wall-clock hour.
    let cur_hour = house::hour_at(c.s.params.genesis_ms, c.s.params.house.hour_ms, c.s.time_ms);
    let hour_start = c.s.params.genesis_ms + (cur_hour + 1) * c.s.params.house.hour_ms;
    c.at(hour_start, None, vec![]);
    let base_epoch = c.s.epoch;
    let initial_hour = house::hour_at(c.s.params.genesis_ms, c.s.params.house.hour_ms, c.s.time_ms);

    let make_bet = |round| bet(round, ROULETTE, 50 * MINE, 100 * MINE, 0);
    c.run(u(1), make_bet(0));
    assert_eq!(c.s.house.hour_profit, 100 * MINE);

    // Advance 20 minutes: mining epoch rolls (+1), but EDGE A2 hourly cap must NOT reset!
    c.after(1_200_000, vec![]);
    assert_eq!(c.s.epoch, base_epoch + 1);
    assert_eq!(
        house::hour_at(c.s.params.genesis_ms, c.s.params.house.hour_ms, c.s.time_ms),
        initial_hour
    );
    c.run(u(1), make_bet(1));
    assert_eq!(
        c.s.house.hour_profit,
        200 * MINE,
        "A2 hourly exposure must accumulate across 20-minute mining epochs within the same wall-clock hour"
    );

    // Advance another 40 minutes (60 minutes total): mining epoch advances +3 and A2 hour rolls.
    c.after(2_400_000, vec![]);
    assert_eq!(c.s.epoch, base_epoch + 3);
    assert_eq!(
        house::hour_at(c.s.params.genesis_ms, c.s.params.house.hour_ms, c.s.time_ms),
        initial_hour + 1
    );
    c.run(u(1), make_bet(2));
    assert_eq!(c.s.house.hour_profit, 100 * MINE);
}
