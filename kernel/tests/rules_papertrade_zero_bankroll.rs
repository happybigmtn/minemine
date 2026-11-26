//! Zero-initial-bankroll Papertrade Contract Set 2 solvency, boosted bootstrap/underwater accrual,
//! 1B MINE conservation, and Carbon Red-Team hardening tests (`02 EDGE`, `04 SWAP PERP`, `06 ART`).
//!
//! All monetary checks run at real `1e22..=1e25` wei magnitudes (`MINE = 1e18`, `5M MINE = 5e24`).

mod common;

use common::*;
use mine_kernel::art::{
    art_pool_manifest, quote_burn_one, quote_mint_one, reserve_at, ArtAdmin, ArtReleaseSpec,
    ART_BUSINESS_ID, CURVE_LINEAR, DEFAULT_ARTIST_BURN_BPS, DEFAULT_ARTIST_MINT_BPS,
    DEFAULT_ARTIST_SECONDARY_BPS, DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS,
    DEFAULT_SECONDARY_FEE_BPS, EXTERNAL_ARTIST_BURN_BPS, EXTERNAL_ARTIST_MINT_BPS,
    EXTERNAL_ARTIST_SECONDARY_BPS,
};
use mine_kernel::biz::{
    self, AttributionFormat, ClaimStyle, GatesEvidence, PayeeRef, PoolAdmin, PoolCall, PoolState,
    ProductEntry,
};
use mine_kernel::house;
use mine_kernel::invariants::{check_art, check_state, issued_mine, total_mine};
use mine_kernel::num::{add, part};
use mine_kernel::perp::{self, PERP_BUSINESS_ID};
use mine_kernel::vault::{
    bootstrap_accrual_bps, insolvency_ramp_bps, refill_weighted_basis, ACCRUAL_BASE_BPS,
    ACCRUAL_BOOTSTRAP_MAX_BPS, ACCRUAL_UNDERWATER_MAX_BPS, INSOLVENCY_RAMP_MS,
};
use mine_kernel::{
    AccountId, Amount, ChainInput, Effect, GameId, Item, Params, ProductId, Refusal, RuleAccount,
    State, TableInput, TxBody, VaultStatus, MINE,
};

const MILLION: Amount = 1_000_000 * MINE;
const ROULETTE: GameId = GameId(100);
const PLAIN_PERP_PRODUCT: ProductId = ProductId(5);

const GATES: GatesEvidence = GatesEvidence {
    solvency: [1; 32],
    product_risk: [2; 32],
    authority: [3; 32],
};

fn settled_params() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.fee_burn_bps = 0;
    p
}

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

fn house_settle(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot: None,
    })
}

/// Gives `who` ordinary `MINE` by moving from the genesis `GraduationTreasury` rule account in a
/// way that preserves exact 1B MINE conservation (`total_mine == issued_mine`).
fn grant_ordinary(c: &mut Chain, who: AccountId, amount: Amount) {
    let idx = RuleAccount::GraduationTreasury.index();
    assert!(c.s.rule[idx] >= amount, "GraduationTreasury balance sufficient");
    c.s.rule[idx] -= amount;
    let mut acct = c.s.accounts.get(&who).cloned().unwrap_or_default();
    acct.mine += amount;
    c.s.accounts.insert(who, acct);
}

/// Tops up `house.cash` from `GraduationTreasury` while conserving total MINE supply.
fn top_up_house_cash(c: &mut Chain, amount: Amount) {
    let idx = RuleAccount::GraduationTreasury.index();
    assert!(c.s.rule[idx] >= amount);
    c.s.rule[idx] -= amount;
    c.s.house.cash += amount;
    c.s.house.allocation += amount;
}

/// Tops up PERP pool `backing` from `GraduationTreasury` while conserving total MINE supply.
fn top_up_perp_backing(c: &mut Chain, amount: Amount) {
    let idx = RuleAccount::GraduationTreasury.index();
    assert!(c.s.rule[idx] >= amount);
    c.s.rule[idx] -= amount;
    let p = c
        .s
        .biz_pools
        .get_mut(&PERP_BUSINESS_ID)
        .expect("PERP pool");
    p.backing += amount;
    p.allocation += amount;
}

fn next_day(c: &mut Chain) -> Vec<Effect> {
    let day = c.s.day + 1;
    c.goto(day, 0, vec![])
}

