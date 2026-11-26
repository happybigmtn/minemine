//! The faucet's genesis reserve (D-418, D-419): the faucet holds thirty days of starter grants
//! and daily lights at the first block, so a newcomer's grant and a session key's renewal never
//! wait for the fleet's warm-up, and the reserve is an advance on the treasury's equal credit,
//! never new supply.

mod common;

use common::*;
use mine_kernel::invariants::{check_state, issued_mine};
use mine_kernel::keys::EVERY_SCOPE;
use mine_kernel::{Authority, KeyGrant, Params, Refusal, RuleAccount, TxBody, MINE};

const MILLION: u128 = 1_000_000 * MINE;

/// The parameters the final genesis takes: the settled ones, as `genesis_file` builds them.
fn genesis() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.first_grant = MINE;
    p.daily_light = MINE / 10;
    p.daily_lights_a_day = 2_200;
    p.faucet_top_up = false;
    p.faucet_reserve = 21_600 * MINE;
    p.mining_daily_cap = 0;
    p.mining_streak_boost_bps = 0;
    p.mining_streak_days = 0;
    p.house.allocation = 40 * MILLION;
    p.perp_house_mine = 35 * MILLION;
    p.spot_genesis_pool_mine = 0;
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
    p
}

fn grant(to: mine_kernel::AccountId, daily: bool) -> TxBody {
    TxBody::FaucetGrant { to, daily }
}

#[test]
fn the_reserve_is_thirty_days_of_both_caps_and_thirty_days_of_the_faucets_own_inflow() {
    let p = genesis();
    let caps_a_day = p.first_grant * u128::from(p.first_grants_a_day)
        + p.daily_light * u128::from(p.daily_lights_a_day);
    // D-469 / MINE V2: 500 * 1 MINE + 2,200 * 0.1 MINE = 720 MINE/day; 30 days = 21,600 MINE.
    assert_eq!(caps_a_day, 720 * MINE);
    assert_eq!(p.faucet_reserve, 30 * caps_a_day);
    assert_eq!(p.faucet_reserve, 21_600 * MINE);
    // At full crowd (36,000+ accounts), one first-era day credits 72 * 1,250 = 90,000 MINE,
    // giving the faucet 4% = 3,600 MINE/day (5x the daily grant caps).
    let credit_a_day = u128::from(p.day_epochs) * p.epoch_pool;
    let faucet_a_day = credit_a_day * u128::from(p.treasury_shares.faucet) / 10_000;
    assert_eq!(faucet_a_day, 3_600 * MINE);
    assert!(faucet_a_day >= caps_a_day);
    // It opens the faucet by itself: no warm-up balance is needed.
    assert!(p.faucet_reserve >= p.faucet_opens_at);
}

#[test]
fn a_starter_grant_pays_in_the_first_block_with_no_warm_up() {
    let mut c = Chain::new(genesis());
    assert_eq!(c.s.height, 0);
    assert!(c.s.opened.faucet, "the reserve opens the faucet at genesis");
    assert_eq!(c.rule(RuleAccount::Faucet), 21_600 * MINE);
    // Block 1: nothing mined, nothing credited, and the grant lands.
    let effects = c.run(faucet_operator(), grant(u(9), false));
    assert_eq!(c.s.height, 1);
    assert!(refusals(&effects).is_empty(), "{effects:?}");
    assert_eq!(c.s.supply.mined, 0);
    let made = &c.s.accounts[&u(9)];
    assert_eq!((made.mine, made.bound, made.granted), (MINE, 0, true));
    assert_eq!(c.rule(RuleAccount::Faucet), 21_600 * MINE - MINE);
    // Once an account, as before.
    let item = c.tx(faucet_operator(), grant(u(9), false));
    let effects = c.block(vec![item]);
    assert_eq!(refusals(&effects), vec![(0, Refusal::AlreadyGranted)]);
    assert_eq!(c.mine_of(u(9)), MINE);
}

