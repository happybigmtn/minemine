//! The mint rule and the treasury's credit (GDD 9.1, 9.2, 9.9; invariants 2 and 15), one rule a test.

mod common;

use common::*;
use mine_kernel::{
    Amount, Effect, Item, MinerShare, MiningClose, Refusal, RuleAccount, TxBody, MINE,
};

/// The rule-bound balances, in `RuleAccount::ALL` order.
fn rules(c: &Chain) -> [Amount; 17] {
    RuleAccount::ALL.map(|account| c.rule(account))
}

#[test]
fn one_account_alone_in_a_minute_is_credited_250_mine_and_the_treasury_the_same_split_by_its_shares(
) {
    let mut c = Chain::settled();
    let effects = c.mine(&[(u(1), minutes(0, 1))]);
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
    assert_eq!(c.credited_of(u(1)), 250 * MINE);
    // 20 / 4 / 8 / 5 / 3 / 4 / 2 / 4 % of 250 MINE, and half to the treasury's key.
    assert_eq!(c.rule(RuleAccount::Places), 50 * MINE);
    assert_eq!(c.rule(RuleAccount::Bench), 10 * MINE);
    assert_eq!(c.rule(RuleAccount::Evidence), 125 * MINE / 10);
    assert_eq!(c.rule(RuleAccount::HeldBack), 75 * MINE / 10);
    assert_eq!(c.rule(RuleAccount::Faucet), 10 * MINE);
    // The bot pool: the 8% for funded seats and the 2% for project bots (GDD 9.9).
    assert_eq!(c.rule(RuleAccount::Bots), 25 * MINE);
    assert_eq!(c.rule(RuleAccount::MarketReserve), 10 * MINE);
    assert_eq!(c.rule(RuleAccount::PlacesStore), 0);
    assert_eq!(c.rule(RuleAccount::Liquidity), 0);
    assert_eq!(c.credited_of(treasury()), 125 * MINE);
    assert_eq!(
        (c.s.supply.mined, c.s.supply.treasury_credit),
        (250 * MINE, 250 * MINE)
    );
    assert_eq!(c.s.mining.next_epoch, 1);
    // The pool of genesis is untouched, so all MINE is 100,000,000 + 250 + 250.
    assert_eq!(c.s.pool.mine, 100_000_000 * MINE);
}

#[test]
fn a_whole_hour_by_one_account_is_15_000_mine() {
    let mut c = Chain::settled();
    let effects = c.mine(&[(u(1), ALL_MINUTES)]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: 15_000 * MINE,
            treasury: 15_000 * MINE,
            builders: 7_500 * MINE,
            shares: 60,
        }]
    );
    assert_eq!(c.credited_of(u(1)), 15_000 * MINE);
    assert_eq!(c.credited_of(treasury()), 7_500 * MINE);
}

#[test]
fn accounts_that_did_the_same_minute_share_it_equally() {
    let mut c = Chain::settled();
    // Four accounts in minute 5; two of them also in minute 6; one alone in minute 7.
    let effects = c.mine(&[
        (u(1), 0b1110_0000),
        (u(2), 0b0110_0000),
        (u(3), 0b0010_0000),
        (u(4), 0b0010_0000),
    ]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: 750 * MINE,
            treasury: 750 * MINE,
            builders: 375 * MINE,
            shares: 7,
        }]
    );
    assert_eq!(c.credited_of(u(1)), (625 + 1_250 + 2_500) * MINE / 10);
    assert_eq!(c.credited_of(u(2)), (625 + 1_250) * MINE / 10);
    assert_eq!(c.credited_of(u(3)), 625 * MINE / 10);
    assert_eq!(c.credited_of(u(4)), 625 * MINE / 10);
}

