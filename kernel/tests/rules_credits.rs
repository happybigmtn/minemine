//! Mining credits (GDD 9.1, "Crediting", "Mined MINE arrives bound" and "What a false claim can do
//! with an unchecked share"; decisions 66 to 68, 70 and 71; 10.7, invariants 3 and 4), one rule a
//! test. The mining layer says who did a minute's work and whose check passed; these tests are
//! what the kernel does with that.

mod common;

use common::*;
use mine_kernel::state::Share;
use mine_kernel::{
    AccountId, Asset, Effect, FirstCheck, HourCheck, Item, MiningClose, MinuteShares, Refusal,
    TxBody, MINE,
};

fn landing(epoch: u64, minute: u8, accounts: &[AccountId]) -> Item {
    Item::Minute(MinuteShares {
        epoch,
        minute,
        accounts: accounts.to_vec(),
    })
}

fn check(epoch: u64, passed: &[AccountId]) -> Item {
    Item::Check(HourCheck {
        epoch,
        passed: passed.to_vec(),
    })
}

/// Lands the first `count` minutes of the hour the chain is in for one account, a minute after
/// each closes, and returns that hour.
fn land(c: &mut Chain, who: AccountId, count: u8) -> u64 {
    let epoch = c.s.epoch;
    let start = c.time_of(epoch / 24, epoch % 24);
    for minute in 0..count {
        let effects = c.at(
            start + (minute as u64 + 1) * MINUTE,
            None,
            vec![landing(epoch, minute, &[who])],
        );
        assert_clean(&effects);
    }
    epoch
}

/// Moves to the hour in which `epoch` can be made final.
fn to_check(c: &mut Chain, epoch: u64) {
    c.goto((epoch + 3) / 24, (epoch + 3) % 24, vec![]);
}

/// Tables open; account 1 has passed a check for 1,000 MINE, freed by hand, and account 2 holds
/// 1,000 ordinary MINE. The chain stands at the beginning of an hour.
fn proven() -> Chain {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    assert_eq!(c.s.accounts[&u(1)].checked, 1_000 * MINE);
    let next = c.s.epoch + 1;
    c.goto(next / 24, next % 24, vec![]);
    c
}

#[test]
fn a_new_accounts_shares_wait_for_its_first_check() {
    let mut c = Chain::settled();
    c.after(5 * MINUTE, vec![]);
    let effects = c.ok(vec![landing(0, 0, &[u(1)])]);
    assert_eq!(
        effects,
        vec![Effect::MinuteLanded {
            epoch: 0,
            minute: 0,
            each: 250 * MINE,
            shares: 1,
            landed: 0,
            waiting: 250 * MINE,
        }]
    );
    // Nothing exists yet: not the account, not the MINE (decision 71).
    assert!(!c.s.accounts.contains_key(&u(1)));
    assert_eq!((c.s.supply.unchecked, c.s.supply.mined), (0, 0));
    assert_eq!(c.s.mining.pending, 250 * MINE);
    assert_eq!(
        c.s.shares[&(0, u(1))],
        Share {
            minutes: 1,
            waiting: 250 * MINE,
            earliest: 250 * MINE,
            ..Share::default()
        }
    );
    // Its check passes: the share is credited, bound, and the treasury with it.
    to_check(&mut c, 0);
    let effects = c.ok(vec![check(0, &[u(1)])]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: 250 * MINE,
            treasury: 250 * MINE,
            builders: 125 * MINE,
            shares: 1,
        }]
    );
    assert_eq!(c.mine_of(u(1)), 0);
    assert_eq!(c.mined_of(u(1)), (250 * MINE, 0));
    assert_eq!(c.s.accounts[&u(1)].checked, 250 * MINE);
    assert!(c.s.shares.is_empty());
    assert_eq!(c.s.mining.pending, 0);
}

