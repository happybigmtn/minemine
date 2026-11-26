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
    // Market making and liquidity (10% = 100M, Papertrade zero-bankroll genesis):
    // EDGE house 0M, PERP house 0M, NDF passive AMM 10M, Graduation Treasury 80M,
    // MM guard 5M, Treasury genesis 3M, Bots genesis 2M, Day-0 SPOT pools 0M.
    assert_eq!(p.house.allocation, 0);
    assert_eq!(p.perp_house_mine, 0);
    assert_eq!(p.pool_mine, 10 * MILLION);
    assert_eq!(p.spot_liquidity_mine, 0);
    assert_eq!(p.grad_treasury_mine, 80 * MILLION);
    assert_eq!(p.mm_guard_mine, 5 * MILLION);
    assert_eq!(p.treasury_genesis_mine, 3 * MILLION);
    assert_eq!(p.bots_genesis_mine, 2 * MILLION);
    assert_eq!(p.spot_genesis_total_mine(), 0);
    assert_eq!(
        p.house.allocation
            + p.perp_house_mine
            + p.pool_mine
            + p.spot_liquidity_mine
            + p.grad_treasury_mine
            + p.mm_guard_mine
            + p.treasury_genesis_mine
            + p.bots_genesis_mine
            + p.spot_genesis_total_mine(),
        100 * MILLION
    );
    // Community (30% = 300M, D-437): 150M mining/faucet + 50M HL loss-claim + 100M Season 1 points.
    assert_eq!(p.mined_cap, 150 * MILLION);
    assert_eq!(p.loss_claim_mine, 50 * MILLION);
    assert_eq!(p.season1_points_mine, 100 * MILLION);
    assert!(!p.treasury_equal_credit);
    assert_eq!(
        p.mined_cap + p.loss_claim_mine + p.season1_points_mine,
        300 * MILLION
    );
    // Investors (30% = 300M) and Team (30% = 300M): rule-bound shares vesting in lockstep with
    // checked public mining (`floor(total * supply.mined / effective_mined_cap)`).
    assert_eq!(p.investors_mine, 300 * MILLION);
    assert_eq!(p.team_mine, 300 * MILLION);
    assert_eq!(
        p.pool_mine
            + p.perp_house_mine
            + p.spot_liquidity_mine
            + p.grad_treasury_mine
            + p.mm_guard_mine
            + p.spot_genesis_total_mine()
            + p.treasury_genesis_mine
            + p.bots_genesis_mine
            + p.house.allocation
            + p.mined_cap
            + p.loss_claim_mine
            + p.season1_points_mine
            + p.investors_mine
            + p.team_mine,
        whole(&p)
    );
    // EDGE house tiers (Papertrade zero-bankroll, 5M LP target): house retains up to 2.5M,
    // splits 50% between 2.5M and 5M, and sweeps excess above 5M through fee_router.
    assert_eq!(p.house.lp_target, 5 * MILLION);
    assert_eq!(p.house.tier2_from, 2_500_000 * MINE);
    assert_eq!(p.house.tier3_from, 5 * MILLION);
    assert_eq!(p.house.floor, 250_000 * MINE);
    assert_eq!(p.house.k_min, 5_000 * MINE);
    assert!(p.drop_graduation_enabled);
    assert!(!p.odds_active);
    assert_eq!(p.invite_from_day, 0);
    assert_eq!(p.ve_min_weight, 10 * MINE * (30 * 86_400));
    // V3/D-438 genesis economy rules (D-495 / D-496(c) / D-497 / D-438).
    assert_eq!(p.full_crowd, 0);
    assert_eq!(p.mining_daily_cap, 1_000 * MINE);
    assert!(p.fee_router_enabled);
    assert_eq!(p.fee_burn_bps, 0);
    assert!(!p.receipts_non_transferable);
    assert_eq!(p.treasury_shares.held_back, 4_300);
    assert_eq!(10_000 - p.treasury_shares.total(), 1_000);
    // Passive NDF AMM parameters (D-307: 10M total seed, zero house exposure).
    assert_eq!(p.forward.maker_mine, 7_000_000 * MINE);
    assert_eq!(p.forward.bank_mine, 1_000_000 * MINE);
    assert_eq!(p.forward.reward_mine, 1_000_000 * MINE);
    assert_eq!(p.forward.depth_least, 350_000 * MINE);
    assert_eq!(p.forward.depth_most, 1_750_000 * MINE);
    assert_eq!(p.forward.position_bps, 200);
    assert_eq!(p.forward.open_cap_bps, 5_000);
    // Genesis rejects any perturbation to the supply parts.
    let mut bad = p.clone();
    bad.spot_liquidity_mine += 1;
    assert!(bad.check().is_err());
    let mut bad = p.clone();
    bad.mm_guard_mine += 1;
    assert!(bad.check().is_err());
    let mut bad = p.clone();
    bad.perp_house_mine += 1;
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
    let spot_pools_gen: u128 = s.spot_pools.values().map(|p| p.mine_reserve).sum();
    let treasury_gen = s.rule_balance(RuleAccount::HeldBack);
    let bots_gen = s.rule_balance(RuleAccount::Bots);
    let edge_house = s.house.cash;
    let grad_treasury = s.rule_balance(RuleAccount::GraduationTreasury);
    assert_eq!(edge_house, 0);
    assert_eq!(perp_house, 0);
    assert_eq!(ndf_amm, 10 * MILLION);
    assert_eq!(spot_amm, 0);
    assert_eq!(grad_treasury, 80 * MILLION);
    assert_eq!(mm_guard, 5 * MILLION);
    assert_eq!(spot_pools_gen, 0);
    assert_eq!(treasury_gen, 3 * MILLION);
    assert_eq!(bots_gen, 2 * MILLION);
    let mm_and_liq = edge_house
        + perp_house
        + ndf_amm
        + spot_amm
        + grad_treasury
        + mm_guard
        + spot_pools_gen
        + treasury_gen
        + bots_gen;
    let buckets = [
        ("mm_and_liq", mm_and_liq, 10u128),
        (
            "community",
            p.mined_cap
                + s.rule_balance(RuleAccount::LossClaim)
                + s.rule_balance(RuleAccount::Season1Points),
            30,
        ),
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
    // plus what the public's share can still mine is the whole supply.
    assert_eq!(total_mine(&s), issued_mine(&s));
    assert_eq!(issued_mine(&s), 850 * MILLION + p.faucet_reserve);
    assert_eq!(issued_mine(&s) + p.effective_mined_cap(), whole);
    // Nobody can spend the investors', team's or spot liquidity shares: they are balances of
    // rule-bound accounts, which no key signs for.
    assert!(s.accounts.values().all(|a| a.mine == 0));
}