#[test]
fn a_share_that_does_not_divide_is_rounded_down_and_the_treasury_is_credited_exactly_what_miners_got(
) {
    let mut c = Chain::settled();
    let effects = c.mine(&[
        (u(1), minutes(0, 1)),
        (u(2), minutes(0, 1)),
        (u(3), minutes(0, 1)),
    ]);
    // 250 MINE in three: 83.333... each, and the last unit of the minute is never minted.
    let each = 83_333_333_333_333_333_333;
    let total = 3 * each;
    assert_eq!(total, 250 * MINE - 1);
    for n in 1..=3 {
        assert_eq!(c.credited_of(u(n)), each);
    }
    assert_eq!(
        (c.s.supply.mined, c.s.supply.treasury_credit),
        (total, total)
    );
    // The eight shares are each rounded down; what is left is the builders'.
    let pieces = [2_000u128, 400, 800, 500, 300, 400, 200, 400].map(|bps| total * bps / 10_000);
    let builders = total - pieces.iter().sum::<u128>();
    assert_eq!(c.credited_of(treasury()), builders);
    assert_eq!(c.rule(RuleAccount::Places), pieces[0]);
    assert_eq!(c.rule(RuleAccount::MarketReserve), pieces[7]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: total,
            treasury: total,
            builders,
            shares: 3,
        }]
    );
}

#[test]
fn a_minute_nobody_mined_mints_nothing_for_miners_or_the_treasury() {
    let mut c = Chain::settled();
    let before = c.s.clone();
    let effects = c.mine(&[]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: 0,
            treasury: 0,
            builders: 0,
            shares: 0,
        }]
    );
    assert_eq!(c.s.supply, before.supply);
    assert_eq!(c.s.accounts, before.accounts);
    assert_eq!(rules(&c), [0; 17]);
    // The hour is passed over all the same: it cannot be closed again.
    assert_eq!(c.s.mining.next_epoch, 1);
    // An hour with 59 empty minutes mints one minute's pool, not the hour's.
    c.mine(&[(u(1), minutes(59, 1))]);
    assert_eq!(c.s.supply.mined, 250 * MINE);
}

#[test]
fn what_a_fleet_account_mines_goes_two_to_one_to_the_faucet_and_the_bots() {
    let mut c = Chain::settled();
    let effects = c.mine(&[(fleet(0), minutes(0, 1))]);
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
    // The share: 166.66... to the faucet (rounded down), the rest to the bot pool. The treasury's
    // credit adds its 4% to the faucet, and its 8% and 2% of 250 to the pool.
    let faucet = 166_666_666_666_666_666_666;
    let bots = 250 * MINE - faucet;
    assert_eq!(c.rule(RuleAccount::Faucet), faucet + 10 * MINE);
    assert_eq!(c.rule(RuleAccount::Bots), bots + 25 * MINE);
    // The fleet's own key holds nothing: its MINE is rule-bound.
    assert_eq!(c.credited_of(fleet(0)), 0);
    assert_eq!(c.bound_of(fleet(0)), 0);
}

#[test]
fn the_fleet_shares_a_minute_equally_with_everyone_else() {
    let mut c = Chain::settled();
    c.mine(&[
        (fleet(0), minutes(0, 3)),
        (fleet(1), minutes(0, 3)),
        (u(1), minutes(0, 3)),
    ]);
    // Three minutes in three: 250 MINE each account (83.33 a minute, rounded down, three times).
    let each = 3 * 83_333_333_333_333_333_333u128;
    let total = 3 * each;
    assert_eq!(c.credited_of(u(1)), each);
    let faucet_part = each * 2 / 3;
    assert_eq!(
        c.rule(RuleAccount::Faucet),
        2 * faucet_part + total * 400 / 10_000
    );
    assert_eq!(
        c.rule(RuleAccount::Bots),
        2 * (each - faucet_part) + total * 800 / 10_000 + total * 200 / 10_000
    );
}