#[test]
fn after_its_first_check_a_share_lands_as_its_minute_closes_and_is_provisional() {
    let mut c = Chain::settled();
    c.mine(&[(u(1), minutes(0, 1))]);
    assert_eq!(c.s.epoch, 3);
    // Minute 0 of this hour has not closed.
    c.refuse_item(landing(3, 0, &[u(1)]), Refusal::BadMinute);
    c.after(MINUTE, vec![]);
    let effects = c.ok(vec![landing(3, 0, &[u(1)])]);
    assert_eq!(
        effects,
        vec![Effect::MinuteLanded {
            epoch: 3,
            minute: 0,
            each: 250 * MINE,
            shares: 1,
            landed: 250 * MINE,
            waiting: 0,
        }]
    );
    // It is in the account at once, as bound MINE that is not yet checked (decision 68).
    assert_eq!(c.mined_of(u(1)), (250 * MINE, 250 * MINE));
    assert_eq!(c.s.accounts[&u(1)].open_shares, 1);
    // It exists, and the treasury is credited nothing for it until the hour is final.
    assert_eq!(c.s.supply.unchecked, 250 * MINE);
    assert_eq!(
        (c.s.supply.mined, c.s.supply.treasury_credit),
        (250 * MINE, 250 * MINE)
    );
    // It cannot be sent or traded.
    c.refuse_tx(u(1), transfer(u(2), MINE), Refusal::Insufficient);
    c.refuse_tx(u(1), swap(Asset::Mine, MINE, 0), Refusal::Insufficient);

    // A minute lands once, in an hour that is not final and not ahead, with accounts in order.
    c.refuse_item(landing(3, 0, &[u(2)]), Refusal::BadMinute);
    c.refuse_item(landing(0, 5, &[u(1)]), Refusal::BadMinute);
    c.refuse_item(landing(4, 0, &[u(1)]), Refusal::BadMinute);
    c.refuse_item(landing(2, 60, &[u(1)]), Refusal::BadMinute);
    c.refuse_item(landing(2, 0, &[u(2), u(1)]), Refusal::BadMinute);
    c.refuse_item(landing(2, 0, &[u(1), u(1)]), Refusal::BadMinute);

    // The check passes: the share is mined by work, and the treasury is credited now.
    to_check(&mut c, 3);
    let effects = c.ok(vec![check(3, &[u(1)])]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 3,
            miners: 250 * MINE,
            treasury: 250 * MINE,
            builders: 125 * MINE,
            shares: 1,
        }]
    );
    assert_eq!(c.mined_of(u(1)), (500 * MINE, 0));
    assert_eq!(c.s.supply.unchecked, 0);
    assert_eq!(c.s.supply.treasury_credit, 500 * MINE);
    assert_eq!(c.s.accounts[&u(1)].open_shares, 0);
}

#[test]
fn a_check_is_refused_before_the_close_of_the_second_hour_after_or_twice_or_out_of_order() {
    let mut c = Chain::settled();
    c.after(2 * MINUTE, vec![landing(0, 0, &[u(1)])]);
    c.goto(0, 2, vec![]);
    c.refuse_item(check(0, &[u(1)]), Refusal::BadCheck);
    c.goto(0, 3, vec![]);
    c.refuse_item(check(0, &[u(2), u(1)]), Refusal::BadCheck);
    c.refuse_item(check(1, &[]), Refusal::BadCheck);
    c.ok(vec![check(0, &[u(1)])]);
    c.refuse_item(check(0, &[u(1)]), Refusal::BadCheck);
    // An hour whose minutes have begun to land is closed by its check, not by a whole close.
    c.after(2 * MINUTE, vec![landing(3, 0, &[u(1)])]);
    c.goto(0, 6, vec![]);
    c.refuse_item(
        Item::Mining(MiningClose {
            epoch: 3,
            shares: vec![],
        }),
        Refusal::BadMiningClose,
    );
}

#[test]
fn a_failed_check_takes_the_share_back_and_credits_nobody() {
    let mut c = Chain::settled();
    c.mine(&[(u(1), minutes(0, 1))]);
    let before = c.s.supply;
    let epoch = land(&mut c, u(1), 2);
    assert_eq!(c.mined_of(u(1)), (250 * MINE, 500 * MINE));
    to_check(&mut c, epoch);
    // Nobody passed: the hour is void.
    let effects = c.ok(vec![check(epoch, &[])]);
    assert_eq!(
        effects,
        vec![
            Effect::Mined {
                epoch,
                miners: 0,
                treasury: 0,
                builders: 0,
                shares: 0,
            },
            Effect::Voided {
                epoch,
                accounts: 1,
                taken: 500 * MINE,
                owed: 0,
            },
        ]
    );
    // What was checked before is untouched, and supply is as it was.
    assert_eq!(c.mined_of(u(1)), (250 * MINE, 0));
    assert_eq!(c.s.supply, before);
    assert_eq!(c.s.accounts[&u(1)].debt, 0);
}

#[test]
fn a_check_that_never_arrives_voids_the_hour() {
    let mut c = Chain::settled();
    c.mine(&[(u(1), minutes(0, 1))]);
    let first = land(&mut c, u(1), 1);
    c.goto(0, first + 1, vec![]);
    let second = land(&mut c, u(1), 1);
    to_check(&mut c, second);
    // The later hour is checked and the earlier one never was.
    let effects = c.ok(vec![check(second, &[u(1)])]);
    assert_eq!(
        count(&effects, |e| matches!(
            e,
            Effect::Voided { accounts: 1, taken, .. } if *taken == 250 * MINE
        )),
        1
    );
    assert_eq!(c.mined_of(u(1)), (500 * MINE, 0));
    assert_eq!(c.s.mining.next_epoch, second + 1);
}

