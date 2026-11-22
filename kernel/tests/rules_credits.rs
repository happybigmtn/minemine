//! Mining credits (GDD 9.1, "Crediting", "Mined MINE is ordinary MINE" and "What a false claim can
//! do with an unchecked share"; decisions 66 to 68, 70, 71, 75 and 150; 10.7, invariants 3 and 4),
//! one rule a test. The mining layer says who did a minute's work and whose check passed; these tests are
//! what the kernel does with that.

mod common;

use common::*;
use mine_kernel::state::Share;
use mine_kernel::{
    AccountId, Amount, Asset, Effect, FirstCheck, GameId, HourCheck, Item, MiningClose,
    MinuteShares, Refusal, TableInput, TxBody, MINE,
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
    // Its check passes: the share is credited, as ordinary MINE, and the treasury with it.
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
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (250 * MINE, 0));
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
    // It is in the account at once, as ordinary MINE that is not yet checked (decisions 68 and
    // 150).
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (500 * MINE, 250 * MINE)
    );
    assert_eq!(c.s.accounts[&u(1)].open_shares, 1);
    // It exists, and the treasury is credited nothing for it until the hour is final.
    assert_eq!(c.s.supply.unchecked, 250 * MINE);
    assert_eq!(
        (c.s.supply.mined, c.s.supply.treasury_credit),
        (250 * MINE, 250 * MINE)
    );
    // It can be sent and traded at once, as any ordinary MINE.
    assert_eq!(c.run(u(1), transfer(u(2), MINE)), vec![]);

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
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (499 * MINE, 0));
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (750 * MINE, 500 * MINE)
    );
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
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (250 * MINE, 0));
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
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (500 * MINE, 0));
    assert_eq!(c.s.mining.next_epoch, second + 1);
}

#[test]
fn mined_mine_is_sent_invited_traded_delegated_played_in_a_room_and_staked_as_ordinary_mine() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(2), 4)]);
    c.mine(&[(u(1), minutes(0, 4))]);
    c.open_staking();
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (1_000 * MINE, 0));
    // Everything ordinary MINE can do, it does (decision 150; it ends decisions 67 and 74's raw
    // kind, which only a public table could free).
    let ok = |c: &mut Chain, body: TxBody| {
        let fx = c.run(u(1), body);
        assert!(refusals(&fx).is_empty(), "{fx:?}");
    };
    ok(&mut c, transfer(u(2), MINE));
    ok(
        &mut c,
        TxBody::Invite {
            to: u(40),
            amount: MINE,
        },
    );
    ok(&mut c, swap(Asset::Mine, MINE, 0));
    ok(
        &mut c,
        TxBody::Delegate {
            key: u(50),
            budget: MINE,
            expires_epoch: 1_000,
            agent_bps: 0,
        },
    );
    ok(&mut c, enter(room(0, 7)));
    let before = c.mine_of(u(1));
    // A stake takes it and gives it back as ordinary MINE.
    ok(
        &mut c,
        TxBody::Stake {
            amount: 400 * MINE,
            months: 0,
        },
    );
    assert_eq!(c.mine_of(u(1)), before - 400 * MINE);
    ok(&mut c, TxBody::Unstake { amount: 400 * MINE });
    let day = c.s.day + 30;
    c.goto(day, 0, vec![]);
    assert_eq!(c.mine_of(u(1)), before);
    ok(&mut c, transfer(u(2), before));
}

#[test]
fn what_is_won_with_unchecked_mine_is_ordinary_mine_at_once() {
    let mut c = proven();
    let epoch = land(&mut c, u(1), 1);
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (1_250 * MINE, 250 * MINE)
    );
    // Its checked MINE goes first; it then spends 100 unchecked MINE on a buy-in and wins.
    assert_eq!(c.run(u(1), transfer(u(3), 1_000 * MINE)), vec![]);
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    assert_eq!(c.s.accounts[&u(1)].in_play, 100 * MINE);
    c.settle(0, vec![196 * MINE, 0]);
    // The winnings are ordinary MINE at once (decision 150): nothing waits for the check.
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (346 * MINE, 150 * MINE)
    );
    assert_eq!(c.run(u(1), transfer(u(2), 196 * MINE)), vec![]);
    // The check passes: the rest of the share is checked.
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[u(1)])]);
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (150 * MINE, 0));
    assert_eq!(c.s.accounts[&u(1)].in_play, 0);
    c.run(u(1), transfer(u(2), 150 * MINE));
}