#[test]
fn an_epoch_is_made_final_at_the_close_of_the_second_hour_after_it_and_only_once() {
    let mut c = Chain::settled();
    let shares = [(u(1), minutes(0, 1))];
    // In epochs 0, 1 and 2, epoch 0 cannot yet be made final (GDD 9.1, "Crediting"; decision 55).
    c.refuse_item(close(0, &shares), Refusal::BadMiningClose);
    c.after(HOUR, vec![]);
    assert_eq!(c.s.epoch, 1);
    c.refuse_item(close(0, &shares), Refusal::BadMiningClose);
    c.after(HOUR, vec![]);
    c.refuse_item(close(0, &shares), Refusal::BadMiningClose);
    // One millisecond before epoch 3 is still epoch 2.
    c.after(HOUR - 1, vec![]);
    c.refuse_item(close(0, &shares), Refusal::BadMiningClose);
    c.after(1, vec![]);
    assert_eq!(c.s.epoch, 3);
    // Epoch 1 cannot be made final in epoch 3.
    c.refuse_item(close(1, &shares), Refusal::BadMiningClose);
    let effects = c.ok(vec![close(0, &shares)]);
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
    // Once.
    c.refuse_item(close(0, &shares), Refusal::BadMiningClose);
    assert_eq!(c.credited_of(u(1)), 250 * MINE);
    // An epoch far ahead of the clock is refused, and so is the largest number.
    c.refuse_item(close(u64::MAX, &shares), Refusal::BadMiningClose);
}

#[test]
fn malformed_shares_are_refused_and_credit_nothing() {
    let mut c = Chain::settled();
    c.after(3 * HOUR, vec![]);
    let bad = |shares: Vec<MinerShare>| Item::Mining(MiningClose { epoch: 0, shares });
    let share = |n: u8, minutes: u64| MinerShare {
        account: u(n),
        minutes,
    };
    // Not in rising order of account.
    c.refuse_item(bad(vec![share(2, 1), share(1, 1)]), Refusal::BadMiningClose);
    // The same account twice: one share an account a minute.
    c.refuse_item(bad(vec![share(1, 1), share(1, 2)]), Refusal::BadMiningClose);
    // A share with no minute.
    c.refuse_item(bad(vec![share(1, 0)]), Refusal::BadMiningClose);
    // A minute past the sixtieth.
    c.refuse_item(bad(vec![share(1, 1 << 60)]), Refusal::BadMiningClose);
    assert_eq!(c.s.mining.next_epoch, 0);
    assert_eq!(c.s.supply.mined, 0);
    // Minute 59 is the last valid one.
    c.ok(vec![bad(vec![share(1, 1 << 59)])]);
    assert_eq!(c.credited_of(u(1)), 250 * MINE);
}

#[test]
fn the_pool_halves_after_each_era() {
    let mut p = settled();
    p.halving_epochs = 3;
    let mut c = Chain::new(p);
    c.after(10 * HOUR, vec![]);
    // Epochs 0 to 2 are the first era: 250 MINE a minute.
    c.ok(vec![close(2, &[(u(1), minutes(0, 1))])]);
    assert_eq!(c.credited_of(u(1)), 250 * MINE);
    // Epochs 3 to 5 the second: 125.
    let effects = c.ok(vec![close(3, &[(u(2), minutes(0, 1))])]);
    assert_eq!(c.credited_of(u(2)), 125 * MINE);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 3,
            miners: 125 * MINE,
            treasury: 125 * MINE,
            builders: 625 * MINE / 10,
            shares: 1,
        }]
    );
    c.ok(vec![close(5, &[(u(3), minutes(0, 1))])]);
    assert_eq!(c.credited_of(u(3)), 125 * MINE);
    // Epoch 6 opens the third: 62.5.
    c.ok(vec![close(6, &[(u(4), minutes(0, 1))])]);
    assert_eq!(c.credited_of(u(4)), 625 * MINE / 10);
    assert_eq!(c.s.supply.mined, (250 + 125 + 125) * MINE + 625 * MINE / 10);
    assert_eq!(c.s.supply.treasury_credit, c.s.supply.mined);
}