#[test]
fn mined_mine_is_played_at_a_public_table_or_staked_and_only_the_table_frees_it() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(2), 4)]);
    c.mine(&[(u(1), minutes(0, 4))]);
    c.open_staking();
    assert_eq!((c.mine_of(u(1)), c.mined_of(u(1))), (0, (1_000 * MINE, 0)));
    // It cannot be sent, given with an invite, traded, set aside for a key, or played in a room.
    let none = Refusal::Insufficient;
    c.refuse_tx(u(1), transfer(u(2), MINE), none);
    c.refuse_tx(
        u(1),
        TxBody::Invite {
            to: u(40),
            amount: MINE,
        },
        none,
    );
    c.refuse_tx(u(1), swap(Asset::Mine, MINE, 0), none);
    c.refuse_tx(
        u(1),
        TxBody::Delegate {
            key: u(50),
            budget: MINE,
            expires_epoch: 1_000,
            agent_bps: 0,
        },
        none,
    );
    c.refuse_tx(u(1), enter(room(0, 7)), none);
    // A stake takes it, and gives it back still bound: a stake earns but does not free.
    c.run(
        u(1),
        TxBody::Stake {
            amount: 400 * MINE,
            months: 0,
        },
    );
    assert_eq!(c.mined_of(u(1)), (600 * MINE, 0));
    assert_eq!(c.s.stakes[&u(1)].bound, 400 * MINE);
    c.run(u(1), TxBody::Unstake { amount: 400 * MINE });
    let day = c.s.day + 30;
    c.goto(day, 0, vec![]);
    assert_eq!((c.mine_of(u(1)), c.mined_of(u(1))), (0, (1_000 * MINE, 0)));
    // A public table takes it as a buy-in, and what the table pays is ordinary MINE.
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    assert_eq!(
        c.s.tables[&mine_kernel::TableId(0)].seats[0].mined,
        100 * MINE
    );
    c.settle(0, vec![196 * MINE, 0]);
    assert_eq!(
        (c.mine_of(u(1)), c.mined_of(u(1))),
        (196 * MINE, (900 * MINE, 0))
    );
    c.run(u(1), transfer(u(2), 196 * MINE));
}

#[test]
fn what_is_won_with_unchecked_mine_is_kept_until_the_check_and_is_then_ordinary() {
    let mut c = proven();
    let epoch = land(&mut c, u(1), 1);
    assert_eq!(
        (c.mine_of(u(1)), c.mined_of(u(1))),
        (1_000 * MINE, (0, 250 * MINE))
    );
    // The buy-in of 100 is unchecked MINE, and the account wins the table.
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    assert_eq!(c.s.holds.len(), 0);
    assert_eq!(c.s.accounts[&u(1)].in_play, 100 * MINE);
    c.settle(0, vec![196 * MINE, 0]);
    // The winnings are not in the account's ordinary MINE: they wait with the hour's shares.
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
    assert_eq!(c.s.shares[&(epoch, u(1))].held, 196 * MINE);
    c.refuse_tx(u(1), transfer(u(2), 1_001 * MINE), Refusal::Insufficient);
    // The check passes: they are ordinary MINE, and the rest of the share is checked.
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[u(1)])]);
    assert_eq!(
        (c.mine_of(u(1)), c.mined_of(u(1))),
        (1_196 * MINE, (150 * MINE, 0))
    );
    assert_eq!(c.s.accounts[&u(1)].in_play, 0);
    c.run(u(1), transfer(u(2), 1_196 * MINE));
}

#[test]
fn a_failed_check_takes_back_what_was_won_with_the_share_as_well() {
    let mut c = proven();
    let epoch = land(&mut c, u(1), 1);
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.settle(0, vec![196 * MINE, 0]);
    to_check(&mut c, epoch);
    let effects = c.ok(vec![check(epoch, &[])]);
    // 250 landed: 150 is still in the account, and 100 comes out of the 196 it won.
    assert_eq!(
        the(&effects, |e| match e {
            Effect::Voided { taken, owed, .. } => Some((*taken, *owed)),
            _ => None,
        }),
        (250 * MINE, 0)
    );
    assert_eq!((c.mine_of(u(1)), c.mined_of(u(1))), (1_096 * MINE, (0, 0)));
}