#[test]
fn a_failed_check_takes_back_what_was_won_with_the_share_as_well() {
    let mut c = proven();
    let epoch = land(&mut c, u(1), 1);
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.settle(0, vec![196 * MINE, 0]);
    to_check(&mut c, epoch);
    let effects = c.ok(vec![check(epoch, &[])]);
    // 250 landed, and the account still holds 250 more than it did: it is all taken back.
    assert_eq!(
        the(&effects, |e| match e {
            Effect::Voided { taken, owed, .. } => Some((*taken, *owed)),
            _ => None,
        }),
        (250 * MINE, 0)
    );
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (1_096 * MINE, 0));
}

#[test]
fn what_a_failed_check_cannot_take_back_is_owed_and_later_shares_pay_it() {
    let mut c = proven();
    let epoch = land(&mut c, u(1), 1);
    // The account sends its checked MINE away and loses 100 unchecked MINE to another seat.
    assert_eq!(c.run(u(1), transfer(u(3), 1_000 * MINE)), vec![]);
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.settle(0, vec![0, 196 * MINE]);
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (150 * MINE, 150 * MINE)
    );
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
    // The 100 that got away still exist, in another account, and are owed; the void with
    // short > 0 demoted the account back to waiting mode (D-303) so it cannot recycle debt.
    assert_eq!(c.s.accounts[&u(1)].debt, 100 * MINE);
    assert_eq!(c.s.accounts[&u(1)].checked, 0);
    assert_eq!(c.s.supply.owed, 100 * MINE);
    assert_eq!(c.s.supply.unchecked, supply.unchecked - 250 * MINE);
    assert_eq!(c.s.supply.mined, supply.mined);
    // Its next share waits for its check instead of landing provisionally, then pays the debt
    // first when the check passes and restores checked status.
    let next = land(&mut c, u(1), 1);
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (0, 0));
    assert_eq!(c.s.accounts[&u(1)].debt, 100 * MINE);
    assert_eq!(c.s.shares[&(next, u(1))].waiting, 250 * MINE);
    to_check(&mut c, next);
    c.ok(vec![check(next, &[u(1)])]);
    // The whole share was honest work: it is mined, and what pays the debt is retired.
    assert_eq!(c.s.supply.mined, supply.mined + 250 * MINE);
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.s.accounts[&u(1)].debt, 0);
    assert_eq!(c.s.accounts[&u(1)].checked, 250 * MINE);
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (150 * MINE, 0));
}

/// `proven` with a house that has a million MINE of cash, for the casino's books.
fn house_proven() -> Chain {
    let mut p = settled();
    p.house.allocation = 1_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    let next = c.s.epoch + 1;
    c.goto(next / 24, next % 24, vec![]);
    c
}

/// The voided hour of `what_a_failed_check_cannot_take_back_is_owed_and_later_shares_pay_it`:
/// account 1 lands a minute, sends its checked MINE away, loses part of the unchecked at a
/// table, and the hour's check fails. It owes 100 MINE that got away.
fn voided(c: &mut Chain) {
    let epoch = land(c, u(1), 1);
    assert_eq!(c.run(u(1), transfer(u(3), 1_000 * MINE)), vec![]);
    c.seat(0, 1, batched(2), &[u(1), u(2)]);
    c.settle(0, vec![0, 196 * MINE]);
    to_check(c, epoch);
    c.ok(vec![check(epoch, &[])]);
    assert_eq!(c.s.accounts[&u(1)].debt, 100 * MINE);
    assert_eq!(c.s.supply.owed, 100 * MINE);
}

/// A book on Roulette: `stake`, able to pay `max_profit` over it, `cost` of EDGE at risk.
fn book(round: u64, stake: Amount, max_profit: Amount, cost: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: GameId(100),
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

/// The house layer's settlement of a book.
fn settle_book(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot: None,
    })
}

#[test]
fn a_casino_win_pays_a_voided_hours_debt_as_a_table_win_does() {
    let mut c = house_proven();
    voided(&mut c);
    // Account 1 can still bet: account 2 sends it 200 checked MINE.
    c.run(u(2), transfer(u(1), 200 * MINE));
    let purse = c.mine_of(u(1));
    // It bets 100 and the book returns 250: 100 of principal and 150 of profit, all of it
    // winnings the way a table's split is.
    let round = c.s.house.next_round;
    c.run(u(1), book(round, 100 * MINE, 150 * MINE, 5 * MINE));
    c.ok(vec![settle_book(round, 250 * MINE)]);
    // The debt takes its 100 first and what pays it is destroyed, as at a table; 150 lands.
    assert_eq!(c.s.accounts[&u(1)].debt, 0);
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.mine_of(u(1)), purse + 50 * MINE);
}