#[test]
fn zero_bankroll_settled_genesis_conservation_and_split() {
    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    assert_eq!(p.check(), Ok(()));

    // Exact 1,000,000,000 MINE conservation with zero initial EDGE and PERP bankrolls.
    assert_eq!(p.all_mine, 1_000 * MILLION);
    assert_eq!(p.house.allocation, 0);
    assert_eq!(p.perp_house_mine, 0);
    assert_eq!(p.grad_treasury_mine, 80 * MILLION);
    assert_eq!(p.house.lp_target, 5 * MILLION);
    assert_eq!(p.house.tier2_from, 2_500_000 * MINE);
    assert_eq!(p.house.tier3_from, 5 * MILLION);
    assert_eq!(p.house.floor, 250_000 * MINE);
    assert_eq!(p.house.k_min, 5_000 * MINE);
    assert_eq!(p.house.table_open_bps, 500);
    assert_eq!(p.perp_lp_target, 5 * MILLION);
    assert_eq!(p.perp_k_min, 5_000 * MINE);

    // Carbon Red-Team + Fable V4.2 hardening defaults.
    assert_eq!(p.daily_fee_mint_cap_per_account, 250 * MINE);
    assert_eq!(p.perp_mark_daily_clamp_bps, 300);
    assert_eq!(p.art_burn_lockout_days, 1);
    assert_eq!(p.art_royalty_escrow_days, 1);
    assert!(p.art_cost_basis_burn_cap);

    // 10% bucket sums to exact 100M MINE (`80M grad + 10M NDF + 5M MM + 3M Treasury + 2M Bots`).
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

    let s = State::genesis(p.clone()).expect("settled genesis valid");
    check_state(&s).expect("genesis invariants hold");
    assert_eq!(issued_mine(&s) + p.effective_mined_cap(), 1_000 * MILLION);
    assert_eq!(total_mine(&s), issued_mine(&s));

    // Separate EDGE and PERP pools both start at 0 MINE cash/backing and Active status.
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.house.side_bucket, 0);
    assert_eq!(s.house.queue_debt, 0);
    assert_eq!(s.house.insolvent_since_ms, None);
    assert_eq!(s.house.status, VaultStatus::Active);
    assert_eq!(house::capacity(&s), 5_000 * MINE);
    assert_eq!(house::current_accrual_bps(&s), ACCRUAL_BOOTSTRAP_MAX_BPS);

    let perp_pool = &s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(perp_pool.backing, 0);
    assert_eq!(perp_pool.side_bucket, 0);
    assert_eq!(perp_pool.queue_debt, 0);
    assert_eq!(perp_pool.insolvent_since_ms, None);
    assert_eq!(perp_pool.manifest.lifecycle.state, PoolState::Active);
    assert_eq!(biz::capacity(&s.params, perp_pool), 5_000 * MINE);
    assert_eq!(perp::current_accrual_bps(&s), ACCRUAL_BOOTSTRAP_MAX_BPS);
    assert_eq!(
        s.rule_balance(RuleAccount::GraduationTreasury),
        80 * MILLION
    );
}

#[test]
fn papertrade_exact_accrual_multiplier_curve_and_boundaries() {
    let target = 5 * MILLION; // 5e24 wei
    let t0 = 1_000_000u64;

    // Solvent above or at target -> 1.00x (10_000 bps).
    assert_eq!(
        bootstrap_accrual_bps(target as i128, target, None, t0),
        ACCRUAL_BASE_BPS
    );
    assert_eq!(
        bootstrap_accrual_bps((7 * MILLION) as i128, target, None, t0),
        ACCRUAL_BASE_BPS
    );

    // Bootstrap linear ramp [0, 5M): 2.00x at 0, 1.50x at 2.5M, 1.00x at 5M.
    assert_eq!(
        bootstrap_accrual_bps(0, target, None, t0),
        ACCRUAL_BOOTSTRAP_MAX_BPS
    );
    assert_eq!(
        bootstrap_accrual_bps((2_500_000 * MINE) as i128, target, None, t0),
        15_000
    );

    // V5.1: Underwater concave 3-day ramp `10_000 + u * (20_000 - u) / 10_000`, capped at 2.00x.
    let neg_100 = -((100 * MINE) as i128);
    assert_eq!(insolvency_ramp_bps(Some(t0), t0), 10_000);
    assert_eq!(
        bootstrap_accrual_bps(neg_100, target, Some(t0), t0),
        20_000
    );
    // 6 hours: u = 833 -> ramp = 10_000 + 833 * 19167 / 10_000 = 11_596 -> floored/capped at 20_000.
    let t_6h = t0 + 6 * HOUR;
    assert_eq!(insolvency_ramp_bps(Some(t0), t_6h), 11_596);
    assert_eq!(
        bootstrap_accrual_bps(neg_100, target, Some(t0), t_6h),
        20_000
    );
    // 1 day (24h): u = 3_333 -> ramp = 10_000 + 3333 * 16667 / 10_000 = 15_555 -> capped at 20_000.
    let t_1d = t0 + DAY;
    assert_eq!(insolvency_ramp_bps(Some(t0), t_1d), 15_555);
    assert_eq!(
        bootstrap_accrual_bps(neg_100, target, Some(t0), t_1d),
        20_000
    );
    // 3 days (72h): u = 10_000 -> ramp = 20_000 (2.00x cap).
    let t_3d = t0 + INSOLVENCY_RAMP_MS;
    assert_eq!(insolvency_ramp_bps(Some(t0), t_3d), ACCRUAL_UNDERWATER_MAX_BPS);
    assert_eq!(
        bootstrap_accrual_bps(neg_100, target, Some(t0), t_3d),
        ACCRUAL_UNDERWATER_MAX_BPS
    );
    // 5 days: strictly capped at 20_000 (2.00x).
    assert_eq!(
        bootstrap_accrual_bps(neg_100, target, Some(t0), t0 + 5 * DAY),
        ACCRUAL_UNDERWATER_MAX_BPS
    );

    // Piecewise refill weighting across (-1M -> +6M) at real 1e24 wei scale (V5.1 2.00x cap):
    // - 1M underwater at 2x -> 2M
    // - 5M bootstrap from 0..5M at avg 1.5x -> 7.5M
    // - 1M surplus >= 5M at 1x -> 1M
    // Total weighted basis = 10.5M MINE.
    let weighted = refill_weighted_basis(
        -(MILLION as i128),
        7 * MILLION,
        target,
        Some(t0),
        t_3d,
    );
    assert_eq!(weighted, 10_500_000 * MINE);
}