#[test]
fn what_a_failed_check_cannot_take_back_is_owed_and_later_shares_pay_it() {
    let mut c = proven();
    let epoch = land(&mut c, u(1), 1);
    // The account loses 100 unchecked MINE to another seat.
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.settle(0, vec![0, 196 * MINE]);
    assert_eq!(c.mined_of(u(1)), (0, 150 * MINE));
    to_check(&mut c, epoch);
    let supply = c.s.supply;
    let effects = c.ok(vec![check(epoch, &[])]);
    assert_eq!(
        the(&effects, |e| match e {
            Effect::Voided { taken, owed, .. } => Some((*taken, *owed)),
            _ => None,
        }),
        (150 * MINE, 100 * MINE)
    );
    // The 100 that got away still exist, in another account, and are owed.
    assert_eq!(c.s.accounts[&u(1)].debt, 100 * MINE);
    assert_eq!(c.s.supply.owed, 100 * MINE);
    assert_eq!(c.s.supply.unchecked, supply.unchecked - 250 * MINE);
    assert_eq!(c.s.supply.mined, supply.mined);
    // Its next share pays the debt before anything lands.
    let next = land(&mut c, u(1), 1);
    assert_eq!(c.mined_of(u(1)), (0, 150 * MINE));
    assert_eq!(c.s.accounts[&u(1)].debt, 0);
    assert_eq!(c.s.shares[&(next, u(1))].withheld, 100 * MINE);
    to_check(&mut c, next);
    c.ok(vec![check(next, &[u(1)])]);
    // The whole share was honest work: it is mined, and what was kept back settles the debt.
    assert_eq!(c.s.supply.mined, supply.mined + 250 * MINE);
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.mined_of(u(1)), (150 * MINE, 0));
}

#[test]
fn an_account_has_in_play_unchecked_no_more_than_it_has_had_checked() {
    let mut c = Chain::settled();
    c.open_tables();
    // Account 1 passes its first check for a fifth of one minute: 50 MINE.
    c.mine(&[(u(1), 1), (u(2), 1), (u(3), 1), (u(4), 1), (u(5), 1)]);
    assert_eq!(c.s.accounts[&u(1)].checked, 50 * MINE);
    let next = c.s.epoch + 1;
    c.goto(next / 24, next % 24, vec![]);
    land(&mut c, u(1), 1);
    assert_eq!(c.mined_of(u(1)), (50 * MINE, 250 * MINE));
    // A buy-in of 100: the 50 checked, and 50 unchecked, which is all it may have in play.
    c.run(u(1), enter(batched(2)));
    let hold = c.s.holds[&(batched(2), u(1))];
    assert_eq!((hold.mined, hold.fresh), (50 * MINE, 50 * MINE));
    assert_eq!(c.s.accounts[&u(1)].in_play, 50 * MINE);
    // It holds 200 more unchecked MINE and cannot put one of them into play.
    assert_eq!(c.mined_of(u(1)), (0, 200 * MINE));
    c.refuse_tx(u(1), enter(batched(1)), Refusal::Insufficient);
    c.refuse_tx(u(1), enter(LOWEST), Refusal::Insufficient);
    // Leaving gives each part back as what it was.
    c.run(u(1), TxBody::Leave { lobby: batched(2) });
    assert_eq!(c.mined_of(u(1)), (50 * MINE, 250 * MINE));
    assert_eq!(c.s.accounts[&u(1)].in_play, 0);
}

#[test]
fn a_fleet_accounts_shares_wait_for_the_check_and_go_to_the_faucet_and_the_bots() {
    let mut c = Chain::settled();
    c.mine(&[(fleet(0), 1)]);
    let (faucet, bots) = (
        c.rule(mine_kernel::RuleAccount::Faucet),
        c.rule(mine_kernel::RuleAccount::Bots),
    );
    c.after(2 * MINUTE, vec![landing(3, 0, &[fleet(0)])]);
    assert_eq!(c.s.supply.unchecked, 0);
    assert_eq!(c.rule(mine_kernel::RuleAccount::Faucet), faucet);
    to_check(&mut c, 3);
    c.ok(vec![check(3, &[fleet(0)])]);
    // 250 mined: two parts to the faucet and one to the bots, beside their shares of the
    // treasury's 250.
    assert_eq!(
        c.rule(mine_kernel::RuleAccount::Faucet) - faucet,
        ratio(250 * MINE, 2, 3) + 10 * MINE
    );
    assert_eq!(
        c.rule(mine_kernel::RuleAccount::Bots) - bots,
        250 * MINE - ratio(250 * MINE, 2, 3) + 25 * MINE
    );
}

fn first(account: AccountId) -> Item {
    Item::FirstCheck(FirstCheck { account })
}

