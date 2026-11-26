//! PRRP-151 tests: height-gated `rules_version = 2` EDGE & PERP house capacity floor,
//! admission headroom, Day-0 PERP OI floor, accelerated `3x -> 4x` credit accrual, and
//! strict preservation of `rules_version = 1` bit-for-bit behavior and all bankruptcy-remote
//! & MINE conservation invariants.

mod common;

use common::*;
use mine_kernel::biz::{
    self, AttributionFormat, ClaimStyle, IssuanceBasis, IssuanceTiming, PoolAdmin, PoolCall,
    ProductEntry, V2_PERP_K_MIN,
};
use mine_kernel::house::{
    self, capacity_of_version, effective_admission_bps, headroom_of, headroom_of_version,
    V2_HOUSE_K_MIN,
};
use mine_kernel::invariants::{check_state, issued_mine, total_mine};
use mine_kernel::num::part;
use mine_kernel::perp::{
    self, PayoutConvention, PerpCall, PerpIssuance, PerpRules, PerpUserCall, PERP_BUSINESS_ID,
    V2_PERP_DEPTH_OI_FLOOR,
};
use mine_kernel::state::{schema_of, CURRENT_SCHEMA_VERSION, MAX_SUPPORTED_RULES_VERSION};
use mine_kernel::underlier::{
    FillSide, GapSamples, LiabilityBound, MarkTransform, NdfManifest, StaleLiqPolicy,
};
use mine_kernel::vault::{
    bootstrap_accrual_bps, bootstrap_accrual_bps_v2, insolvency_ramp_bps_v2,
    refill_weighted_basis_v2, ACCRUAL_BASE_BPS, ACCRUAL_BOOTSTRAP_MAX_BPS,
    ACCRUAL_BOOTSTRAP_MAX_BPS_V2, ACCRUAL_UNDERWATER_MAX_BPS_V2, INSOLVENCY_RAMP_V2_MS,
};
use mine_kernel::{
    AccountId, Amount, ChainInput, Change, Effect, GameId, Item, Params, ProductId, Refusal,
    RuleAccount, TableInput, TxBody, MINE,
};

const ROULETTE: GameId = GameId(100);
const MILLION: Amount = 1_000_000 * MINE;

fn settled_params() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.fee_burn_bps = 0;
    p.upgrade_lead_blocks = 2;
    p
}

fn notice_item(change: Change, epoch: u64) -> Item {
    Item::Chain(ChainInput::Notice { change, epoch })
}

fn grant_ordinary(c: &mut Chain, who: AccountId, amount: Amount) {
    let idx = RuleAccount::GraduationTreasury.index();
    assert!(c.s.rule[idx] >= amount);
    c.s.rule[idx] -= amount;
    let mut acct = c.s.accounts.get(&who).cloned().unwrap_or_default();
    acct.mine += amount;
    c.s.accounts.insert(who, acct);
}

fn bet(
    round: u64,
    game: GameId,
    stake: Amount,
    max_profit: Amount,
    cost: Amount,
    long: bool,
) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game,
        stake,
        most_stake: stake,
        max_profit,
        cost,
        cost_frac: 0,
        long,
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

fn activate_rules_v2(c: &mut Chain) -> Vec<Effect> {
    let target = c.s.height + 3;
    let fx = c.ok(vec![notice_item(
        Change::RulesUpgrade {
            rules_version: 2,
            height: target,
        },
        0,
    )]);
    assert!(fx.contains(&Effect::UpgradeScheduled {
        rules_version: 2,
        height: target,
    }));
    while c.s.height + 1 < target {
        c.ok(vec![]);
        assert_eq!(c.s.rules_version, 1);
    }
    let act_fx = c.ok(vec![]);
    assert!(act_fx.contains(&Effect::RulesActivated {
        rules_version: 2,
        height: target,
    }));
    assert_eq!(c.s.rules_version, 2);
    assert_eq!(c.s.schema_version, CURRENT_SCHEMA_VERSION);
    act_fx
}