#[test]
fn the_schedule_is_resized_to_fit_inside_the_communitys_thirty_percent() {
    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    // D-469 / MINE V2: 1,250 MINE per 20-minute epoch (up to 62.5 MINE/min), halving every
    // 60,000 epochs (20,000 hours / 833.3 days): the whole sum is the community's mined half,
    // 150 million, and never passes it.
    assert_eq!(p.minute_pool(0) * u128::from(p.minutes), 1_250 * MINE);
    assert_eq!(p.minute_pool(59_999) * u128::from(p.minutes), 1_250 * MINE);
    assert_eq!(p.minute_pool(60_000) * u128::from(p.minutes), 625 * MINE);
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
        assert_eq!(
            after.supply.treasury_credit,
            if after.params.treasury_equal_credit {
                after.supply.mined
            } else {
                0
            }
        );
    });
    assert!(played.is_ok(), "{:?}", played.err());
    assert!(blocks > 1_000, "the script was too short: {blocks} blocks");
}

#[test]
fn investors_and_team_vest_in_exact_lockstep_with_checked_public_mining_to_cap() {
    use mine_kernel::{Effect, HourCheck, Item, MinuteShares};

    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    let mut c = Chain::new(p.clone());

    // At genesis: investors & team hold 300M unvested and 0 vested; market-making 10% (40M EDGE,
    // 35M PERP, 10M NDF, 10M Spot AMM, 5M MM Guard) is working capital immediately from genesis.
    assert_eq!(c.rule(RuleAccount::Investors), 300 * MILLION);
    assert_eq!(c.rule(RuleAccount::InvestorsVested), 0);
    assert_eq!(c.rule(RuleAccount::Team), 300 * MILLION);
    assert_eq!(c.rule(RuleAccount::TeamVested), 0);
    let spot_pools_gen: u128 = c.s.spot_pools.values().map(|p| p.mine_reserve).sum();
    assert_eq!(spot_pools_gen, 0);
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(
        c.s.biz_pools[&mine_kernel::PERP_BUSINESS_ID].backing,
        0
    );
    assert_eq!(c.rule(RuleAccount::Liquidity), 0);
    assert_eq!(c.rule(RuleAccount::GraduationTreasury), 80 * MILLION);
    assert_eq!(c.rule(RuleAccount::MarketMaker), 5 * MILLION);
    assert_eq!(c.rule(RuleAccount::HeldBack), 3 * MILLION);
    assert_eq!(c.rule(RuleAccount::Bots), 2 * MILLION);
    assert_eq!(c.rule(RuleAccount::LossClaim), 50 * MILLION);
    assert_eq!(c.rule(RuleAccount::Season1Points), 100 * MILLION);

    // Epoch 0: 3 accounts share minute 0 under V2 full-crowd rule: each receives
    // floor(62.5 MINE / max(3, 36_000)). Provisional (unchecked) minutes vest NOTHING until epoch 0 finalises.
    c.at(
        GENESIS_MS + MINUTE + 1,
        None,
        vec![Item::Minute(MinuteShares {
            epoch: 0,
            minute: 0,
            accounts: vec![u(1), u(2), u(3)],
        })],
    );
    assert_eq!(c.rule(RuleAccount::InvestorsVested), 0);
    assert_eq!(c.rule(RuleAccount::TeamVested), 0);

    // Finalise epoch 0 with only u(1) and u(2) passing; u(3)'s share is voided.
    let fx0 = c.at(
        GENESIS_MS + 3 * HOUR,
        None,
        vec![Item::Check(HourCheck {
            epoch: 0,
            passed: vec![u(1), u(2)],
        })],
    );
    let each0 = (p.minute_pool(0) / u128::from(p.full_crowd.max(3))).min(p.mining_daily_cap / 1_440);
    let mined0 = 2 * each0;
    assert_eq!(c.s.supply.mined, mined0);
    assert_eq!(c.s.supply.treasury_credit, 0);
    let eff_cap = p.effective_mined_cap();
    let expected0 = mine_kernel::num::mul_div(300 * MILLION, mined0, eff_cap);
    assert_eq!(c.rule(RuleAccount::InvestorsVested), expected0);
    assert_eq!(c.rule(RuleAccount::TeamVested), expected0);
    assert_eq!(
        c.rule(RuleAccount::Investors) + c.rule(RuleAccount::InvestorsVested),
        300 * MILLION
    );
    assert_eq!(
        c.rule(RuleAccount::Team) + c.rule(RuleAccount::TeamVested),
        300 * MILLION
    );
    assert!(fx0.contains(&Effect::Vested {
        epoch: 0,
        investors: expected0,
        team: expected0,
    }));

    // Empty epoch 1: nothing mined, nothing vested, no Vested effect.
    let fx1 = c.at(
        GENESIS_MS + 4 * HOUR,
        None,
        vec![Item::Check(HourCheck {
            epoch: 1,
            passed: vec![],
        })],
    );
    assert!(!fx1.iter().any(|e| matches!(e, Effect::Vested { .. })));
    assert_eq!(c.rule(RuleAccount::InvestorsVested), expected0);
    assert_eq!(c.rule(RuleAccount::TeamVested), expected0);

    // Epoch 2: full 20-minute epoch mined by u(1) under Fable V4.2 R13 rolling 24h allowance
    // (39 idle minutes accrued since epoch 0 minute 0 -> draws > 20 * per_min_cap while remaining
    // bounded by rolling allowance and exact lockstep insider vesting).
    let epoch_minutes = (1u64 << p.minutes) - 1;
    let fx2 = c.mine(&[(u(1), epoch_minutes)]);
    let mined2 = c.s.supply.mined;
    assert!(mined2 > mined0 + u128::from(p.minutes) * each0);
    assert!(mined2 - mined0 <= p.mining_daily_cap);
    assert_eq!(c.s.supply.treasury_credit, 0);
    let expected2 = mine_kernel::num::mul_div(300 * MILLION, mined2, eff_cap);
    let delta2 = expected2 - expected0;
    assert_eq!(c.rule(RuleAccount::InvestorsVested), expected2);
    assert_eq!(c.rule(RuleAccount::TeamVested), expected2);
    assert!(fx2.contains(&Effect::Vested {
        epoch: 2,
        investors: delta2,
        team: delta2,
    }));
    // Conservation holds throughout.
    assert_eq!(total_mine(&c.s), issued_mine(&c.s));
    check_state(&c.s).unwrap();
}