#[test]
fn a_first_check_lands_a_new_accounts_share_at_once_and_its_hour_counts_it_once() {
    let mut c = Chain::settled();
    c.after(MINUTE, vec![]);
    c.ok(vec![landing(0, 0, &[u(1)])]);
    // Nothing lands before a check passes (decision 71).
    assert!(!c.s.accounts.contains_key(&u(1)));
    let effects = c.ok(vec![first(u(1))]);
    assert_eq!(
        effects,
        vec![Effect::FirstChecked {
            account: u(1),
            landed: 250 * MINE,
            minutes: 1,
        }]
    );
    // It is in the account at once, provisional, and counted as checked (decision 75).
    assert_eq!(c.mined_of(u(1)), (0, 250 * MINE));
    let a = &c.s.accounts[&u(1)];
    assert_eq!((a.checked, a.open_shares), (250 * MINE, 1));
    assert_eq!(c.s.mining.pending, 0);
    assert_eq!(c.s.supply.unchecked, 250 * MINE);
    // Nothing is created by it: no MINE is mined and the treasury is credited nothing yet.
    assert_eq!((c.s.supply.mined, c.s.supply.treasury_credit), (0, 0));
    assert_eq!(
        c.s.shares[&(0, u(1))],
        Share {
            minutes: 1,
            landed: 250 * MINE,
            first: 250 * MINE,
            earliest: 250 * MINE,
            ..Share::default()
        }
    );
    // Its next minute lands as the minute closes (decision 68).
    let effects = c.at(
        c.time_of(0, 0) + 2 * MINUTE,
        None,
        vec![landing(0, 1, &[u(1)])],
    );
    assert_clean(&effects);
    assert_eq!(c.mined_of(u(1)), (0, 500 * MINE));
    // The hour's check makes both final, and pays neither twice.
    to_check(&mut c, 0);
    let effects = c.ok(vec![check(0, &[u(1)])]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: 500 * MINE,
            treasury: 500 * MINE,
            builders: 250 * MINE,
            shares: 2,
        }]
    );
    assert_eq!(c.mined_of(u(1)), (500 * MINE, 0));
    assert_eq!(c.s.accounts[&u(1)].checked, 500 * MINE);
    assert_eq!(c.s.supply.unchecked, 0);
    assert_eq!(c.s.supply.mined, 500 * MINE);
}

#[test]
fn a_first_check_lands_exactly_the_minutes_equal_share_and_the_others_keep_theirs() {
    let mut c = Chain::settled();
    c.after(MINUTE, vec![]);
    c.ok(vec![landing(0, 0, &[u(1), u(2), u(3), u(4)])]);
    c.ok(vec![first(u(2))]);
    assert_eq!(c.mined_of(u(2)), (0, 625 * MINE / 10));
    for n in [1, 3, 4] {
        assert_eq!(c.s.shares[&(0, u(n))].waiting, 625 * MINE / 10);
        assert!(!c.s.accounts.contains_key(&u(n)));
    }
    // What waits and what landed is the minute's pool, no more.
    assert_eq!(add_up(&c), 250 * MINE);
    to_check(&mut c, 0);
    c.ok(vec![check(0, &[u(1), u(2), u(3), u(4)])]);
    assert_eq!(c.s.supply.mined, 250 * MINE);
    for n in 1..=4 {
        assert_eq!(c.credited_of(u(n)), 625 * MINE / 10);
    }
}

/// Everything credited to miners and not yet final: what landed, what waits, what was kept back.
fn add_up(c: &Chain) -> u128 {
    c.s.supply.unchecked + c.s.mining.pending + c.s.supply.owed
}

#[test]
fn a_first_check_is_refused_twice_after_a_check_for_the_projects_keys_with_nothing_waiting_or_too_late(
) {
    let mut c = Chain::settled();
    // Nothing credited: nothing to check.
    c.refuse_item(first(u(1)), Refusal::BadFirstCheck);
    c.after(MINUTE, vec![]);
    let mut four = [u(1), u(2), fleet(0), treasury()];
    four.sort();
    c.ok(vec![landing(0, 0, &four)]);
    // The fleet's shares always wait for the hour; the project's other keys mine nothing.
    c.refuse_item(first(fleet(0)), Refusal::BadFirstCheck);
    c.refuse_item(first(treasury()), Refusal::BadFirstCheck);
    c.ok(vec![first(u(1))]);
    // Once only: the answer replayed, in a later block or the same one.
    c.refuse_item(first(u(1)), Refusal::BadFirstCheck);
    let effects = c.block(vec![first(u(2)), first(u(2))]);
    assert_eq!(refusals(&effects), vec![(1, Refusal::BadFirstCheck)]);
    // An account with three minutes credited is past what a first check covers: it waits for
    // its hour's check.
    c.at(
        c.time_of(0, 0) + 2 * MINUTE,
        None,
        vec![landing(0, 1, &[u(3)])],
    );
    c.at(
        c.time_of(0, 0) + 3 * MINUTE,
        None,
        vec![landing(0, 2, &[u(3)])],
    );
    c.ok(vec![first(u(3))]);
    c.at(
        c.time_of(0, 0) + 4 * MINUTE,
        None,
        vec![landing(0, 3, &[u(4)])],
    );
    c.at(
        c.time_of(0, 0) + 5 * MINUTE,
        None,
        vec![landing(0, 4, &[u(4)])],
    );
    c.at(
        c.time_of(0, 0) + 6 * MINUTE,
        None,
        vec![landing(0, 5, &[u(4)])],
    );
    c.refuse_item(first(u(4)), Refusal::BadFirstCheck);
    // An account that passed an hour's check has no first check.
    let mut d = Chain::settled();
    d.mine(&[(u(5), minutes(0, 1))]);
    d.after(MINUTE, vec![landing(3, 0, &[u(5)])]);
    d.refuse_item(first(u(5)), Refusal::BadFirstCheck);
}