#[test]
fn edge_day0_zero_bankroll_win_queues_fifo_harvests_via_side_bucket_and_sweeps_surplus() {
    let mut p = settled_params();
    // Uncap per-account daily mint for this accrual-curve verification test; P1-1 cap has its own test.
    p.daily_fee_mint_cap_per_account = 0;
    p.fee_mint_twap_bps = 0;
    p.fee_mint_lock_days = 0;
    p.house_edge_lock_days = 0;
    p.house_solvent_streak_days = 0;
    let mut c = Chain::new(p);
    c.open_tables();
    grant_ordinary(&mut c, u(1), 500 * MINE);
    grant_ordinary(&mut c, u(2), 500 * MINE);
    grant_ordinary(&mut c, u(3), 500 * MINE);

    assert_eq!(c.s.house.cash, 0);
    assert_eq!(house::capacity(&c.s), 5_000 * MINE);

    // Day 0: u(1) bets 100 MINE (max_profit 100 MINE <= 2% * 5k = 100 MINE) and WINS 200 MINE.
    let u1_before = c.mine_of(u(1));
    assert_eq!(
        c.run(u(1), bet(0, ROULETTE, 100 * MINE, 100 * MINE, 5 * MINE)),
        vec![]
    );
    let settle_fx = c.ok(vec![house_settle(0, 200 * MINE)]);
    assert!(settle_fx.iter().any(|e| matches!(
        e,
        Effect::HouseSettled {
            stake,
            returned,
            paid,
            queued,
            ..
        } if *stake == 100 * MINE
            && *returned == 200 * MINE
            && *paid == 0
            && *queued == 100 * MINE
    )));

    // Stake returned immediately; 100 MINE profit queued FIFO; insolvency clock started.
    assert_eq!(c.mine_of(u(1)), u1_before);
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(c.s.house.side_bucket, 0);
    assert_eq!(c.s.house.queue_debt, 100 * MINE);
    let ins_start = c
        .s
        .house
        .insolvent_since_ms
        .expect("insolvency clock starts when tracked_lp < 0");
    assert_eq!(house::house_tracked_lp(&c.s), -((100 * MINE) as i128));

    // V4.2 R1: unpaid winner u(1) earns boosted EDGE strictly on capped expected cost C
    // (`2x * 0.99% * 100 = 1.98 MINE`), NEVER on queued profit!
    let expected_c = part(100 * MINE, u32::from(c.s.params.house_max_edge_mint_bps));
    let u1_edge: u128 = house::edge_of(&c.s, &u(1))
        .pending
        .iter()
        .map(|(_, amt)| *amt)
        .sum();
    assert_eq!(u1_edge, 2 * expected_c);

    // Advance clock 3 full days so the Papertrade underwater multiplier hits exact 5.00x.
    let t_3d = ins_start + INSOLVENCY_RAMP_MS;
    c.at(t_3d, None, vec![]);
    assert_eq!(house::current_accrual_bps(&c.s), ACCRUAL_UNDERWATER_MAX_BPS);

    // u(2) bets 60 MINE (with expected cost 0.594 MINE) and LOSES: parks in side_bucket, harvests FIFO to u(1).
    let u2_c = part(60 * MINE, u32::from(c.s.params.house_max_edge_mint_bps));
    assert_eq!(
        c.run(u(2), bet(1, ROULETTE, 60 * MINE, 50 * MINE, u2_c)),
        vec![]
    );
    c.ok(vec![house_settle(1, 0)]);

    // u(1) received 60 MINE FIFO; 40 MINE remains queued; backing == 0 && side_bucket == 0!
    assert_eq!(c.mine_of(u(1)), u1_before + 60 * MINE);
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(c.s.house.side_bucket, 0);
    assert_eq!(c.s.house.queue_debt, 40 * MINE);
    assert_eq!(c.s.house.insolvent_since_ms, Some(ins_start));

    // V5.1: loss-refiller u(2) earns capped 2.00x underwater accrual on capped expected cost `u2_c`!
    let u2_edge: u128 = house::edge_of(&c.s, &u(2))
        .pending
        .iter()
        .map(|(_, amt)| *amt)
        .sum();
    assert_eq!(u2_edge, 2 * u2_c);

    // u(3) bets 100 MINE and LOSES: first 40 MINE clears queue -> u(1) paid in full;
    // remaining 60 MINE releases from side_bucket into backing (`house.cash == 60 MINE`).
    assert_eq!(
        c.run(u(3), bet(2, ROULETTE, 100 * MINE, 50 * MINE, expected_c)),
        vec![]
    );
    c.ok(vec![house_settle(2, 0)]);

    assert_eq!(c.mine_of(u(1)), u1_before + 100 * MINE);
    assert_eq!(c.s.house.queue_debt, 0);
    assert_eq!(c.s.house.side_bucket, 0);
    assert_eq!(c.s.house.cash, 60 * MINE);
    assert_eq!(c.s.house.insolvent_since_ms, None);

    let u3_edge: u128 = house::edge_of(&c.s, &u(3))
        .pending
        .iter()
        .map(|(_, amt)| *amt)
        .sum();
    assert_eq!(u3_edge, 2 * expected_c);

    // Fill house cash above adaptive `lp_target` (`100k MINE` Day 0 -> `140k MINE`) and roll a day close:
    // excess `40k MINE` sweeps through `fee_router` and `current_accrual_bps` steps down to 1.00x.
    let eff_target = house::effective_lp_target(&c.s);
    assert_eq!(eff_target, 100_000 * MINE);
    top_up_house_cash(&mut c, eff_target + 40_000 * MINE - 60 * MINE);
    assert_eq!(c.s.house.cash, eff_target + 40_000 * MINE);
    assert_eq!(house::current_accrual_bps(&c.s), ACCRUAL_BASE_BPS);

    let routed_before = c.s.house.routed;
    next_day(&mut c);
    assert_eq!(c.s.house.cash, eff_target);
    assert_eq!(c.s.house.routed - routed_before, 40_000 * MINE);
    check_state(&c.s).expect("full state conserved after excess LP sweep");
}