fn ndf_manifest() -> NdfManifest {
    NdfManifest {
        first_contract: 1,
        max_obs_age_blocks: 30,
        gap_samples: GapSamples::CountAsObserved,
        transform: MarkTransform::BandedLive { band_bps: 45 },
        stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
        max_liquidations_per_block: 8,
        entry_bps: 50,
        exit_bps: 50,
        max_slippage_bps: 200,
        expiry_admission_cutoff: 30,
        max_liability: 200_000 * MINE,
        liability_bound: LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_000,
            max_win: 10_000 * MINE,
        },
        market_budget: 200_000 * MINE,
        aggregate_budget: 500_000 * MINE,
        max_leverage: 2,
        max_position_margin: 10_000 * MINE,
        max_position_notional: 50_000 * MINE,
        min_depth: 100 * MINE,
        gate_bps: 45,
        min_manip_cost: MINE / 10,
        worst_mark_gap_bps: 500,
        liquidation_buffer_bps: 500,
    }
}

fn perp_rules() -> PerpRules {
    PerpRules {
        payout: Some(PayoutConvention::LinearReturn),
        issuance: Some(PerpIssuance {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::ExpectedCost,
        }),
        min_position_margin: 5 * MINE,
        admission_stop_trigger: 25,
        hold_bps: 0,
        vault_bps: 0,
        payee_bps: 0,
        payee: None,
        allow_increase: false,
        force_close_at_cutoff: true,
    }
}

#[test]
fn rules_v2_schema_mapping_and_bootstrap_accrual_v2_curve() {
    assert_eq!(MAX_SUPPORTED_RULES_VERSION, 2);
    assert_eq!(schema_of(1), Some(1));
    assert_eq!(schema_of(2), Some(1));
    assert_eq!(schema_of(3), None);

    let target = 5 * MILLION;
    let t0 = 1_000_000_000u64;

    // Steady-state / disabled target -> 1.00x.
    assert_eq!(bootstrap_accrual_bps_v2(0, 0, None, t0), ACCRUAL_BASE_BPS);
    assert_eq!(
        bootstrap_accrual_bps_v2(target as i128, target, None, t0),
        ACCRUAL_BASE_BPS
    );
    assert_eq!(
        bootstrap_accrual_bps_v2((7 * MILLION) as i128, target, None, t0),
        ACCRUAL_BASE_BPS
    );

    // Bootstrapping [0, lp_target): linear 3.00x at 0 -> 2.00x at 50% -> 1.00x at 100%.
    assert_eq!(
        bootstrap_accrual_bps_v2(0, target, None, t0),
        ACCRUAL_BOOTSTRAP_MAX_BPS_V2
    );
    assert_eq!(
        bootstrap_accrual_bps_v2((2_500_000 * MINE) as i128, target, None, t0),
        20_000
    );

    // Underwater (tracked_lp < 0): 3.00x immediately, concave ramp to 4.00x over 24h.
    let neg = -(100 * MINE as i128);
    assert_eq!(
        bootstrap_accrual_bps_v2(neg, target, Some(t0), t0),
        30_000,
        "immediate 3.00x when queue opens"
    );
    let m_6h = bootstrap_accrual_bps_v2(neg, target, Some(t0), t0 + INSOLVENCY_RAMP_V2_MS / 4);
    let m_12h = bootstrap_accrual_bps_v2(neg, target, Some(t0), t0 + INSOLVENCY_RAMP_V2_MS / 2);
    let m_24h = bootstrap_accrual_bps_v2(neg, target, Some(t0), t0 + INSOLVENCY_RAMP_V2_MS);
    let m_72h = bootstrap_accrual_bps_v2(neg, target, Some(t0), t0 + 3 * INSOLVENCY_RAMP_V2_MS);
    assert_eq!(m_6h, 34_375, "at 6h (u=2500): 30000 + 2500*17500/10000 = 34375");
    assert_eq!(m_12h, 37_500, "at 12h (u=5000): 30000 + 5000*15000/10000 = 37500");
    assert_eq!(m_24h, ACCRUAL_UNDERWATER_MAX_BPS_V2);
    assert_eq!(m_72h, ACCRUAL_UNDERWATER_MAX_BPS_V2);
    // Concavity: first 12h gain (+7500) > second 12h gain (+2500).
    assert!(m_12h - 30_000 > m_24h - m_12h);
    assert_eq!(insolvency_ramp_bps_v2(None, t0), ACCRUAL_BOOTSTRAP_MAX_BPS_V2);

    // v1 bootstrap_accrual_bps remains untouched (2.00x ceiling).
    assert_eq!(
        bootstrap_accrual_bps(0, target, None, t0),
        ACCRUAL_BOOTSTRAP_MAX_BPS
    );
    assert_eq!(
        bootstrap_accrual_bps(neg, target, Some(t0), t0 + 3 * INSOLVENCY_RAMP_V2_MS),
        20_000
    );

    // Weighted refill v2 honors 4x below 0, 2x midpoint across [0, lp_target], and 1x above.
    let w = refill_weighted_basis_v2(
        -(1_000 * MINE as i128),
        1_000 * MINE + target + 500 * MINE,
        target,
        Some(t0),
        t0 + INSOLVENCY_RAMP_V2_MS,
    );
    assert_eq!(w, 4_000 * MINE + 2 * target + 500 * MINE);
}