#[test]
fn the_projects_other_keys_mine_nothing() {
    let mut c = Chain::settled();
    let effects = c.mine(&[
        (treasury(), minutes(0, 1)),
        (faucet_operator(), minutes(0, 1)),
        (bot(0), minutes(0, 1)),
    ]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 0,
            miners: 0,
            treasury: 0,
            builders: 0,
            shares: 0,
        }]
    );
    assert_eq!(c.s.supply.mined, 0);
    // Beside a real miner they neither take a share nor shrink his.
    let effects = c.mine(&[(treasury(), minutes(0, 1)), (u(1), minutes(0, 1))]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 1,
            miners: 250 * MINE,
            treasury: 250 * MINE,
            builders: 125 * MINE,
            shares: 1,
        }]
    );
    assert_eq!(c.credited_of(u(1)), 250 * MINE);
    assert_eq!(c.credited_of(treasury()), 125 * MINE);
}

#[test]
fn the_fleet_stops_for_good_after_its_share_was_under_five_percent_for_the_stated_days_running() {
    let mut p = settled();
    p.fleet_stop_days = 2;
    let mut c = Chain::new(p);
    // Day 0: one fleet minute in sixty-one shares is under 5%; roll to day 1 -> one low day.
    c.mine(&[(u(1), ALL_MINUTES), (fleet(0), minutes(0, 1))]);
    let effects = c.goto(1, 0, vec![]);
    assert!(!effects.contains(&Effect::FleetStopped));
    assert_eq!(c.s.mining.fleet_low_days, 1);
    // Day 1: four fleet minutes in sixty-four shares (6.25% >= 5%) resets the streak on day roll.
    c.mine(&[(u(1), ALL_MINUTES), (fleet(0), minutes(0, 4))]);
    let effects = c.goto(2, 0, vec![]);
    assert!(!effects.contains(&Effect::FleetStopped));
    assert_eq!(c.s.mining.fleet_low_days, 0);
    // Day 2: three in sixty-three is under 5% (4.76%) -> low day 1.
    c.mine(&[(u(1), ALL_MINUTES), (fleet(0), minutes(0, 3))]);
    let effects = c.goto(3, 0, vec![]);
    assert_eq!(c.s.mining.fleet_low_days, 1);
    assert!(!effects.contains(&Effect::FleetStopped));
    // Day 3: zero fleet shares -> low day 2 == fleet_stop_days -> fleet stops for good.
    c.mine(&[(u(1), ALL_MINUTES)]);
    let effects = c.goto(4, 0, vec![]);
    assert!(effects.contains(&Effect::FleetStopped));
    assert!(c.s.mining.fleet_stopped);
    // From here on a fleet share counts for nothing, alone or beside others.
    let (faucet, bots) = (c.rule(RuleAccount::Faucet), c.rule(RuleAccount::Bots));
    let effects = c.mine(&[(fleet(0), ALL_MINUTES), (fleet(1), ALL_MINUTES)]);
    assert_eq!(
        effects,
        vec![Effect::Mined {
            epoch: 4,
            miners: 0,
            treasury: 0,
            builders: 0,
            shares: 0,
        }]
    );
    assert_eq!(
        (c.rule(RuleAccount::Faucet), c.rule(RuleAccount::Bots)),
        (faucet, bots)
    );
    let before = c.credited_of(u(2));
    c.mine(&[(fleet(0), minutes(0, 1)), (u(2), minutes(0, 1))]);
    assert_eq!(c.credited_of(u(2)) - before, 250 * MINE);
}