#[test]
fn a_failed_hour_after_a_first_check_takes_its_share_back_and_creates_nothing() {
    let mut c = Chain::settled();
    c.after(MINUTE, vec![]);
    c.ok(vec![landing(0, 0, &[u(1)])]);
    c.ok(vec![first(u(1))]);
    c.at(
        c.time_of(0, 0) + 2 * MINUTE,
        None,
        vec![landing(0, 1, &[u(1)])],
    );
    assert_eq!(c.mined_of(u(1)), (0, 500 * MINE));
    to_check(&mut c, 0);
    let effects = c.ok(vec![check(0, &[])]);
    assert_eq!(
        count(&effects, |e| matches!(
            e,
            Effect::Voided { accounts: 1, taken, owed: 0, .. } if *taken == 500 * MINE
        )),
        1
    );
    assert_eq!(c.credited_of(u(1)), 0);
    assert_eq!((c.s.supply.mined, c.s.supply.unchecked), (0, 0));
    assert_eq!(c.s.supply.treasury_credit, 0);
    assert_eq!((c.s.mining.pending, c.s.supply.owed), (0, 0));
    // What the first check counted stays counted: it proved its minute whole, by the delay's
    // proof, which no void unproves (decision 138). The allowance is that minute's share, the
    // work it stands for, and not the hour's.
    let a = &c.s.accounts[&u(1)];
    assert_eq!(
        (a.checked, a.in_play, a.debt, a.open_shares),
        (250 * MINE, 0, 0, 0)
    );
    // So it is an account that has passed a check: its next share lands at once, and its
    // next hour's check counts that hour only.
    let hour = c.s.epoch;
    let start = c.time_of(hour / 24, hour % 24);
    c.at(start + MINUTE, None, vec![landing(hour, 0, &[u(1)])]);
    assert_eq!(c.mined_of(u(1)), (0, 250 * MINE));
    to_check(&mut c, hour);
    c.ok(vec![check(hour, &[u(1)])]);
    assert_eq!(c.mined_of(u(1)), (250 * MINE, 0));
    assert_eq!(c.s.accounts[&u(1)].checked, 500 * MINE);
    assert_eq!(c.s.supply.mined, 250 * MINE);
}

#[test]
fn what_a_first_checked_account_played_before_its_hour_voids_is_taken_back_or_owed_and_never_more_than_its_check(
) {
    let mut c = Chain::settled();
    c.open_tables();
    let epoch = c.s.epoch + 1;
    c.goto(epoch / 24, epoch % 24, vec![]);
    let start = c.s.time_ms;
    let five = [u(1), u(2), u(3), u(4), u(5)];
    c.at(start + MINUTE, None, vec![landing(epoch, 0, &five)]);
    c.ok(vec![first(u(1))]);
    c.at(start + 2 * MINUTE, None, vec![landing(epoch, 1, &[u(1)])]);
    let before = c.s.supply;
    // It plays 10 of its 300 unchecked MINE, inside the 50 its first check allows.
    c.run(u(1), enter(batched(1)));
    assert_eq!(c.s.accounts[&u(1)].in_play, 10 * MINE);
    to_check(&mut c, epoch);
    // The hour voids for account 1 alone; the four others pass.
    c.ok(vec![check(epoch, &[u(2), u(3), u(4), u(5)])]);
    let a = c.s.accounts[&u(1)].clone();
    // 290 was in the account and is taken back; the 10 at the table is owed.
    assert_eq!((a.fresh, a.mined, a.in_play), (0, 0, 0));
    assert_eq!(a.debt, 10 * MINE);
    assert_eq!(a.checked, 50 * MINE);
    // Only the four who passed were mined: nothing of account 1's 300 was created.
    assert_eq!(c.s.supply.mined, before.mined + 200 * MINE);
    assert_eq!(c.s.supply.treasury_credit, c.s.supply.mined);
    assert_eq!(c.s.supply.owed, 10 * MINE);
}