#[test]
fn a_session_keys_table_winnings_pay_its_owners_debt_for_a_voided_hour() {
    let mut c = proven();
    voided(&mut c);
    // The owner, its debt standing, has MINE again (account 3 holds what got away) and
    // delegates a key that may play at batched tables.
    c.run(u(3), transfer(u(1), 400 * MINE));
    assert_eq!(
        c.run(
            u(1),
            TxBody::Delegate {
                key: u(50),
                budget: 150 * MINE,
                expires_epoch: 500,
                agent_bps: 0,
            }
        ),
        vec![]
    );
    // The key takes a seat at a batched table and its split is its owner's (invariant 9).
    let mut items = c.txs(&[(u(50), enter(batched(2))), (u(2), enter(batched(2)))]);
    items.push(open(1, 2, batched(2), &[u(50), u(2)]));
    c.ok(items);
    let purse = c.mine_of(u(1));
    c.settle(1, vec![196 * MINE, 0]);
    // The owner's debt takes its 100 of the 196 first, as a seat of its own would pay it.
    assert_eq!(c.s.accounts[&u(1)].debt, 0);
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.mine_of(u(1)), purse + 96 * MINE);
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (300 * MINE, 250 * MINE)
    );
    // A buy-in of 100: the 50 checked, and 50 unchecked, which is all it may have in play.
    c.run(u(1), enter(batched(2)));
    assert_eq!(c.s.accounts[&u(1)].in_play, 50 * MINE);
    // It holds 200 more unchecked MINE and cannot spend one of them, anywhere.
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (200 * MINE, 200 * MINE)
    );
    c.refuse_tx(u(1), enter(batched(1)), Refusal::Insufficient);
    c.refuse_tx(u(1), enter(LOWEST), Refusal::Insufficient);
    c.refuse_tx(u(1), transfer(u(2), 1), Refusal::Insufficient);
    c.refuse_tx(u(1), swap(Asset::Mine, MINE, 0), Refusal::Insufficient);
    // Leaving gives the buy-in back as ordinary MINE, and what went into it unchecked stays in
    // play until its hour is final: the return frees no more than the 100 that went in.
    c.run(u(1), TxBody::Leave { lobby: batched(2) });
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (300 * MINE, 200 * MINE)
    );
    assert_eq!(c.s.accounts[&u(1)].in_play, 50 * MINE);
    c.run(u(1), enter(batched(2)));
    c.refuse_tx(u(1), enter(LOWEST), Refusal::Insufficient);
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (250 * MINE, 250 * MINE)
    );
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (500 * MINE, 500 * MINE)
    );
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
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (500 * MINE, 0));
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
    assert_eq!(
        (c.mine_of(u(2)), c.unchecked_of(u(2))),
        (625 * MINE / 10, 625 * MINE / 10)
    );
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (500 * MINE, 500 * MINE)
    );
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (250 * MINE, 250 * MINE)
    );
    to_check(&mut c, hour);
    c.ok(vec![check(hour, &[u(1)])]);
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (250 * MINE, 0));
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
    // 290 was in the account and is taken back; the 10 at the table is owed, and the void
    // with short > 0 demotes the account back to waiting mode (`checked == 0`, D-303).
    assert_eq!((a.fresh, a.mine, a.in_play), (0, 0, 0));
    assert_eq!(a.debt, 10 * MINE);
    assert_eq!(a.checked, 0);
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (300 * MINE, 300 * MINE)
    );
    assert_eq!(c.s.accounts[&u(1)].checked, 50 * MINE);
    // It may spend 50 of its 300 unchecked MINE, and no more.
    c.refuse_tx(u(1), enter(batched(2)), Refusal::Insufficient);
    c.refuse_tx(u(1), transfer(u(2), 51 * MINE), Refusal::Insufficient);
    c.run(u(1), enter(batched(1)));
    assert_eq!(c.s.accounts[&u(1)].in_play, 10 * MINE);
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (300 * MINE, 300 * MINE)
    );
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
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (500 * MINE, 500 * MINE)
    );
    to_check(&mut c, 0);
    c.ok(vec![check(0, &[u(1)])]);
    assert_eq!(c.s.accounts[&u(1)].checked, 500 * MINE);
    assert_eq!((c.mine_of(u(1)), c.unchecked_of(u(1))), (500 * MINE, 0));
    assert_eq!(c.s.supply.mined, 500 * MINE);
}

