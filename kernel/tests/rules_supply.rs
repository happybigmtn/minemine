//! Supply and issuance as settled (GDD 9.1, "Where all MINE comes from" and "The schedule"; 9.9;
//! 10.7, invariants 1, 2 and 15): one billion MINE, a tenth created in the Ember's pool at the
//! first block, 450 million mined by work on the schedule, and the treasury credited one for one
//! only against MINE mined by work.

mod common;

use common::*;
use mine_kernel::invariants::{check_state, issued_mine, total_mine};
use mine_kernel::testkit::{play, quick_params};
use mine_kernel::{Params, RuleAccount, State, MINE, PERP_BUSINESS_ID};

const MILLION: u128 = 1_000_000 * MINE;

#[test]
fn all_mine_is_one_billion_a_tenth_in_the_pool_and_two_equal_parts_of_450_million() {
    let p = settled();
    assert_eq!(p.all_mine, 1_000 * MILLION);
    assert_eq!(p.pool_mine, 100 * MILLION);
    assert_eq!(p.mined_cap, 450 * MILLION);
    assert_eq!(p.pool_mine + p.mined_cap + p.mined_cap, p.all_mine);
    assert_eq!(MINE, 1_000_000_000_000_000_000);
}

#[test]
fn genesis_refuses_parts_that_do_not_add_up_to_all_mine() {
    let check = |change: fn(&mut Params)| {
        let mut p = settled();
        change(&mut p);
        p.check()
    };
    assert!(check(|_| {}).is_ok());
    assert!(check(|p| p.all_mine += 1).is_err());
    assert!(check(|p| p.pool_mine -= 1).is_err());
    assert!(check(|p| p.mined_cap += 1).is_err());
    // A schedule that would mine more than its part.
    assert!(check(|p| p.epoch_pool += 1).is_err());
}

#[test]
fn the_first_block_holds_100_million_in_the_embers_pool_and_no_mine_anywhere_else() {
    let c = Chain::settled();
    assert_eq!(c.s.pool.mine, 100 * MILLION);
    assert_eq!(total_mine(&c.s), 100 * MILLION);
    assert_eq!(issued_mine(&c.s), 100 * MILLION);
    assert_eq!((c.s.supply.mined, c.s.supply.treasury_credit), (0, 0));
    // The pool's MINE has no counterpart in the treasury (GDD 9.5, "The pool and the treasury").
    assert_eq!(c.mine_of(treasury()), 0);
    assert!(c.s.accounts.values().all(|a| a.mine == 0 && a.bound == 0));
    assert!(c.s.rule.iter().all(|balance| *balance == 0));
}

#[test]
fn the_schedule_is_15_000_mine_an_hour_halving_every_15_000_hours_and_sums_to_450_million() {
    let p = settled();
    assert_eq!(p.minute_pool(0) * 60, 15_000 * MINE);
    assert_eq!(p.minute_pool(14_999) * 60, 15_000 * MINE);
    assert_eq!(p.minute_pool(15_000) * 60, 7_500 * MINE);
    assert_eq!(p.minute_pool(30_000) * 60, 3_750 * MINE);
    // Every era's hours at that era's pool: the sum approaches 450 million and never passes it.
    let mut sum = 0u128;
    for era in 0..200u64 {
        sum += p.minute_pool(era * 15_000) * 60 * 15_000;
    }
    assert!(sum <= p.mined_cap);
    assert!(p.mined_cap - sum < MINE);
    // After n eras 450 million x (1 - 1 / 2^n) has been mined.
    let two_eras: u128 = (0..2u64)
        .map(|era| p.minute_pool(era * 15_000) * 60 * 15_000)
        .sum();
    assert_eq!(two_eras, 337_500_000 * MINE);
}