#[test]
fn after_a_first_check_an_account_has_in_play_unchecked_no_more_than_that_check_landed() {
    let mut c = Chain::settled();
    c.open_tables();
    let epoch = c.s.epoch + 1;
    c.goto(epoch / 24, epoch % 24, vec![]);
    let start = c.s.time_ms;
    // Five accounts share a minute: 50 MINE each, and account 1 alone has a first check.
    let five = [u(1), u(2), u(3), u(4), u(5)];
    c.at(start + MINUTE, None, vec![landing(epoch, 0, &five)]);
    c.ok(vec![first(u(1))]);
    c.at(start + 2 * MINUTE, None, vec![landing(epoch, 1, &[u(1)])]);
    assert_eq!(c.mined_of(u(1)), (0, 300 * MINE));
    assert_eq!(c.s.accounts[&u(1)].checked, 50 * MINE);
    // It may put 50 of its 300 unchecked MINE into play, and no more.
    c.refuse_tx(u(1), enter(batched(2)), Refusal::Insufficient);
    c.run(u(1), enter(batched(1)));
    assert_eq!(c.s.accounts[&u(1)].in_play, 10 * MINE);
    let hold = c.s.holds[&(batched(1), u(1))];
    assert_eq!((hold.mined, hold.fresh), (0, 10 * MINE));
}

/// Review of decision 138: a first check proves one minute whole, so it counts one minute's
/// share as checked (decision 75), even when a second minute closed before it landed. The
/// second minute lands with it, provisional, but is not proven and gives no allowance; its
/// hour's check counts it if it passes, and a void leaves only the proven minute counted. The
/// count is the proven minute's own share, which may be smaller than the second's.
#[test]
fn a_first_check_over_two_unequal_minutes_counts_exactly_the_proven_minutes_share() {
    let mut c = Chain::settled();
    c.open_tables();
    let epoch = c.s.epoch + 1;
    c.goto(epoch / 24, epoch % 24, vec![]);
    let start = c.s.time_ms;
    let five = [u(1), u(2), u(3), u(4), u(5)];
    // Minute 0: five accounts, 50 each. Minute 1: account 1 alone, 250. Both wait.
    c.at(start + MINUTE, None, vec![landing(epoch, 0, &five)]);
    c.at(start + 2 * MINUTE, None, vec![landing(epoch, 1, &[u(1)])]);
    let effects = c.ok(vec![first(u(1))]);
    assert_eq!(
        effects
            .iter()
            .filter(|e| matches!(e, Effect::FirstChecked { landed, minutes: 2, .. } if *landed == 300 * MINE))
            .count(),
        1
    );
    // Both minutes landed, provisional.
    assert_eq!(c.mined_of(u(1)), (0, 300 * MINE));
    // Exactly the proven minute's share counts as checked: 50, its own, and not the average
    // (150) with the unproven, larger second minute, nor both (300).
    let a = c.s.accounts[&u(1)].clone();
    assert_eq!(a.checked, 50 * MINE);
    assert_eq!(c.s.shares[&(epoch, u(1))].first, 50 * MINE);
    // So it may put 50 of its 300 into play, no more.
    c.refuse_tx(u(1), enter(batched(2)), Refusal::Insufficient);
    // The hour voids: the count of the one proven minute stands, not the unproven one's.
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[u(2), u(3), u(4), u(5)])]);
    assert_eq!(c.s.accounts[&u(1)].checked, 50 * MINE);
}

#[test]
fn a_first_check_over_two_minutes_then_a_pass_counts_the_hour_once() {
    let mut c = Chain::settled();
    c.after(MINUTE, vec![]);
    c.ok(vec![landing(0, 0, &[u(1)])]);
    c.at(
        c.time_of(0, 0) + 2 * MINUTE,
        None,
        vec![landing(0, 1, &[u(1)])],
    );
    c.ok(vec![first(u(1))]);
    assert_eq!(c.s.accounts[&u(1)].checked, 250 * MINE);
    assert_eq!(c.mined_of(u(1)), (0, 500 * MINE));
    to_check(&mut c, 0);
    c.ok(vec![check(0, &[u(1)])]);
    assert_eq!(c.s.accounts[&u(1)].checked, 500 * MINE);
    assert_eq!(c.mined_of(u(1)), (500 * MINE, 0));
    assert_eq!(c.s.supply.mined, 500 * MINE);
}