/// A stake is never reached by a void, so unchecked MINE goes into a stake only as far as the
/// account may spend unchecked MINE anywhere: what it has had checked (decision 75). A fresh key
/// that passes its first check and stakes minutes it never worked gets away with at most that,
/// as a debt; the rest is taken back.
#[test]
fn a_stake_takes_unchecked_mine_only_as_far_as_was_checked_and_a_void_owes_no_more() {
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
    assert_eq!(
        (c.mine_of(u(5)), c.unchecked_of(u(5))),
        (375 * MINE, 375 * MINE)
    );
    assert_eq!(c.s.accounts[&u(5)].checked, 125 * MINE);
    // Account 5 has only unchecked MINE, and its first check counted 125: no more is staked.
    c.refuse_tx(
        u(5),
        TxBody::Stake {
            amount: 126 * MINE,
            months: 0,
        },
        Refusal::Insufficient,
    );
    c.run(
        u(5),
        TxBody::Stake {
            amount: 125 * MINE,
            months: 0,
        },
    );
    assert_eq!(c.s.accounts[&u(5)].in_play, 125 * MINE);
    // Account 6's stake takes its checked MINE first and leaves its unchecked MINE where it is.
    c.run(
        u(6),
        TxBody::Stake {
            amount: 100 * MINE,
            months: 0,
        },
    );
    assert_eq!(
        (c.mine_of(u(6)), c.unchecked_of(u(6))),
        (375 * MINE, 375 * MINE)
    );
    // The hour voids for both: what is in each account is taken back; what account 5 staked is
    // owed, and is no more than its check.
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[])]);
    assert_eq!(c.s.accounts[&u(5)].debt, 125 * MINE);
    assert_eq!(c.s.accounts[&u(6)].debt, 0);
    for n in [5, 6] {
        assert_eq!((c.mine_of(u(n)), c.unchecked_of(u(n))), (0, 0));
    }
    assert_eq!(c.s.supply.owed, 125 * MINE);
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
    assert_eq!(c.unchecked_of(u(1)), 125 * MINE);
    assert!(!c.s.stakes.contains_key(&u(2)));
    let before = c.s.stakes.get(&u(1)).map_or(0, |x| x.staked);
    assert_eq!(before, 0);
    to_check(&mut c, epoch);
    c.ok(vec![check(epoch, &[u(1)])]);
    // Account 1's hour passed: its share is checked and staked as instructed.
    assert_eq!(c.s.stakes[&u(1)].staked, 125 * MINE);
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
    // Hour A: 250 lands; the account sends its checked MINE away and plays 10 of the 250.
    c.at(start + MINUTE, None, vec![landing(a, 0, &[u(1)])]);
    assert_eq!(c.run(u(1), transfer(u(2), 1_000 * MINE)), vec![]);
    c.run(u(1), enter(batched(1)));
    assert_eq!(c.s.accounts[&u(1)].in_play, 10 * MINE);
    // Hour B: 250 lands, unchecked.
    let b = a + 1;
    c.goto(b / 24, b % 24, vec![]);
    let start = c.s.time_ms;
    c.at(start + MINUTE, None, vec![landing(b, 0, &[u(1)])]);
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (490 * MINE, 490 * MINE)
    );
    // A passes: what is checked is A's 250 less the 10 played, no more.
    to_check(&mut c, a);
    c.ok(vec![check(a, &[u(1)])]);
    assert_eq!(c.s.stakes[&u(1)].staked, 240 * MINE);
    assert_eq!(
        (c.mine_of(u(1)), c.unchecked_of(u(1))),
        (250 * MINE, 250 * MINE)
    );
    // B voids: all of B is still unchecked and is taken back; nothing is owed.
    to_check(&mut c, b);
    c.ok(vec![check(b, &[])]);
    let acct = &c.s.accounts[&u(1)];
    assert_eq!((acct.fresh, acct.mine, acct.debt), (0, 0, 0));
    assert_eq!(c.s.supply.owed, 0);
    assert_eq!(c.s.stakes[&u(1)].staked, 240 * MINE);
}