#[test]
fn perp_day0_zero_bankroll_fifo_queue_side_bucket_boosted_accrual_and_surplus_sweep() {
    let mut p = settled_params();
    p.daily_fee_mint_cap_per_account = 0;
    p.fee_mint_twap_bps = 0;
    p.fee_mint_lock_days = 0;
    let mut c = Chain::new(p);
    grant_ordinary(&mut c, u(1), 500 * MINE);
    grant_ordinary(&mut c, u(2), 500 * MINE);
    grant_ordinary(&mut c, u(3), 500 * MINE);

    // Register a plain product on the genesis zero-bankroll PERP pool so we can drive exact
    // Papertrade win/loss settlements at real magnitudes.
    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: PERP_BUSINESS_ID,
        call: Box::new(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: PLAIN_PERP_PRODUCT,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0u8; 32],
                attribution: AttributionFormat::Settlement,
            },
        }),
    })]);

    let accept_perp = |account: AccountId, locked: Amount, worst: Amount, basis: Amount| {
        Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::Accept {
                account,
                product: PLAIN_PERP_PRODUCT,
                terms: biz::AcceptTerms {
                    locked,
                    worst,
                    basis,
                    basis_frac: 0,
                    long: false,
                },
            },
        })
    };
    let settle_perp = |obligation: u64, returned: Amount| {
        Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::SettleActivity {
                obligation,
                returned,
                fees: Vec::new(),
                rake: None,
            },
        })
    };

    // Day 0: PERP backing == 0, effective K == perp_k_min (5_000 MINE).
    assert_eq!(c.s.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    assert_eq!(
        biz::capacity(&c.s.params, &c.s.biz_pools[&PERP_BUSINESS_ID]),
        5_000 * MINE
    );

    // u(1) opens 50 MINE margin (0 protocol fee), worst 50 MINE (<= 2% * 5k = 100 MINE), and WINS 100 MINE (50 MINE profit).
    let u1_before = c.mine_of(u(1));
    c.ok(vec![accept_perp(u(1), 50 * MINE, 50 * MINE, 0)]);
    c.ok(vec![settle_perp(0, 100 * MINE)]);

    let perp_pool = &c.s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(c.mine_of(u(1)), u1_before);
    assert_eq!(perp_pool.backing, 0);
    assert_eq!(perp_pool.side_bucket, 0);
    assert_eq!(perp_pool.queue_debt, 50 * MINE);
    let ins_start = perp_pool
        .insolvent_since_ms
        .expect("PERP insolvency clock starts");
    assert_eq!(perp::perp_tracked_lp(&c.s), -((50 * MINE) as i128));

    // V4.2 R1 + V5.1: unpaid PERP winner u(1) with 0 protocol fee earns ZERO PERP!
    let u1_perp: u128 = biz::account_of(&c.s, PERP_BUSINESS_ID, u(1))
        .pending
        .iter()
        .map(|(_, amt)| *amt)
        .sum();
    assert_eq!(u1_perp, 0);

    // Advance 3 days -> capped 2.00x underwater accrual multiplier on PERP pool (V5.1).
    c.at(ins_start + INSOLVENCY_RAMP_MS, None, vec![]);
    assert_eq!(perp::current_accrual_bps(&c.s), ACCRUAL_UNDERWATER_MAX_BPS);

    // u(2) loses 30 MINE with 2 MINE protocol fee -> side_bucket parks & harvests FIFO to u(1);
    // V5.1 fee-only basis: 50% base * 2.0x underwater boost = 100% of 2 MINE fee = 2 MINE PERP (NOT 30*5=150!).
    c.ok(vec![accept_perp(u(2), 30 * MINE, 20 * MINE, 2 * MINE)]);
    c.ok(vec![settle_perp(1, 0)]);

    let perp_pool = &c.s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(c.mine_of(u(1)), u1_before + 30 * MINE);
    assert_eq!(perp_pool.backing, 0);
    assert_eq!(perp_pool.side_bucket, 0);
    assert_eq!(perp_pool.queue_debt, 20 * MINE);
    assert_eq!(perp_pool.insolvent_since_ms, Some(ins_start));
    let u2_perp: u128 = biz::account_of(&c.s, PERP_BUSINESS_ID, u(2))
        .pending
        .iter()
        .map(|(_, amt)| *amt)
        .sum();
    assert_eq!(u2_perp, 2 * MINE);

    // u(3) loses 40 MINE -> clears remaining 20 MINE queue, releases 20 MINE to backing.
    c.ok(vec![accept_perp(u(3), 40 * MINE, 10 * MINE, 0)]);
    c.ok(vec![settle_perp(2, 0)]);

    let perp_pool = &c.s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(c.mine_of(u(1)), u1_before + 50 * MINE);
    assert_eq!(perp_pool.queue_debt, 0);
    assert_eq!(perp_pool.side_bucket, 0);
    assert_eq!(perp_pool.backing, 20 * MINE);
    assert_eq!(perp_pool.insolvent_since_ms, None);

    // Fill PERP backing above adaptive `lp_target` (`100k MINE` -> `130k MINE`) and roll a day close ->
    // excess `30k MINE` sweeps through `fee_router` and `perp::current_accrual_bps` steps down to 1.00x.
    let eff_perp_target = biz::effective_perp_lp_target(&c.s.params, &c.s.biz_pools[&PERP_BUSINESS_ID]);
    assert_eq!(eff_perp_target, 100_000 * MINE);
    top_up_perp_backing(&mut c, eff_perp_target + 30_000 * MINE - 20 * MINE);
    assert_eq!(perp::current_accrual_bps(&c.s), ACCRUAL_BASE_BPS);

    let routed_before = c.s.biz_pools[&PERP_BUSINESS_ID].routed;
    next_day(&mut c);
    assert_eq!(c.s.biz_pools[&PERP_BUSINESS_ID].backing, eff_perp_target);
    assert_eq!(
        c.s.biz_pools[&PERP_BUSINESS_ID].routed - routed_before,
        30_000 * MINE
    );
    // EDGE house pool remained completely separate (0 cash throughout).
    assert_eq!(c.s.house.cash, 0);
    check_state(&c.s).expect("PERP zero-bankroll conservation holds");
}