#[test]
fn lockstep_vesting_has_exact_integer_carry_and_hits_exact_cap() {
    use mine_kernel::{Effect, Item, MinerShare, MiningClose};

    // Custom small chain with a non-integer investors/cap ratio (100/180 = 5/9) and team/cap
    // ratio (140/180 = 7/9) so every single epoch leaves a non-zero remainder that must carry
    // cleanly and hit 100% exactly at the cap with zero rounding drift.
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    let cap = 1_800 * MINE; // 2 * epoch_pool(900) * halving_epochs(1) = 1,800 MINE (>= max tier 1,000)
    p.mined_cap = cap;
    p.epoch_pool = 900 * MINE;
    p.halving_epochs = 1;
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.minutes = 60;
    p.investors_mine = 1_000 * MINE;
    p.team_mine = 1_400 * MINE;
    // A chain this small has no room for the settled faucet reserve.
    p.faucet_reserve = 0;
    p.bots_genesis_mine = 0;
    p.treasury_genesis_mine = 0;
    p.loss_claim_mine = 0;
    p.season1_points_mine = 0;
    p.treasury_equal_credit = false;
    p.spot_genesis_pool_mine = 0;
    p.all_mine = p.pool_mine
        + p.perp_house_mine
        + p.spot_liquidity_mine
        + p.grad_treasury_mine
        + p.mm_guard_mine
        + p.mined_cap
        + p.investors_mine
        + p.team_mine;
    p.check().unwrap();

    let mut c = Chain::new(p.clone());
    let mut inv_deltas = 0u128;
    let mut team_deltas = 0u128;

    // Mine epochs across eras until the schedule reaches within dust of cap.
    // Era 0 (epoch 0): 90 MINE; Era 1 (epoch 1): 45 MINE; ... ; test 10 eras first.
    let mut ep = 0u64;
    while ep < 12 {
        let t = GENESIS_MS + (ep + p.credit_after_epochs) * HOUR;
        let fx = c.at(
            t,
            None,
            vec![Item::Mining(MiningClose {
                epoch: ep,
                shares: vec![MinerShare {
                    account: u(1),
                    minutes: ALL_MINUTES,
                }],
            })],
        );
        for e in &fx {
            if let Effect::Vested {
                investors, team, ..
            } = *e
            {
                inv_deltas += investors;
                team_deltas += team;
            }
        }
        let expected_inv = mine_kernel::num::mul_div(p.investors_mine, c.s.supply.mined, cap);
        let expected_team = mine_kernel::num::mul_div(p.team_mine, c.s.supply.mined, cap);
        assert_eq!(c.rule(RuleAccount::InvestorsVested), expected_inv);
        assert_eq!(c.rule(RuleAccount::TeamVested), expected_team);
        assert_eq!(inv_deltas, expected_inv);
        assert_eq!(team_deltas, expected_team);
        assert_eq!(c.s.supply.treasury_credit, 0);
        ep += 1;
    }

    // Now test exact cap hit directly on a clean chain whose single era mines exact cap (e.g.
    // 3 epochs of 60 MINE = 180 MINE cap via halving_epochs=3, epoch_pool=30 -> wait:
    // 2*epoch_pool*halving_epochs = cap, so simulate exact final wei to cap via a 1-wei final epoch).
    let mut p2 = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    // Pick halving_epochs = 1, epoch_pool = 60 -> cap = 120 wei! Every era halves cleanly:
    // era 0: 60, era 1: 30 (60/2), ... wait: minute_pool = epoch_pool / 60 = 1 wei in era 0.
    // Use minutes = 1, epoch_pool = 32, halving_epochs = 1 -> cap = 64 wei; eras 0..=5 mine
    // 32 + 16 + 8 + 4 + 2 + 1 = 63 wei; and test exact cap equality on a 300M/150M D-304 chain
    // by advancing mined to cap - 60*minute_pool and mining the final epoch cleanly.
    p2.minutes = 1;
    p2.epoch_pool = 32;
    p2.halving_epochs = 1;
    p2.full_crowd = 0;
    p2.mining_daily_cap = 0;
    p2.mined_cap = 64;
    p2.faucet_reserve = 0;
    p2.tiers = vec![1];
    p2.first_grant = 2;
    p2.daily_light = 1;
    p2.investors_mine = 128; // exact 2x ratio like 300M/150M
    p2.team_mine = 128;
    p2.bots_genesis_mine = 0;
    p2.treasury_genesis_mine = 0;
    p2.loss_claim_mine = 0;
    p2.season1_points_mine = 0;
    p2.treasury_equal_credit = false;
    p2.spot_genesis_pool_mine = 0;
    p2.all_mine = p2.pool_mine
        + p2.perp_house_mine
        + p2.spot_liquidity_mine
        + p2.grad_treasury_mine
        + p2.mm_guard_mine
        + p2.mined_cap
        + p2.investors_mine
        + p2.team_mine;
    p2.check().unwrap();
    let mut c2 = Chain::new(p2.clone());
    // Mine all 6 non-zero eras (32 + 16 + 8 + 4 + 2 + 1 = 63 wei).
    for e in 0..6u64 {
        let t = GENESIS_MS + (e + p2.credit_after_epochs) * HOUR;
        c2.at(
            t,
            None,
            vec![Item::Mining(MiningClose {
                epoch: e,
                shares: vec![MinerShare {
                    account: u(1),
                    minutes: 1,
                }],
            })],
        );
        assert_eq!(c2.rule(RuleAccount::InvestorsVested), 2 * c2.s.supply.mined);
        assert_eq!(c2.rule(RuleAccount::TeamVested), 2 * c2.s.supply.mined);
        assert_eq!(c2.s.supply.treasury_credit, 0);
    }
    assert_eq!(c2.s.supply.mined, 63);
    assert_eq!(c2.rule(RuleAccount::InvestorsVested), 126);
    assert_eq!(c2.rule(RuleAccount::TeamVested), 126);

    // Exact cap test: on D-497 settled params (with no genesis faucet reserve so effective cap is
    // full 150M, and full_crowd/daily_cap disabled for solo-miner epoch fill), pre-advance to
    // `cap - epoch_pool` with matching vested balances and mine one final full epoch ->
    // hits 300M / 300M / 150M exactly!
    let mut d304 = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    d304.full_crowd = 0;
    d304.mining_daily_cap = 0;
    d304.faucet_reserve = 0;
    let mut c3 = Chain::new(d304.clone());
    let pre = d304.mined_cap - d304.epoch_pool;
    c3.s.supply.mined = pre;
    c3.s.rule[RuleAccount::HeldBack.index()] += pre;
    let pre_vest = 2 * pre;
    c3.s.rule[RuleAccount::Investors.index()] -= pre_vest;
    c3.s.rule[RuleAccount::InvestorsVested.index()] += pre_vest;
    c3.s.investors_vested_total = pre_vest;
    c3.s.rule[RuleAccount::Team.index()] -= pre_vest;
    c3.s.rule[RuleAccount::TeamVested.index()] += pre_vest;
    c3.s.team_vested_total = pre_vest;
    check_state(&c3.s).unwrap();

    let d304_minutes = (1u64 << d304.minutes) - 1;
    c3.mine(&[(u(1), d304_minutes)]);
    assert_eq!(c3.s.supply.mined, 150 * MILLION);
    assert_eq!(c3.s.supply.treasury_credit, 0);
    assert_eq!(c3.rule(RuleAccount::InvestorsVested), 300 * MILLION);
    assert_eq!(c3.s.investors_vested_total, 300 * MILLION);
    assert_eq!(c3.rule(RuleAccount::Investors), 0);
    assert_eq!(c3.rule(RuleAccount::TeamVested), 300 * MILLION);
    assert_eq!(c3.s.team_vested_total, 300 * MILLION);
    assert_eq!(c3.rule(RuleAccount::Team), 0);
    assert_eq!(total_mine(&c3.s), issued_mine(&c3.s));
    check_state(&c3.s).unwrap();
}