#[test]
fn a_granted_account_renews_its_session_key_and_its_daily_light_from_the_reserve() {
    let mut c = Chain::new(genesis());
    c.run(faucet_operator(), grant(u(9), false));
    // The daily light, the faucet's renewal of play money (0.1 MINE under V2).
    c.run(faucet_operator(), grant(u(9), true));
    assert_eq!(c.mine_of(u(9)), MINE + MINE / 10);
    // The session key: authorised on the account the grant made, then renewed with a later
    // expiry, as the client's `renew` does, all inside the first blocks.
    let key = mine_kernel::testkit::id(61);
    let terms = |expires: u64| TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key,
            scope: EVERY_SCOPE,
            limit: 10 * MINE,
            tips: 0,
            expires,
        },
    };
    let effects = c.run(u(9), terms(c.s.height + 1_000));
    assert!(refusals(&effects).is_empty(), "authorise: {effects:?}");
    let first = c.s.keys[&u(9)].get(&key).unwrap().expires;
    let effects = c.run(u(9), terms(c.s.height + 5_000));
    assert!(refusals(&effects).is_empty(), "renew: {effects:?}");
    assert!(
        c.s.keys[&u(9)].get(&key).unwrap().expires > first,
        "the renewal moved the expiry"
    );
}

#[test]
fn an_exhausted_reserve_shuts_the_faucet_cleanly_and_stays_shut_without_inflow() {
    let mut p = settled();
    p.faucet_reserve = 45 * MINE;
    p.faucet_opens_at = 0;
    let mut c = Chain::new(p);
    assert!(c.s.opened.faucet);
    c.run(faucet_operator(), grant(u(7), false));
    c.run(faucet_operator(), grant(u(8), false));
    assert_eq!(c.rule(RuleAccount::Faucet), 5 * MINE);
    // 5 MINE is less than a first grant: refused, and nothing but the operator's nonce moves.
    c.refuse_tx(faucet_operator(), grant(u(9), false), Refusal::FaucetShut);
    // Two daily lights of 2 MINE still fit, the third does not.
    c.run(faucet_operator(), grant(u(7), true));
    c.run(faucet_operator(), grant(u(8), true));
    assert_eq!(c.rule(RuleAccount::Faucet), MINE);
    c.goto(1, 0, vec![]);
    c.refuse_tx(faucet_operator(), grant(u(7), true), Refusal::FaucetShut);
    c.refuse_tx(faucet_operator(), grant(u(9), false), Refusal::FaucetShut);
    assert!(!c.s.accounts.contains_key(&u(9)));
    // What was granted is all that left the faucet.
    assert_eq!(
        c.mine_of(u(7)) + c.mine_of(u(8)) + c.rule(RuleAccount::Faucet),
        45 * MINE
    );
}

#[test]
fn the_reserve_is_genesis_supply_and_all_mine_ever_issued_stays_one_billion() {
    let p = genesis();
    let c = Chain::new(p.clone());
    let s = &c.s;
    // At the first block: the D-304/D-307 split plus the V2 faucet reserve (21,600 MINE).
    assert_eq!(s.supply.genesis, 700 * MILLION + 21_600 * MINE);
    assert_eq!(issued_mine(s), s.supply.genesis);
    assert!(check_state(s).is_ok());
    // Over the chain's life: everything mined, and the treasury's credit, which stops the
    // reserve short of the cap because the reserve was that credit paid ahead.
    let lifetime = s.supply.genesis + p.mined_cap + (p.mined_cap - p.faucet_reserve);
    assert_eq!(lifetime, 1_000 * MILLION);
    assert_eq!(lifetime, p.all_mine + p.house.allocation);
}

#[test]
fn a_reserve_that_does_not_cover_the_opening_balance_waits_for_it() {
    let mut p = settled();
    p.faucet_reserve = 100 * MINE;
    p.faucet_opens_at = 144_000 * MINE;
    let mut c = Chain::new(p);
    assert!(!c.s.opened.faucet);
    c.refuse_tx(faucet_operator(), grant(u(9), false), Refusal::FaucetShut);
}

#[test]
fn genesis_refuses_a_reserve_larger_than_the_treasurys_whole_credit() {
    let mut p = genesis();
    p.faucet_reserve = p.mined_cap + 1;
    assert!(p.check().is_err());
    p.faucet_reserve = p.mined_cap;
    assert!(p.check().is_ok());
}