#[test]
fn anti_exploit_guards_bound_mine_daily_mint_cap_table_open_cap_and_spot_mark_clamp() {
    let mut p = settled_params();
    p.fee_mint_twap_bps = 0;
    p.fee_mint_lock_days = 0;
    let mut c = Chain::new(p);
    c.open_tables();

    // 1. Bound starter MINE cannot bet in EDGE and earns 0 EDGE accrual.
    let idx = RuleAccount::GraduationTreasury.index();
    c.s.rule[idx] -= 100 * MINE;
    let mut bound_acct = c.s.accounts.get(&u(9)).cloned().unwrap_or_default();
    bound_acct.bound = 100 * MINE;
    c.s.accounts.insert(u(9), bound_acct);
    // Advance one empty block so any initial forward/epoch open ticks before `refuse_tx`.
    c.block(vec![]);
    c.refuse_tx(
        u(9),
        bet(0, ROULETTE, 10 * MINE, 20 * MINE, MINE),
        Refusal::Insufficient,
    );
    assert_eq!(house::edge_of(&c.s, &u(9)).pending.len(), 0);
    assert_eq!(house::edge_of(&c.s, &u(9)).eligible, 0);

    // 2. V4.2 R1 + R2: EDGE uses MINE-denominated 250 MINE/day cap (no 15 MINE thin-drop cap)
    //    and boosts only capped expected cost C (`<= 99 bps`), never raw stake.
    grant_ordinary(&mut c, u(1), 50_000 * MINE);
    top_up_house_cash(&mut c, 200_000 * MINE); // Raise K so large bets fit.
    let big_c = part(20_000 * MINE, 99); // 198 MINE expected cost -> < 250 MINE cap
    assert_eq!(
        c.run(u(1), bet(0, ROULETTE, 20_000 * MINE, 100 * MINE, big_c)),
        vec![]
    );
    c.ok(vec![house_settle(0, 0)]);
    let edge_day0 = house::edge_of(&c.s, &u(1));
    assert_eq!(edge_day0.minted_today, big_c);
    // Second 20k bet (another 198 MINE cost) clips at 250 MINE/day ceiling!
    assert_eq!(
        c.run(u(1), bet(1, ROULETTE, 20_000 * MINE, 100 * MINE, big_c)),
        vec![]
    );
    c.ok(vec![house_settle(1, 0)]);
    assert_eq!(house::edge_of(&c.s, &u(1)).minted_today, 250 * MINE);

    // Next day resets the per-account cap.
    next_day(&mut c);
    assert_eq!(
        c.run(u(1), bet(2, ROULETTE, 1_000 * MINE, 100 * MINE, part(1_000 * MINE, 99))),
        vec![]
    );
    c.ok(vec![house_settle(2, 0)]);
    assert_eq!(
        house::edge_of(&c.s, &u(1)).minted_today,
        part(1_000 * MINE, 99)
    );

    // 3. P0-1 Tightener: `table_open_bps = 500` (5% K) caps open profit on a single table.
    let cap_k = house::capacity(&c.s);
    let max_book = part(cap_k, c.s.params.house.book_bps);
    let max_table = part(cap_k, c.s.params.house.table_open_bps);
    grant_ordinary(&mut c, u(2), 5_000 * MINE);
    grant_ordinary(&mut c, u(3), 5_000 * MINE);
    assert_eq!(
        c.run(u(2), bet(10, ROULETTE, 100 * MINE, max_book, 0)),
        vec![]
    );
    assert_eq!(
        c.run(u(2), bet(11, ROULETTE, 100 * MINE, max_book, 0)),
        vec![]
    );
    assert_eq!(
        c.run(
            u(2),
            bet(12, ROULETTE, 100 * MINE, max_table - 2 * max_book, 0)
        ),
        vec![]
    );
    // Open profit on ROULETTE is now exactly 5% of K. One more wei refuses!
    c.refuse_tx(
        u(3),
        bet(13, ROULETTE, 10 * MINE, 1, 0),
        Refusal::HouseLimit,
    );
    c.ok(vec![
        house_settle(10, 0),
        house_settle(11, 0),
        house_settle(12, 0),
    ]);

    // 4. R2 cap on PERP / biz pool as well (`250 MINE` MINE-basis cap, no 15 MINE thin-drop cap).
    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: PERP_BUSINESS_ID,
        call: Box::new(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: PLAIN_PERP_PRODUCT,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0u8; 32],
                attribution: AttributionFormat::Settlement,
            },
        }),
    })]);
    top_up_perp_backing(&mut c, 50_000 * MINE); // Raise K so 300 MINE margin fits.
    // Paying `600 MINE` in protocol fees (50% base = 300 MINE, boosted pre-grad) clips strictly at `250 MINE` MINE-basis cap!
    c.ok(vec![Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::Accept {
            account: u(3),
            product: PLAIN_PERP_PRODUCT,
            terms: biz::AcceptTerms {
                locked: 300 * MINE,
                worst: 300 * MINE,
                basis: 600 * MINE,
                basis_frac: 0,
                long: false,
            },
        },
    })]);
    c.ok(vec![Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::SettleActivity {
            obligation: 0,
            returned: 0,
            fees: Vec::new(),
            rake: None,
        },
    })]);
    assert_eq!(
        biz::account_of(&c.s, PERP_BUSINESS_ID, u(3)).minted_today,
        250 * MINE
    );

    // 5. Fable V4.2 R18: `perp_mark_daily_clamp_bps = 300` (±3.0%/day) clamps Spot PERP marks.
    let reference = 1_000_000_000_000u128; // 1.000 MINE/token (`PRICE_ONE`)
    let clamp_bps = c.s.params.perp_mark_daily_clamp_bps;
    assert_eq!(clamp_bps, 300);
    // +10% raw jump clamps to +3.00% (`1_030_000_000_000`).
    assert_eq!(
        perp::clamp_spot_mark(1_100_000_000_000, reference, clamp_bps),
        1_030_000_000_000
    );
    // -10% raw drop clamps to -3.00% (`970_000_000_000`).
    assert_eq!(
        perp::clamp_spot_mark(900_000_000_000, reference, clamp_bps),
        970_000_000_000
    );
    // Within band (+1.50%) passes unclamped; clamp_bps == 0 disables clamping.
    assert_eq!(
        perp::clamp_spot_mark(1_015_000_000_000, reference, clamp_bps),
        1_015_000_000_000
    );
    assert_eq!(
        perp::clamp_spot_mark(1_100_000_000_000, reference, 0),
        1_100_000_000_000
    );
}