#[test]
fn lockstep_vesting_tracks_cumulative_counter_and_never_revests_withdrawn_mine() {
    use mine_kernel::invariants::Breach;
    use mine_kernel::Effect;

    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.faucet_reserve = 0;
    let mut c = Chain::new(p.clone());
    let epoch_minutes = (1u64 << p.minutes) - 1;

    // Epoch 0: full 20-minute epoch mined (1,250 MINE -> 2,500 MINE vested per group).
    let fx0 = c.mine(&[(u(1), epoch_minutes)]);
    let step = 2 * p.epoch_pool;
    assert_eq!(c.s.investors_vested_total, step);
    assert_eq!(c.s.team_vested_total, step);
    assert_eq!(c.rule(RuleAccount::InvestorsVested), step);
    assert_eq!(c.rule(RuleAccount::TeamVested), step);
    assert!(fx0.contains(&Effect::Vested {
        epoch: 0,
        investors: step,
        team: step,
    }));

    // Simulate a future payout withdrawing 1,500 MINE from InvestorsVested and 1,000 MINE from
    // TeamVested to an ordinary account (the miner's) while conserving total MINE.
    let inv_withdraw = 1_500 * MINE;
    let team_withdraw = 1_000 * MINE;
    c.s.rule[RuleAccount::InvestorsVested.index()] -= inv_withdraw;
    c.s.accounts
        .get_mut(&u(1))
        .expect("the miner's account")
        .mine += inv_withdraw;
    c.s.rule[RuleAccount::TeamVested.index()] -= team_withdraw;
    c.s.accounts
        .get_mut(&u(1))
        .expect("the miner's account")
        .mine += team_withdraw;

    // Invariant still holds after withdrawal because the cumulative counters stay at the curve
    // target and `locked + counter <= genesis_allocation`.
    check_state(&c.s).unwrap();

    // Epoch 1: mining another full epoch must vest ONLY the incremental curve delta (`step`),
    // never re-vesting the `inv_withdraw` or `team_withdraw` amounts.
    let fx1 = c.mine(&[(u(1), epoch_minutes)]);
    assert!(
        fx1.contains(&Effect::Vested {
            epoch: 1,
            investors: step,
            team: step,
        }),
        "expected curve delta {step}, got {fx1:?}"
    );
    assert_eq!(c.s.investors_vested_total, 2 * step);
    assert_eq!(c.s.team_vested_total, 2 * step);
    assert_eq!(
        c.rule(RuleAccount::InvestorsVested),
        2 * step - inv_withdraw
    );
    assert_eq!(c.rule(RuleAccount::TeamVested), 2 * step - team_withdraw);
    assert_eq!(c.rule(RuleAccount::Investors), 300 * MILLION - 2 * step);
    assert_eq!(c.rule(RuleAccount::Team), 300 * MILLION - 2 * step);
    assert_eq!(total_mine(&c.s), issued_mine(&c.s));
    check_state(&c.s).unwrap();

    // Tampering with the cumulative counter, or a vested balance above it, is caught by the
    // schedule invariant even after a withdrawal has lowered the vested balance.
    let mut bad = c.s.clone();
    bad.investors_vested_total -= 1;
    assert_eq!(check_state(&bad), Err(Breach::Schedule));
    let mut bad_locked = c.s.clone();
    bad_locked.rule[RuleAccount::Investors.index()] -= inv_withdraw + 1;
    bad_locked.rule[RuleAccount::InvestorsVested.index()] += inv_withdraw + 1;
    assert_eq!(check_state(&bad_locked), Err(Breach::Schedule));
}