#[test]
fn edge_v1_preserved_then_v2_lifts_capacity_headroom_and_3x_to_4x_credits_with_fifo_conservation() {
    let mut c = Chain::new(settled_params());
    let alice = u(10);
    let bob = u(11);
    grant_ordinary(&mut c, alice, 500_000 * MINE);
    grant_ordinary(&mut c, bob, 500_000 * MINE);
    c.s.opened.tables_day = 1;
    // Step one empty block to latch genesis prologue flags before running refuse_tx checks.
    c.ok(vec![]);

    // Under rules_version = 1 at 0 MINE cash: capacity is 5,000 MINE, A1 = 2% = 100 MINE.
    assert_eq!(c.s.rules_version, 1);
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(house::capacity(&c.s), 5_000 * MINE);
    assert_eq!(house::headroom(&c.s, ROULETTE, false), 100 * MINE);
    assert_eq!(house::headroom(&c.s, ROULETTE, true), 25 * MINE);
    assert_eq!(house::current_accrual_bps(&c.s), 20_000);

    // A 1,000 MINE stake / 1,000 MINE profit bet MUST be refused with HouseLimit under v1.
    c.refuse_tx(
        alice,
        bet(0, ROULETTE, 1_000 * MINE, 1_000 * MINE, 50 * MINE, false),
        Refusal::HouseLimit,
    );

    // Height-gated activation of rules_version = 2.
    activate_rules_v2(&mut c);
    check_state(&c.s).expect("state valid after v2 activation");

    // Under rules_version = 2 at 0 MINE cash:
    // - effective_k_min = 1,000,000 MINE
    // - A1 normal = 5% = 50,000 MINE; A1 long = 2% = 20,000 MINE
    // - A2 table/hour = 50% = 500,000 MINE; casino/hour = 100% = 1,000,000 MINE
    // - accrual = 3.00x (30,000 bps) at tracked_lp == 0
    assert_eq!(house::effective_k_min(&c.s), V2_HOUSE_K_MIN);
    assert_eq!(house::capacity(&c.s), V2_HOUSE_K_MIN);
    assert_eq!(house::headroom(&c.s, ROULETTE, false), 50_000 * MINE);
    assert_eq!(house::headroom(&c.s, ROULETTE, true), 20_000 * MINE);
    assert_eq!(house::current_accrual_bps(&c.s), 30_000);

    // headroom_of_version agrees identically with house::headroom for both v1 and v2.
    let hour = house::hour_at(
        c.s.params.genesis_ms,
        c.s.params.house.hour_ms,
        c.s.time_ms,
    );
    let table = c.s.house_tables.get(&ROULETTE).copied().unwrap_or_default();
    assert_eq!(
        headroom_of(&c.s.params.house, &c.s.house, table, hour, false),
        100 * MINE,
        "headroom_of preserves v1 compatibility"
    );
    assert_eq!(
        headroom_of_version(&c.s.params.house, &c.s.house, table, hour, false, 2),
        house::headroom(&c.s, ROULETTE, false)
    );
    assert_eq!(
        headroom_of_version(&c.s.params.house, &c.s.house, table, hour, true, 2),
        house::headroom(&c.s, ROULETTE, true)
    );
    assert_eq!(
        capacity_of_version(&c.s.params.house, &c.s.house, c.s.time_ms, 2),
        V2_HOUSE_K_MIN
    );
    assert_eq!(
        effective_admission_bps(&c.s.params.house, 2),
        (500, 200, 5_000, 10_000, 5_000, 10_000)
    );

    // 1) Large normal bet (stake 40,000 MINE, max_profit 40,000 MINE) is admitted cleanly at 0 MINE cash!
    let alice_before = c.mine_of(alice);
    let cost_1 = 200 * MINE; // 0.5% <= 99 bps cap
    c.run(
        alice,
        bet(0, ROULETTE, 40_000 * MINE, 40_000 * MINE, cost_1, false),
    );
    check_state(&c.s).expect("invariants hold with open v2 books");

    // 2) Alice wins 40,000 MINE profit while house has 0 cash:
    //    - Alice's 40,000 MINE stake returns immediately (player's own money first!)
    //    - 40,000 MINE profit enters FIFO queue (queue_debt == 40,000, cash == 0)
    //    - Alice earns 3.00x EDGE = 600 EDGE on cost_1 = 200 MINE!
    let fx = c.ok(vec![house_settle(0, 80_000 * MINE)]);
    assert_eq!(c.mine_of(alice), alice_before);
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(c.s.house.queue_debt, 40_000 * MINE);
    assert!(c.s.house.insolvent_since_ms.is_some());
    let settled_0 = fx.iter().find_map(|e| match e {
        Effect::HouseSettled {
            round: 0,
            paid,
            queued,
            edge,
            ..
        } => Some((*paid, *queued, *edge)),
        _ => None,
    });
    assert_eq!(settled_0, Some((0, 40_000 * MINE, 600 * MINE)));
    check_state(&c.s).expect("invariants hold when FIFO queue opens");

    // 3) Advance 24h while underwater:
    //    - NO 12h half-throttle on effective_k_min (still 1,000,000 MINE!)
    //    - Underwater accrual ramps to 4.00x (40,000 bps)!
    c.after(INSOLVENCY_RAMP_V2_MS, vec![]);
    assert_eq!(house::effective_k_min(&c.s), V2_HOUSE_K_MIN);
    assert_eq!(house::current_accrual_bps(&c.s), 40_000);

    // Bob places a long-shot bet (max_profit 15,000 MINE) even after 24h underwater (zero half-throttle!)
    // and settles as a loss (stake 100 MINE): drains 100 MINE to Alice FIFO, cash remains 0 while
    // queue_debt > 0, and Bob earns 4.00x EDGE = 2.0 EDGE on 0.5 MINE cost!
    c.run(
        bob,
        bet(1, ROULETTE, 100 * MINE, 15_000 * MINE, MINE / 2, true),
    );
    let fx_bob = c.ok(vec![house_settle(1, 0)]);
    assert_eq!(c.s.house.cash, 0);
    assert_eq!(c.s.house.queue_debt, 39_900 * MINE);
    assert_eq!(c.mine_of(alice), alice_before + 100 * MINE);
    let bob_edge = fx_bob.iter().find_map(|e| match e {
        Effect::HouseSettled { round: 1, edge, .. } => Some(*edge),
        _ => None,
    });
    assert_eq!(bob_edge, Some(2 * MINE));
    assert!(fx_bob.iter().any(|e| matches!(
        e,
        Effect::HouseQueuePaid {
            entry: 0,
            account,
            amount
        } if *account == alice && *amount == 100 * MINE
    )));

    // 4) Bob places and loses a 50,000 MINE stake bet (40,000 MINE max_profit):
    //    - 39,900 MINE finishes draining Alice's FIFO claim completely!
    //    - Remaining 10,100 MINE becomes free house cash (`queue_debt == 0`, `insolvent_since_ms == None`)!
    //    - Zero MINE created or destroyed (`total_mine == issued_mine`).
    c.run(
        bob,
        bet(2, ROULETTE, 50_000 * MINE, 40_000 * MINE, 100 * MINE, false),
    );
    c.ok(vec![house_settle(2, 0)]);
    assert_eq!(c.s.house.queue_debt, 0);
    assert_eq!(c.s.house.cash, 10_100 * MINE);
    assert_eq!(c.s.house.insolvent_since_ms, None);
    assert_eq!(c.mine_of(alice), alice_before + 40_000 * MINE);
    assert_eq!(total_mine(&c.s), issued_mine(&c.s));
    check_state(&c.s).expect("full conservation & bankruptcy-remote invariants pass");
}

