//! MINE V2 faucet genesis reserve sizing (D-418, D-469, D-475): verifies that the reserve
//! mechanism holds 30 days of MINE V2 starter grants (1 MINE × 500/day) and daily lights
//! (0.1 MINE × 2,200/day) = 21,600 MINE, opens the faucet at block 0, pays block-1 grants and
//! session-key renewals with zero warm-up, shuts cleanly on exhaustion, and keeps lifetime
//! issuance at exactly 1,000,000,000 MINE.
//!
//! `feat/mine-economy-v2-genesis` owns the V2 `Params::settled` values (`epoch_pool`,
//! `halving_epochs`, `first_grant`, `daily_light`, `faucet_opens_at`, `faucet_reserve`); this
//! standalone test verifies the reserve mechanism under those exact V2 numbers without colliding
//! on `params.rs`.

mod common;

use common::*;
use mine_kernel::invariants::{check_state, issued_mine};
use mine_kernel::keys::EVERY_SCOPE;
use mine_kernel::{Authority, KeyGrant, Params, Refusal, RuleAccount, TxBody, MINE};

const MILLION: u128 = 1_000_000 * MINE;
const V2_RESERVE: u128 = 21_600 * MINE;

/// `Params::settled` overridden with MINE V2's §7.1 genesis numbers (D-469).
fn v2_genesis() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.epoch_pool = 1_250 * MINE;
    p.halving_epochs = 60_000;
    p.treasury_shares.held_back = 4_300;
    p.house.tier2_from = 40 * MILLION;
    p.house.tier3_from = 80 * MILLION;
    p.first_grant = MINE;
    p.daily_light = MINE / 10;
    p.daily_lights_a_day = 2_200;
    p.faucet_top_up = false;
    p.mining_daily_cap = 0;
    p.mining_streak_boost_bps = 0;
    p.mining_streak_days = 0;
    p.spot_genesis_pool_mine = 0;
    p.house.allocation = 40 * MILLION;
    p.perp_house_mine = 35 * MILLION;
    p.spot_liquidity_mine = 10 * MILLION;
    p.grad_treasury_mine = 0;
    p.drop_graduation_enabled = false;
    p.bots_genesis_mine = 0;
    p.treasury_genesis_mine = 0;
    p.loss_claim_mine = 0;
    p.season1_points_mine = 0;
    p.all_mine = 960 * MILLION;
    p.faucet_lifetime_refill_cap = 0;
    p.faucet_pot_unlock_epochs = 0;
    p.faucet_zero_product_mint = false;
    p.treasury_equal_credit = true;
    p.fee_router_enabled = false;
    p.fee_burn_bps = 5_000;
    p.rake_burn_bps = 100;
    p.rake_places_bps = 50;
    p.rake_stakers_bps = 50;
    p.receipts_non_transferable = true;
    p.faucet_opens_at = 200 * MINE;
    p.faucet_reserve = 30 * (500 * p.first_grant + 2_200 * p.daily_light);
    p.tables_open_at = 250 * MINE;
    p.min_new_account = MINE / 10;
    p.allowance_step = 3 * MINE;
    p.tiers = vec![MINE / 10, MINE, 10 * MINE, 100 * MINE];
    p
}

fn grant(to: mine_kernel::AccountId, daily: bool) -> TxBody {
    TxBody::FaucetGrant { to, daily }
}

#[test]
fn v2_reserve_is_thirty_days_of_v2_caps_and_keeps_one_billion_issuance() {
    let p = v2_genesis();
    assert!(p.check().is_ok(), "V2 parameters pass Params::check");
    let caps_a_day = p.first_grant * u128::from(p.first_grants_a_day)
        + p.daily_light * u128::from(p.daily_lights_a_day);
    assert_eq!(caps_a_day, 720 * MINE);
    assert_eq!(p.faucet_reserve, V2_RESERVE);
    assert!(p.faucet_reserve >= p.faucet_opens_at);

    // At full crowd (36,000+ accounts), first-era daily emission is 72 * 1,250 = 90,000 MINE,
    // and the faucet's 4% treasury share is 3,600 MINE/day (5x the V2 daily cap).
    let full_crowd_faucet_a_day =
        u128::from(p.day_epochs) * p.epoch_pool * u128::from(p.treasury_shares.faucet) / 10_000;
    assert_eq!(full_crowd_faucet_a_day, 3_600 * MINE);

    let c = Chain::new(p.clone());
    let s = &c.s;
    assert!(s.opened.faucet, "21,600 MINE reserve opens the V2 faucet at genesis");
    assert_eq!(c.rule(RuleAccount::Faucet), V2_RESERVE);
    assert_eq!(s.supply.genesis, 700 * MILLION + V2_RESERVE);
    assert_eq!(issued_mine(s), s.supply.genesis);
    assert!(check_state(s).is_ok());

    // Lifetime issuance stays exactly 1,000,000,000 MINE: treasury credit stops 21,600 short of
    // the 150M cap.
    let lifetime = s.supply.genesis + p.mined_cap + (p.mined_cap - p.faucet_reserve);
    assert_eq!(lifetime, 1_000 * MILLION);
    assert_eq!(lifetime, p.all_mine + p.house.allocation);
}

#[test]
fn v2_starter_grant_renewal_and_clean_exhaustion_from_block_one() {
    let mut c = Chain::new(v2_genesis());
    // Block 1: starter grant (1 MINE unrestricted) and daily light (0.1 MINE unrestricted) succeed with no mining.
    let effects = c.run(faucet_operator(), grant(u(9), false));
    assert!(refusals(&effects).is_empty(), "{effects:?}");
    assert_eq!(c.mine_of(u(9)), MINE);
    assert_eq!(c.bound_of(u(9)), 0);
    assert_eq!(c.rule(RuleAccount::Faucet), V2_RESERVE - MINE);

    let effects = c.run(faucet_operator(), grant(u(9), true));
    assert!(refusals(&effects).is_empty(), "{effects:?}");
    assert_eq!(c.mine_of(u(9)), MINE + MINE / 10);

    // Session key authorise and renewal succeed immediately on the granted account.
    let key = mine_kernel::testkit::id(62);
    let terms = |expires: u64| TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key,
            scope: EVERY_SCOPE,
            limit: MINE,
            tips: 0,
            expires,
        },
    };
    let effects = c.run(u(9), terms(c.s.height + 1_000));
    assert!(refusals(&effects).is_empty(), "authorise: {effects:?}");
    let first = c.s.keys[&u(9)].get(&key).unwrap().expires;
    let effects = c.run(u(9), terms(c.s.height + 5_000));
    assert!(refusals(&effects).is_empty(), "renew: {effects:?}");
    assert!(c.s.keys[&u(9)].get(&key).unwrap().expires > first);

    // Exhausting a tiny V2 reserve (2.15 MINE) fails cleanly with FaucetShut.
    let mut small = v2_genesis();
    small.faucet_reserve = 2 * MINE + MINE / 10 + MINE / 20;
    small.faucet_opens_at = 0;
    let mut c2 = Chain::new(small);
    c2.run(faucet_operator(), grant(u(7), false));
    c2.run(faucet_operator(), grant(u(8), false));
    c2.refuse_tx(faucet_operator(), grant(u(9), false), Refusal::FaucetShut);
    c2.run(faucet_operator(), grant(u(7), true));
    c2.refuse_tx(faucet_operator(), grant(u(8), true), Refusal::FaucetShut);
    assert_eq!(c2.rule(RuleAccount::Faucet), MINE / 20);
}