#[test]
fn art_hardening_burn_lockout_royalty_escrow_and_cost_basis_cap() {
    fn run_art_scenario(cost_basis_cap: bool) {
        let mut p = settled_params();
        p.art_burn_lockout_days = 1;
        p.art_royalty_escrow_days = 1;
        p.art_cost_basis_burn_cap = cost_basis_cap;
        p.daily_fee_mint_cap_per_account = 250 * MINE;
        p.fee_mint_twap_bps = 0;
        p.fee_mint_lock_days = 0;
        let mut c = Chain::new(p);

        // Activate BusinessId(4) ART pool if not already present.
        if !c.s.biz_pools.contains_key(&ART_BUSINESS_ID) {
            let m = art_pool_manifest(u(9));
            c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::Propose { manifest: m }),
            })]);
            c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::Qualify { gates: GATES }),
            })]);
            c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::Activate),
            })]);
        }

        grant_ordinary(&mut c, u(1), 50_000 * MINE);
        grant_ordinary(&mut c, u(2), 50_000 * MINE);
        grant_ordinary(&mut c, u(3), 50_000 * MINE);

        let artist = u(5);
        // External artist release (`release_id = 2`, since Release 1 is D-382 0% artist royalty)
        // on a steep linear bonding curve so edition #1 appreciates once editions #2..#4 are minted.
        let spec = ArtReleaseSpec {
            release_id: 2,
            artist,
            code_hash: [0xAB; 32],
            curve_kind: CURVE_LINEAR,
            p0: 100 * MINE,
            p_cap: 1_000 * MINE,
            param_a: 0,
            param_b: 0,
            max_active: 10,
            max_mints: 10,
            mint_fee_bps: DEFAULT_MINT_FEE_BPS,
            burn_fee_bps: DEFAULT_BURN_FEE_BPS,
            artist_mint_bps: EXTERNAL_ARTIST_MINT_BPS,
            artist_burn_bps: EXTERNAL_ARTIST_BURN_BPS,
            artist_secondary_bps: EXTERNAL_ARTIST_SECONDARY_BPS,
            secondary_fee_bps: DEFAULT_SECONDARY_FEE_BPS,
            open_height: 0,
            reveal_delay_blocks: 1,
        };
        assert_eq!(DEFAULT_ARTIST_MINT_BPS, 0);
        assert_eq!(DEFAULT_ARTIST_BURN_BPS, 0);
        assert_eq!(DEFAULT_ARTIST_SECONDARY_BPS, 0);

        c.ok(vec![Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::AdmitRelease {
                spec: Box::new(spec),
            },
        })]);

        // Day 0: u(1) mints serial #1 at p0 (100 MINE base), u(2) mints 3 more editions so curve
        // price rises well above u(1)'s cost basis.
        let (mint1_base, mint1_fee, _, _, _) = quote_mint_one(&c.s.art_releases[&2], 0).unwrap();
        let mint1_total = add(mint1_base, mint1_fee);
        let u1_start = c.mine_of(u(1));
        let mint1_fx = c.run(
            u(1),
            TxBody::ArtMint {
                release: 2,
                count: 1,
                max_cost: mint1_total,
            },
        );
        assert!(mint1_fx
            .iter()
            .any(|e| matches!(e, Effect::ArtMinted { release_id: 2, count: 1, .. })));
        // Advance 1 block for reveal.
        c.block(vec![]);

        // Mint 3 more editions by u(2) to push the bonding curve up.
        let mint2_fx = c.run(
            u(2),
            TxBody::ArtMint {
                release: 2,
                count: 3,
                max_cost: 5_000 * MINE,
            },
        );
        assert!(mint2_fx
            .iter()
            .any(|e| matches!(e, Effect::ArtMinted { release_id: 2, count: 3, .. })));
        c.block(vec![]);

        // P1-4b: External-artist royalty from Day 0 mints is ESCROWED until Day 1; PayPayable
        // on Day 0 refuses (no unlocked payable yet).
        let artist_payee = PayeeRef::account(artist);
        let art_pool = &c.s.biz_pools[&ART_BUSINESS_ID];
        assert!(
            !art_pool.escrowed_payables.is_empty(),
            "external-artist royalty must be escrowed on Day 0"
        );
        let escrowed_sum: Amount = art_pool
            .escrowed_payables
            .iter()
            .filter(|(p, _, _)| *p == artist_payee)
            .map(|(_, _, a)| *a)
            .sum();
        assert!(escrowed_sum > 0);
        assert_eq!(c.mine_of(artist), 0);
        c.refuse_item(
            Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::PayPayable {
                    payee: artist_payee,
                }),
            }),
            Refusal::NotAllowed,
        );

        // P1-4a: Burning serial #1 on the SAME day (Day 0) is REFUSED by `art_burn_lockout_days = 1`.
        c.refuse_tx(
            u(1),
            TxBody::ArtBurn {
                release: 2,
                serial: 1,
                min_proceeds: 0,
            },
            Refusal::NotAllowed,
        );

        // Advance past 1 day close (Day 1): both burn lockout and artist royalty escrow unlock!
        next_day(&mut c);

        // Artist can now receive the unlocked royalty via PayPayable.
        c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::PayPayable {
                payee: artist_payee,
            }),
        })]);
        assert_eq!(c.mine_of(artist), escrowed_sum);

        // Now u(1) burns serial #1 on Day 1.
        let rel_before = c.s.art_releases[&2];
        let (curve_base, _, _, _, _) = quote_burn_one(&rel_before, rel_before.active_supply).unwrap();
        assert!(
            curve_base > mint1_base,
            "bonding curve must have appreciated above serial #1's cost basis"
        );
        let u1_before_burn = c.mine_of(u(1));
        let burn_fx = c.run(
            u(1),
            TxBody::ArtBurn {
                release: 2,
                serial: 1,
                min_proceeds: 0,
            },
        );
        assert!(burn_fx
            .iter()
            .any(|e| matches!(e, Effect::ArtBurned { release_id: 2, serial: 1, .. })));
        let u1_burn_net = c.mine_of(u(1)) - u1_before_burn;
        let expected_gross = if cost_basis_cap {
            curve_base.min(mint1_base)
        } else {
            curve_base
        };
        let expected_fee = part(expected_gross, u32::from(DEFAULT_BURN_FEE_BPS));
        assert_eq!(u1_burn_net, expected_gross - expected_fee);
        if cost_basis_cap {
            assert!(
                c.mine_of(u(1)) <= u1_start,
                "cost-basis burn cap prevents mint-pump-burn profit extraction"
            );
            let rel_after = &c.s.art_releases[&2];
            let floor = reserve_at(rel_after, rel_after.active_supply).unwrap();
            assert_eq!(rel_after.reserve - floor, curve_base - mint1_base);
        } else {
            assert!(u1_burn_net > mint1_base);
        }

        check_art(&c.s).expect("check_art A1-A8 must pass");
        check_state(&c.s).expect("full conservation holds with 0 wei drift");
    }

    run_art_scenario(false);
    run_art_scenario(true);
}