/// Review: a stake is never reached by a void (decision 75: "never a stake"), so it may take only
/// checked MINE. A fresh key that passes its first check, has unworked minutes land at once and
/// stakes them would otherwise move into a stake what its hour's void must take back, and leave
/// that as a debt a throwaway key never pays.
#[test]
fn a_stake_takes_no_unchecked_mine_so_a_void_takes_back_everything_that_landed() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4)]);
    c.open_staking();
    // Account 6 holds ordinary MINE before it mines.
    c.run(u(1), transfer(u(6), 100 * MINE));
    let epoch = c.s.epoch + 1;
    c.goto(epoch / 24, epoch % 24, vec![]);
    let start = c.s.time_ms;
    c.at(start + MINUTE, None, vec![landing(epoch, 0, &[u(5), u(6)])]);
    c.ok(vec![first(u(5)), first(u(6))]);
    for m in 1..3u8 {
        c.at(
            start + (m as u64 + 1) * MINUTE,
            None,
            vec![landing(epoch, m, &[u(5), u(6)])],
        );
    }
    assert_eq!(c.mined_of(u(5)), (0, 375 * MINE));
    // Account 5 has only unchecked MINE: a stake of it is refused, by hand or by any amount.
    c.refuse_tx(
        u(5),
        TxBody::Stake {
            amount: 375 * MINE,
            months: 0,
        },
        Refusal::Insufficient,
    );
    c.refuse_tx(
        u(5),
        TxBody::Stake {
            amount: 1,
            months: 0,
        },
        Refusal::Insufficient,
    );
    // Account 6's stake takes its ordinary MINE and leaves its unchecked MINE where it is.
    c.run(
        u(6),
        TxBody::Stake {
            amount: 100 * MINE,
            months: 0,
        },
    );
    assert_eq!(c.mined_of(u(6)), (0, 375 * MINE));
    assert_eq!(c.s.stakes[&u(6)].bound, 0);
    // The hour voids for both: everything that landed is taken back, nothing is owed.
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[])]);
    for n in [5, 6] {
        let a = &c.s.accounts[&u(n)];
        assert_eq!((a.fresh, a.debt), (0, 0));
    }
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.s.stakes[&u(6)].staked, 100 * MINE);
}

/// An instruction to stake a mining share stakes it once it is checked: a share that lands
/// provisional is staked when its hour passes, and one whose hour voids is never staked.
#[test]
fn an_instruction_stakes_a_provisional_share_only_once_its_hour_passes() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c.open_staking();
    for n in [1, 2] {
        c.run(
            u(n),
            TxBody::Instruct(mine_kernel::Instructions {
                mining_stake_bps: 10_000,
                ..mine_kernel::Instructions::default()
            }),
        );
    }
    let epoch = c.s.epoch + 1;
    c.goto(epoch / 24, epoch % 24, vec![]);
    let start = c.s.time_ms;
    // Accounts 1 and 2 have passed a check: their shares land at once, provisional.
    c.at(start + MINUTE, None, vec![landing(epoch, 0, &[u(1), u(2)])]);
    assert_eq!(c.mined_of(u(1)).1, 125 * MINE);
    assert!(!c.s.stakes.contains_key(&u(2)));
    let before = c.s.stakes.get(&u(1)).map_or(0, |x| x.staked);
    assert_eq!(before, 0);
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[u(1)])]);
    // Account 1's hour passed: its share is checked and staked as instructed.
    assert_eq!(c.s.stakes[&u(1)].staked, 125 * MINE);
    assert_eq!(c.s.stakes[&u(1)].bound, 125 * MINE);
    // Account 2's voided: nothing of it was staked, and nothing is owed.
    assert!(!c.s.stakes.contains_key(&u(2)));
    assert_eq!(c.s.accounts[&u(2)].debt, 0);
}

/// Review: unchecked MINE (`fresh`) is one sum over every open hour. When an hour passes, only
/// what cannot belong to another open hour becomes checked: otherwise an hour that passes after
/// some of its MINE was played would take a later, still-open hour's unchecked MINE as its own,
/// an instruction (or the account by hand) would stake it, and that hour's void could not reach
/// it.
#[test]
fn an_hour_that_passes_takes_none_of_a_later_open_hours_unchecked_mine() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4)]);
    c.open_staking();
    c.run(
        u(1),
        TxBody::Instruct(mine_kernel::Instructions {
            mining_stake_bps: 10_000,
            ..mine_kernel::Instructions::default()
        }),
    );
    let a = c.s.epoch + 1;
    c.goto(a / 24, a % 24, vec![]);
    let start = c.s.time_ms;
    // Hour A: 250 lands, and 10 of it is played.
    c.at(start + MINUTE, None, vec![landing(a, 0, &[u(1)])]);
    c.run(u(1), enter(batched(1)));
    assert_eq!(c.s.accounts[&u(1)].in_play, 10 * MINE);
    // Hour B: 250 lands, unchecked.
    let b = a + 1;
    c.goto(b / 24, b % 24, vec![]);
    let start = c.s.time_ms;
    c.at(start + MINUTE, None, vec![landing(b, 0, &[u(1)])]);
    assert_eq!(c.mined_of(u(1)), (0, 490 * MINE));
    // A passes: what is checked is A's 250 less the 10 played, no more.
    to_check(&mut c, a);
    c.ok(vec![check(a, &[u(1)])]);
    assert_eq!(c.s.stakes[&u(1)].staked, 240 * MINE);
    assert_eq!(c.mined_of(u(1)), (0, 250 * MINE));
    // B voids: all of B is still unchecked and is taken back; nothing is owed.
    to_check(&mut c, b);
    c.ok(vec![check(b, &[])]);
    let acct = &c.s.accounts[&u(1)];
    assert_eq!((acct.fresh, acct.mined, acct.debt), (0, 0, 0));
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.s.stakes[&u(1)].staked, 240 * MINE);
}