#[test]
fn perp_v2_lifts_day0_capacity_oi_floor_and_accrues_3x_to_4x_credits() {
    let mut c = Chain::new(settled_params());
    let trader_a = u(20);
    let trader_b = u(21);
    grant_ordinary(&mut c, trader_a, 200_000 * MINE);
    grant_ordinary(&mut c, trader_b, 200_000 * MINE);

    let perp_pool = c.s.biz_pools.get(&PERP_BUSINESS_ID).unwrap();
    assert_eq!(perp_pool.backing, 0);
    // v1 capacity at 0 backing is 5,000 MINE (2% long_obligation_bps = 100 MINE max locked+worst!).
    assert_eq!(
        biz::capacity_at_version(&c.s.params, perp_pool, c.s.time_ms, 1),
        5_000 * MINE
    );
    assert_eq!(perp::current_accrual_bps(&c.s), 20_000);

    // Admit canonical NDF PERP listing (`ProductId(1)`).
    let product = ProductId(1);
    c.ok(vec![Item::Chain(ChainInput::Perp {
        call: Box::new(PerpCall::AdmitListing {
            business: PERP_BUSINESS_ID,
            product,
            manifest: ndf_manifest(),
            rules: perp_rules(),
            rules_hash: [0x11; 32],
        }),
    })]);
    // Step one block so the perp clock records a live mark.
    c.after(1_000, vec![]);

    // Under rules_version = 1 at 0 MINE backing:
    // A 1,000 MINE margin, 2x leverage (2,000 MINE notional) trade MUST be refused
    // (`PoolAdmission` because v1 capacity is 5,000 MINE -> 2% = 100 MINE max locked+worst!).
    let v1_open = c.tx(
        trader_a,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: product,
                side: FillSide::Long,
                margin: 1_000 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    let v1_fx = c.block(vec![v1_open]);
    assert!(
        v1_fx.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::PoolAdmission,
                ..
            }
        )),
        "v1 must refuse 1,000 MINE PERP open at 0 backing with PoolAdmission, got: {v1_fx:?}"
    );
    assert_eq!(c.s.perp_markets[&product].oi_long, 0);

    // Activate rules_version = 2!
    activate_rules_v2(&mut c);

    let perp_pool = c.s.biz_pools.get(&PERP_BUSINESS_ID).unwrap();
    assert_eq!(
        biz::effective_perp_k_min_at_version(&c.s.params, perp_pool, c.s.time_ms, 2),
        V2_PERP_K_MIN
    );
    assert_eq!(
        biz::capacity_at_version(&c.s.params, perp_pool, c.s.time_ms, 2),
        V2_PERP_K_MIN
    );
    assert_eq!(perp::current_accrual_bps(&c.s), 30_000);
    assert_eq!(V2_PERP_DEPTH_OI_FLOOR, 50_000 * MINE);

    // Under rules_version = 2 at 0 MINE backing:
    // A 5,000 MINE margin, 2x leverage (10,000 MINE notional) trade opens cleanly with ZERO refusal!
    c.run(
        trader_a,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: product,
                side: FillSide::Long,
                margin: 5_000 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    assert_eq!(c.s.perp_markets[&product].oi_long, 10_000 * MINE);
    check_state(&c.s).expect("PERP open valid under v2");

    // Closing the position settles fees into the PERP pool and mints 3.00x boosted PERP credits!
    // Entry spread (50 bps of 10k = 50 MINE) + exit spread (50 bps of 10k = 50 MINE) = 100 MINE fee;
    // Steady-state rate is 1/2 (50%), boosted 3.00x -> 150 PERP credits!
    c.run(
        trader_a,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 0,
                expect: None,
            },
        },
    );
    let acct_a = biz::account_of(&c.s, PERP_BUSINESS_ID, trader_a);
    let pending_a: Amount = acct_a.pending.iter().map(|(_, u)| *u).sum();
    assert_eq!(
        pending_a,
        150 * MINE,
        "v2 PERP at tracked_lp == 0 earns 3.00x (150 PERP on 100 MINE protocol fees at 1/2 base rate)"
    );

    // Test underwater PERP FIFO queue + 24h ramp -> 4.00x accrual + zero 12h half-throttle:
    let p5 = ProductId(5);
    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: PERP_BUSINESS_ID,
        call: Box::new(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: p5,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0u8; 32],
                attribution: AttributionFormat::Settlement,
            },
        }),
    })]);
    let ob_win = c.s.biz_pools[&PERP_BUSINESS_ID].next_obligation;
    c.ok(vec![Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::Accept {
            account: trader_b,
            product: p5,
            terms: biz::AcceptTerms {
                locked: 1_000 * MINE,
                worst: 5_000 * MINE,
                basis: 10 * MINE,
                basis_frac: 0,
                long: true,
            },
        },
    })]);
    c.ok(vec![Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::SettleActivity {
            obligation: ob_win,
            returned: 6_000 * MINE,
            fees: vec![],
            rake: None,
        },
    })]);
    let pool_after_win = c.s.biz_pools.get(&PERP_BUSINESS_ID).unwrap();
    assert_eq!(
        pool_after_win.backing, 0,
        "queue_debt > 0 => backing == 0 invariant holds"
    );
    assert!(pool_after_win.queue_debt > 0);
    assert!(pool_after_win.insolvent_since_ms.is_some());

    // Advance 24h: no 12h half-throttle, and accrual hits 4.00x (40,000 bps)!
    c.after(INSOLVENCY_RAMP_V2_MS, vec![]);
    let pool_24h = c.s.biz_pools.get(&PERP_BUSINESS_ID).unwrap();
    assert_eq!(
        biz::effective_perp_k_min_at_version(&c.s.params, pool_24h, c.s.time_ms, 2),
        V2_PERP_K_MIN
    );
    assert_eq!(perp::current_accrual_bps(&c.s), 40_000);

    // Settle a trade while underwater at 24h -> earns 4.00x (400% * 50% = 200% of 10 MINE = 20 PERP).
    let ob_uw = c.s.biz_pools[&PERP_BUSINESS_ID].next_obligation;
    c.ok(vec![Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::Accept {
            account: trader_b,
            product: p5,
            terms: biz::AcceptTerms {
                locked: 1_000 * MINE,
                worst: 5_000 * MINE,
                basis: 10 * MINE,
                basis_frac: 0,
                long: true,
            },
        },
    })]);
    let before_b: Amount = biz::account_of(&c.s, PERP_BUSINESS_ID, trader_b)
        .pending
        .iter()
        .map(|(_, u)| *u)
        .sum();
    c.ok(vec![Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::SettleActivity {
            obligation: ob_uw,
            returned: 0,
            fees: vec![],
            rake: None,
        },
    })]);
    let after_b: Amount = biz::account_of(&c.s, PERP_BUSINESS_ID, trader_b)
        .pending
        .iter()
        .map(|(_, u)| *u)
        .sum();
    assert_eq!(
        after_b - before_b,
        part(10 * MINE, 40_000) / 2,
        "underwater PERP at 24h earns 4.00x (20 PERP on 10 MINE fee basis at 1/2 base rate)"
    );
    assert_eq!(total_mine(&c.s), issued_mine(&c.s));
    check_state(&c.s).expect("all PERP and chain invariants hold under v2");
}