#[test]
fn zero_bankroll_perp_a2_cumulative_window_cap_blocks_close_reopen_churn_and_allows_void_rollover() {
    // P0-2 / PRRP-71 regression: on zero-bankroll PERP (`perp_house_mine = 0`, `perp_k_min = 5_000 MINE`,
    // `window_bps = 1_000` => 500 MINE/hr), normal settlements must NEVER refund `window_used` or
    // `biz_windows`. Repeated open+settle profitable churn hits the 500 MINE hourly cumulative A2 cap
    // and is refused with `Refusal::PoolAdmission`, capping Day-0 FIFO queue debt per hour.
    let mut c = Chain::new(settled_params());
    grant_ordinary(&mut c, u(1), 10_000 * MINE);

    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: PERP_BUSINESS_ID,
        call: Box::new(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: PLAIN_PERP_PRODUCT,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0u8; 32],
                attribution: AttributionFormat::Settlement,
            },
        }),
    })]);

    let accept_perp = |account: AccountId, locked: Amount, worst: Amount| {
        Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::Accept {
                account,
                product: PLAIN_PERP_PRODUCT,
                terms: biz::AcceptTerms {
                    locked,
                    worst,
                    basis: 0,
                    basis_frac: 0,
                    long: false,
                },
            },
        })
    };
    let settle_perp = |obligation: u64, returned: Amount| {
        Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::SettleActivity {
                obligation,
                returned,
                fees: Vec::new(),
                rake: None,
            },
        })
    };
    let refund_perp = |obligation: u64| {
        Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::RefundObligation { obligation },
        })
    };

    let p0 = &c.s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(p0.backing, 0);
    assert_eq!(biz::capacity(&c.s.params, p0), 5_000 * MINE);
    assert_eq!(p0.manifest.risk_policy.window_bps, 1_000);
    let window_cap = part(5_000 * MINE, p0.manifest.risk_policy.window_bps);
    assert_eq!(window_cap, 500 * MINE);
    let window_ms = p0.manifest.risk_policy.window_ms;

    // Open and profitably settle 10 positions of 50 MINE worst each (= 500 MINE cumulative) inside
    // the same hour. Each settlement pushes 50 MINE profit into the FIFO queue and MUST NOT refund
    // `window_used` or `biz_windows`.
    for i in 0u64..10 {
        c.ok(vec![accept_perp(u(1), 50 * MINE, 50 * MINE)]);
        let expected_used = u128::from(i + 1) * 50 * MINE;
        let w = c.s.biz_pools[&PERP_BUSINESS_ID].window;
        assert_eq!(c.s.biz_pools[&PERP_BUSINESS_ID].window_used, expected_used);
        assert_eq!(
            c.s.biz_windows
                .get(&(PERP_BUSINESS_ID, PLAIN_PERP_PRODUCT, w))
                .copied(),
            Some(expected_used)
        );

        // Profitable settlement (`returned = 100 MINE`, 50 MINE profit queued).
        c.ok(vec![settle_perp(i, 100 * MINE)]);
        let p = &c.s.biz_pools[&PERP_BUSINESS_ID];
        assert_eq!(p.exposure_open, 0);
        assert_eq!(p.queue_debt, expected_used);
        assert_eq!(
            p.window_used, expected_used,
            "settlement must never refund cumulative A2 window_used"
        );
        assert_eq!(
            c.s.biz_windows
                .get(&(PERP_BUSINESS_ID, PLAIN_PERP_PRODUCT, w))
                .copied(),
            Some(expected_used),
            "settlement must never refund cumulative per-product biz_windows"
        );
    }

    // Even with zero open exposure, the 500 MINE hourly cumulative A2 cap is exhausted: any new
    // open in the same window — even 1 wei of worst-case exposure — is refused with PoolAdmission.
    c.refuse_item(accept_perp(u(1), 50 * MINE, 50 * MINE), Refusal::PoolAdmission);
    c.refuse_item(accept_perp(u(1), MINE, 1), Refusal::PoolAdmission);

    // Advancing past `window_ms` rolls the A2 window over and permits new admissions again.
    c.after(window_ms, vec![]);
    c.ok(vec![accept_perp(u(1), 50 * MINE, 50 * MINE)]);
    let w2 = c.s.biz_pools[&PERP_BUSINESS_ID].window;
    assert_eq!(c.s.biz_pools[&PERP_BUSINESS_ID].window_used, 50 * MINE);
    assert_eq!(
        c.s.biz_windows
            .get(&(PERP_BUSINESS_ID, PLAIN_PERP_PRODUCT, w2))
            .copied(),
        Some(50 * MINE)
    );

    // Pre-risk cancellation (`RefundObligation` / `give_back`, zero P&L, whole stake returned)
    // still releases the window charge cleanly.
    c.ok(vec![refund_perp(10)]);
    assert_eq!(c.s.biz_pools[&PERP_BUSINESS_ID].window_used, 0);
    assert_eq!(
        c.s.biz_windows
            .get(&(PERP_BUSINESS_ID, PLAIN_PERP_PRODUCT, w2))
            .copied(),
        Some(0)
    );
    check_state(&c.s).expect("state invariants hold after cumulative A2 window test");
}