#[test]
fn on_the_settled_numbers_tables_open_at_the_fleets_twelfth_hour_and_the_faucet_at_its_fourteenth()
{
    let mut c = Chain::settled();
    for _ in 0..11 {
        let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
        assert_eq!(count(&effects, |e| matches!(e, Effect::Opened(_))), 0);
    }
    // Each hour: 10,000 + 600 to the faucet, 5,000 + 1,500 to the bot pool.
    assert_eq!(c.rule(RuleAccount::Faucet), 116_600 * MINE);
    assert_eq!(c.rule(RuleAccount::Bots), 71_500 * MINE);
    assert!(!c.s.opened.faucet && c.s.opened.tables_day == 0);
    let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(
        effects,
        vec![
            Effect::Mined {
                epoch: 11,
                miners: 15_000 * MINE,
                treasury: 15_000 * MINE,
                builders: 7_500 * MINE,
                shares: 60,
            },
            Effect::Opened(2),
        ]
    );
    assert_eq!(c.rule(RuleAccount::Bots), 78_000 * MINE);
    assert_eq!(c.s.opened.tables_day, c.s.day + 1);
    let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::Opened(_))), 0);
    let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(count(&effects, |e| *e == Effect::Opened(1)), 1);
    assert_eq!(c.rule(RuleAccount::Faucet), 148_400 * MINE);
    assert!(c.s.opened.faucet);
    assert!(!c.s.opened.staking);
    // A latch opens once: the next hour reports no opening.
    let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::Opened(_))), 0);
}

#[test]
fn the_faucet_opens_alone_when_only_its_account_has_reached_its_balance() {
    let mut p = settled();
    p.faucet_opens_at = 10_600 * MINE;
    let mut c = Chain::new(p);
    let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert!(effects.contains(&Effect::Opened(1)));
    assert!(!effects.contains(&Effect::Opened(2)));
    assert!(c.s.opened.faucet && c.s.opened.tables_day == 0);
    // One unit short does not open it.
    let mut p = settled();
    p.faucet_opens_at = 10_600 * MINE + 1;
    let mut c = Chain::new(p);
    let effects = c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert!(!effects.contains(&Effect::Opened(1)));
}

#[test]
fn a_block_takes_at_most_its_mining_lane_of_closings() {
    let mut c = Chain::settled();
    c.after(10 * HOUR, vec![]);
    let before = c.s.clone();
    let items: Vec<Item> = (0..5)
        .map(|epoch| close(epoch, &[(u(1), minutes(0, 1))]))
        .collect();
    let effects = c.block(items);
    assert_eq!(
        refusals(&effects),
        vec![(4, Refusal::LaneFull)],
        "the settled lane is four closings a block"
    );
    assert_eq!(count(&effects, |e| matches!(e, Effect::Mined { .. })), 4);
    // The fifth was not credited and can still be: nothing of it was spent.
    assert_eq!(c.s.mining.next_epoch, 4);
    assert_eq!(c.credited_of(u(1)), 4 * 250 * MINE);
    assert_eq!(c.s.supply.mined, before.supply.mined + 1_000 * MINE);
    c.ok(vec![close(4, &[(u(1), minutes(0, 1))])]);
    assert_eq!(c.credited_of(u(1)), 5 * 250 * MINE);
}

#[test]
fn a_mining_share_makes_the_account_it_is_credited_to() {
    let mut c = Chain::settled();
    assert!(!c.s.accounts.contains_key(&u(9)));
    c.after(DAY + 2 * HOUR, vec![]);
    c.mine(&[(u(9), minutes(0, 1))]);
    let account = &c.s.accounts[&u(9)];
    assert_eq!(
        (account.mine, account.nonce, account.born_day),
        (250 * MINE, 0, 1)
    );
    // And it can sign at once. What it mined is ordinary MINE: it can be sent (decision 150).
    let fx = c.run(
        u(9),
        TxBody::Transfer {
            to: u(8),
            asset: mine_kernel::Asset::Mine,
            amount: MINE,
            tag: 7,
        },
    );
    assert!(refusals(&fx).is_empty(), "{fx:?}");
    assert_eq!((c.nonce_of(u(9)), c.mine_of(u(8))), (1, MINE));
}