#[test]
fn the_treasury_is_credited_one_for_one_with_mine_mined_by_work_and_with_nothing_else() {
    let mut c = Chain::settled();
    c.mine(&[(u(1), ALL_MINUTES), (u(2), minutes(0, 30))]);
    assert_eq!(c.s.supply.mined, 15_000 * MINE);
    assert_eq!(c.s.supply.treasury_credit, c.s.supply.mined);
    assert_eq!(issued_mine(&c.s), 100 * MILLION + 30_000 * MINE);
    assert_eq!(total_mine(&c.s), issued_mine(&c.s));
    // An hour nobody mined credits the treasury nothing.
    c.mine(&[]);
    assert_eq!(c.s.supply.treasury_credit, 15_000 * MINE);
}

// ---- The settled split (GDD 9.1, D-304 revised) ----
//
// The tests above run the Ember's chain (`common::settled`), whose supply predates the split.
// These run `Params::settled`, the forward's chain, whose genesis carries the owner's D-304
// revised split: 30% investors (300M), 30% team (300M), 30% public (150M mined + 150M treasury
// equal credit), 10% market making and liquidity (40M EDGE house, 35M NDF/TRADE house, 25M spot
// AMM liquidity).

/// The whole supply the split is of: `all_mine` beside the EDGE house's genesis allocation.
fn whole(p: &Params) -> u128 {
    p.all_mine + p.house.allocation
}

#[test]
fn the_settled_supply_is_one_billion_in_the_shares_of_d304_revised() {
    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    assert_eq!(whole(&p), 1_000 * MILLION);
    // Market making and liquidity (10% = 100M, D-304 + D-307):
    // EDGE house 40M, PERP house 35M, NDF passive AMM 10M (7M maker, 1M bank, 1M rewards, 1M reserve),
    // spot AMM liquidity 10M, MM rebalancing guard 5M.
    assert_eq!(p.house.allocation, 40 * MILLION);
    assert_eq!(p.perp_house_mine, 35 * MILLION);
    assert_eq!(p.pool_mine, 10 * MILLION);
    assert_eq!(p.spot_liquidity_mine, 10 * MILLION);
    assert_eq!(p.mm_guard_mine, 5 * MILLION);
    assert_eq!(
        p.house.allocation
            + p.perp_house_mine
            + p.pool_mine
            + p.spot_liquidity_mine
            + p.mm_guard_mine,
        100 * MILLION
    );
    // Public (30% = 300M): 150M mined by work + 150M treasury equal credit.
    assert_eq!(p.mined_cap, 150 * MILLION);
    assert_eq!(2 * p.mined_cap, 300 * MILLION);
    // Investors (30% = 300M) and Team (30% = 300M): rule-bound shares no rule spends yet.
    assert_eq!(p.investors_mine, 300 * MILLION);
    assert_eq!(p.team_mine, 300 * MILLION);
    assert_eq!(
        p.pool_mine
            + p.perp_house_mine
            + p.spot_liquidity_mine
            + p.mm_guard_mine
            + p.house.allocation
            + 2 * p.mined_cap
            + p.investors_mine
            + p.team_mine,
        whole(&p)
    );
    // Rescaled EDGE house parameters (0.4x of the old 100M allocation).
    assert_eq!(p.house.tier2_from, 13_333_334 * MINE);
    assert_eq!(p.house.tier3_from, 40 * MILLION);
    assert_eq!(p.house.floor, 2 * MILLION);
    assert_eq!(p.house.k_min, 700_000 * MINE);
    // Passive NDF AMM parameters (D-307: 10M total seed, zero house exposure).
    assert_eq!(p.forward.maker_mine, 7_000_000 * MINE);
    assert_eq!(p.forward.bank_mine, 1_000_000 * MINE);
    assert_eq!(p.forward.reward_mine, 1_000_000 * MINE);
    assert_eq!(p.forward.depth_least, 350_000 * MINE);
    assert_eq!(p.forward.depth_most, 1_750_000 * MINE);
    assert_eq!(p.forward.position_bps, 0);
    assert_eq!(p.forward.open_cap_bps, 0);
    // Genesis rejects any perturbation to the supply parts.
    let mut bad = p.clone();
    bad.spot_liquidity_mine += 1;
    assert!(bad.check().is_err());
    let mut bad = p.clone();
    bad.mm_guard_mine += 1;
    assert!(bad.check().is_err());
    let mut bad = p.clone();
    bad.perp_house_mine -= 1;
    assert!(bad.check().is_err());
    let mut bad = p.clone();
    bad.team_mine -= 1;
    assert!(bad.check().is_err());
}

