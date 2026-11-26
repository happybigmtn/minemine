//! Mined MINE is ordinary MINE the moment it lands (GDD decision 150, the owner's of 2026-11-15:
//! "any mine you mine is immediately eligible for trading, for games, in tournaments, or at the
//! casino"). It supersedes the raw kind of decision 67 and decision 74's "only a public table frees
//! it", and grill decision G21 for mined MINE. Two restrictions stay: a grant's bound MINE is free
//! and is still refused by the casino, Trade and transfers; and of unchecked MINE an account may
//! spend only what it has had checked (decision 75), now wherever MINE is spent.

mod common;

use common::*;
use mine_kernel::{
    AccountId, Amount, GameId, Item, MinuteShares, Params, Refusal, Side, TxBody, MINE,
};

const ROULETTE: GameId = GameId(100);

/// A book of `stake` on Roulette that can win up to its stake again.
fn bet(round: u64, stake: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit: stake,
        cost: stake / 20,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

fn trade(mine: Amount) -> TxBody {
    TxBody::FwdOpen {
        side: Side::Buy,
        mine,
        least: 0,
    }
}

fn landing(epoch: u64, minute: u8, accounts: &[AccountId]) -> Item {
    Item::Minute(MinuteShares {
        epoch,
        minute,
        accounts: accounts.to_vec(),
    })
}

/// Tables open, a house of a million MINE, and accounts 1 to 4 have each mined one minute alone,
/// 250 MINE each, with nothing done to the MINE by hand.
fn mined() -> Chain {
    // The forward open, as at genesis (`rules_forward.rs`, `real`).
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.fee_router_enabled = false;
    p.epoch_pool = 5_000 * MINE;
    p.halving_epochs = 15_000;
    p.tiers = vec![MINE, 10 * MINE, 100 * MINE, 1_000 * MINE];
    p.first_grant = 20 * MINE;
    p.daily_light = 2 * MINE;
    p.house.allocation = 1_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    c.mine(&[
        (u(1), minutes(0, 1)),
        (u(2), minutes(1, 1)),
        (u(3), minutes(2, 1)),
        (u(4), minutes(3, 1)),
    ]);
    c
}

/// Everything account `who` holds that it could spend or play: its whole balance.
fn held(c: &Chain, who: AccountId) -> Amount {
    c.s.accounts.get(&who).map_or(0, |a| a.mine + a.bound)
}

#[test]
fn mined_mine_is_bet_at_the_house_traded_sent_and_played_at_a_tournament_at_once() {
    let mut c = mined();
    for n in 1..=4 {
        assert_eq!(c.mine_of(u(n)), 250 * MINE, "mined MINE is ordinary MINE");
    }
    // The casino.
    assert_eq!(c.run(u(1), bet(c.s.house.next_round, 10 * MINE)), vec![]);
    assert_eq!(c.mine_of(u(1)), 240 * MINE);
    // Trade.
    let fx = c.run(u(2), trade(10 * MINE));
    assert!(refusals(&fx).is_empty(), "{fx:?}");
    assert!(c.s.positions.get(&u(2)).is_some_and(|p| p.buy > 0));
    // A tournament, a public one and a private room alike.
    let tier = 1;
    let buy_in = c.s.buy_in(tier).expect("the lowest tier");
    assert_eq!(c.run(u(3), enter(batched(tier))), vec![]);
    assert_eq!(c.run(u(4), enter(room(tier, 7))), vec![]);
    assert_eq!(c.mine_of(u(3)), 250 * MINE - buy_in);
    assert_eq!(c.mine_of(u(4)), 250 * MINE - buy_in);
    // Sent.
    assert_eq!(c.run(u(1), transfer(u(5), MINE)), vec![]);
    assert_eq!(c.mine_of(u(5)), MINE);
}

#[test]
fn a_share_that_has_just_landed_is_bet_and_traded_before_its_hour_is_checked() {
    let mut c = mined();
    // Account 1 has had 250 MINE checked; in the hour the chain is in, its first minute lands,
    // unchecked, and it spends its whole balance at once: 250 checked and 250 unchecked.
    let epoch = c.s.epoch;
    let day_epochs = c.s.params.day_epochs;
    let start = c.time_of(epoch / day_epochs, epoch % day_epochs);
    let fx = c.at(start + 60_000, None, vec![landing(epoch, 0, &[u(1)])]);
    assert_clean(&fx);
    assert_eq!(c.mine_of(u(1)), 500 * MINE);
    assert_eq!(c.run(u(1), bet(c.s.house.next_round, 300 * MINE)), vec![]);
    let fx = c.run(u(1), trade(200 * MINE));
    assert!(refusals(&fx).is_empty(), "{fx:?}");
    // The trade takes whole sets of the offer: less than a MINE is left of the 500.
    assert!(c.mine_of(u(1)) < MINE);
    assert!(c.s.positions.get(&u(1)).is_some_and(|p| p.buy > 0));
}

#[test]
fn unchecked_mine_is_spent_only_as_far_as_the_account_has_had_mine_checked() {
    let mut c = mined();
    // Account 1 has had 250 MINE checked. Four minutes land in this epoch: 1,000 MINE unchecked.
    let epoch = c.s.epoch;
    let day_epochs = c.s.params.day_epochs;
    let start = c.time_of(epoch / day_epochs, epoch % day_epochs);
    for minute in 0..4u8 {
        let fx = c.at(
            start + (minute as u64 + 1) * 60_000,
            None,
            vec![landing(epoch, minute, &[u(1)])],
        );
        assert_clean(&fx);
    }
    assert_eq!(c.mine_of(u(1)), 1_250 * MINE);
    // Its checked 250 and 250 of the unchecked can go anywhere; not a unit more.
    assert_eq!(c.run(u(1), transfer(u(6), 400 * MINE)), vec![]);
    assert_eq!(c.run(u(1), bet(c.s.house.next_round, 100 * MINE)), vec![]);
    c.refuse_tx(u(1), transfer(u(6), 1), Refusal::Insufficient);
    c.refuse_tx(u(1), bet(c.s.house.next_round, MINE), Refusal::Insufficient);
    c.refuse_tx(u(1), trade(MINE), Refusal::Insufficient);
    c.refuse_tx(u(1), enter(LOWEST), Refusal::Insufficient);
    assert_eq!(c.mine_of(u(1)), 750 * MINE);
}

#[test]
fn a_void_takes_back_what_is_left_and_what_got_away_is_owed_never_more_than_was_checked() {
    let mut c = mined();
    let epoch = c.s.epoch;
    let day_epochs = c.s.params.day_epochs;
    let start = c.time_of(epoch / day_epochs, epoch % day_epochs);
    for minute in 0..4u8 {
        c.at(
            start + (minute as u64 + 1) * 60_000,
            None,
            vec![landing(epoch, minute, &[u(1)])],
        );
    }
    // It sends away all it may: its 250 checked MINE and 250 of the 1,000 unchecked.
    assert_eq!(c.run(u(1), transfer(u(6), 500 * MINE)), vec![]);
    // The epoch's check fails: the 750 still here are taken back, and 250 are owed.
    let total = held(&c, u(1)) + held(&c, u(6));
    let fin = epoch + c.s.params.credit_after_epochs;
    c.goto(fin / day_epochs, fin % day_epochs, vec![]);
    let fx = c.ok(vec![Item::Check(mine_kernel::HourCheck {
        epoch,
        passed: vec![],
    })]);
    assert!(refusals(&fx).is_empty());
    assert_eq!(c.mine_of(u(1)), 0);
    assert_eq!(c.s.accounts[&u(1)].debt, 250 * MINE);
    assert_eq!(c.s.supply.owed, 250 * MINE);
    assert_eq!(held(&c, u(1)) + held(&c, u(6)), total - 750 * MINE);
}

#[test]
fn a_starter_grant_is_unrestricted_while_legacy_bound_mine_stays_restricted() {
    let mut c = mined();
    // Fresh starter grant lands in ordinary `account.mine` and works across House, Trade, Transfer, and Lowest tables.
    c.ok(vec![c.tx(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(8),
            daily: false,
        },
    )]);
    assert!(c.mine_of(u(8)) > 0 && c.bound_of(u(8)) == 0);
    assert_eq!(c.run(u(8), bet(c.s.house.next_round, MINE)), vec![]);
    assert!(refusals(&c.run(u(8), trade(MINE))).is_empty());
    assert_eq!(c.run(u(8), transfer(u(1), MINE)), vec![]);
    assert_eq!(c.run(u(8), enter(LOWEST)), vec![]);

    // Legacy `account.bound` balances remain restricted to lowest-tier public tables.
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
    c.refuse_tx(u(9), bet(c.s.house.next_round, MINE), Refusal::Insufficient);
    c.refuse_tx(u(9), trade(MINE), Refusal::Insufficient);
    c.refuse_tx(u(9), transfer(u(1), MINE), Refusal::Insufficient);
    // It still buys a seat at the lowest tier's public tables.
    assert_eq!(c.run(u(9), enter(LOWEST)), vec![]);
    assert!(c.bound_of(u(9)) < bound);
}