#[test]
fn the_genesis_state_holds_each_share_at_its_percentage_and_conserves() {
    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    let s = State::genesis(p.clone()).unwrap();
    check_state(&s).unwrap();
    let whole = whole(&p);
    // The buckets at the first block. The public's 30% is not yet a balance: it is what the
    // mining schedule and the treasury's equal credit can still issue.
    let ndf_amm = s.forward.maker
        + s.forward.pot
        + s.forward.bank.mine
        + s.rewards
        + s.rule_balance(RuleAccount::MarketReserve);
    let perp_house = s.biz_pools[&PERP_BUSINESS_ID].backing;
    let spot_amm = s.rule_balance(RuleAccount::Liquidity);
    let mm_guard = s.rule_balance(RuleAccount::MarketMaker);
    let edge_house = s.house.cash;
    assert_eq!(edge_house, 40 * MILLION);
    assert_eq!(perp_house, 35 * MILLION);
    assert_eq!(ndf_amm, 10 * MILLION);
    assert_eq!(spot_amm, 10 * MILLION);
    assert_eq!(mm_guard, 5 * MILLION);
    let mm_and_liq = edge_house + perp_house + ndf_amm + spot_amm + mm_guard;
    let buckets = [
        ("mm_and_liq", mm_and_liq, 10u128),
        ("public", 2 * p.mined_cap, 30),
        ("investors", s.rule_balance(RuleAccount::Investors), 30),
        ("team", s.rule_balance(RuleAccount::Team), 30),
    ];
    let mut sum = 0;
    for (name, held, pct) in buckets {
        sum += held;
        assert_eq!(held * 100, whole * pct, "bucket {name}");
    }
    assert_eq!(sum, whole);
    // Conservation at the first block: what is held is what was issued, and what was issued
    // plus what the public's share can still mint is the whole supply.
    assert_eq!(total_mine(&s), issued_mine(&s));
    assert_eq!(issued_mine(&s), 700 * MILLION);
    assert_eq!(issued_mine(&s) + 2 * p.mined_cap, whole);
    // Nobody can spend the investors', team's or spot liquidity shares: they are balances of
    // rule-bound accounts, which no key signs for.
    assert!(s.accounts.values().all(|a| a.mine == 0));
}

#[test]
fn the_schedule_is_resized_to_fit_inside_the_communitys_thirty_percent() {
    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    // 15,000 MINE an epoch as before, halving every 5,000 epochs: the whole sum is the
    // community's mined half, 150 million, and never passes it.
    assert_eq!(p.minute_pool(0) * 60, 15_000 * MINE);
    assert_eq!(p.minute_pool(4_999) * 60, 15_000 * MINE);
    assert_eq!(p.minute_pool(5_000) * 60, 7_500 * MINE);
    // The schedule's whole, twice the first pool times the era, is exactly the cap.
    assert_eq!(2 * p.epoch_pool * p.halving_epochs as u128, p.mined_cap);
}

#[test]
fn supply_is_conserved_after_every_block_of_a_long_script() {
    // A fixed script through every rule: `play` runs `check_block` after each block, and the sum
    // over every place MINE can be is compared with what was issued here as well.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let data: Vec<u8> = (0..120_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect();
    let mut blocks = 0u32;
    let played = play(quick_params(), &data, 20_000, |_, _, after, _| {
        blocks += 1;
        assert_eq!(total_mine(after), issued_mine(after));
        assert!(issued_mine(after) <= after.params.all_mine);
        assert_eq!(after.supply.treasury_credit, after.supply.mined);
    });
    assert!(played.is_ok(), "{:?}", played.err());
    assert!(blocks > 1_000, "the script was too short: {blocks} blocks");
}
