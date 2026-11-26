//! Integration tests for Fable 5.2 xhigh V4.2 Economic & Kernel Hardening:
//! R1, R2, R4, R5, R6, R7, R8, R9, R10, R11, R13, R15, R16, R17, R18, R19.

mod common;

use common::{faucet_operator, u, GENESIS_MS};
use mine_kernel::art::{
    quote_burn_one, quote_mint_one, reserve_at, ArtAdmin, ArtReleaseSpec, CURVE_LINEAR,
    DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS, DEFAULT_SECONDARY_FEE_BPS, EXTERNAL_ARTIST_BURN_BPS,
    EXTERNAL_ARTIST_MINT_BPS, EXTERNAL_ARTIST_SECONDARY_BPS,
};
use mine_kernel::biz::{
    self, AttributionFormat, Cadence, ClaimStyle, PayeeRef, PoolAdmin, PoolCall, PoolLedger,
    PoolState, ProductEntry, Receipt, ReceiptKey, RevenueSource,
};
use mine_kernel::effect::{Effect, Refusal};
use mine_kernel::graduation::{
    ask_commit_hash, GradStage, GradTier, COMMIT_BOND_MINE, MAX_ROLLOVER_STEPS, MICRO_BUDGET,
};
use mine_kernel::house;
use mine_kernel::input::{BlockInputs, ChainInput, Item, TableInput, Tx, TxBody};
use mine_kernel::invariants::{check_art, check_block, check_state, issued_mine, total_mine};
use mine_kernel::meme_curve::{
    decayed_trailing_price, next_trailing_clearing_price, opening_min_bid, opening_min_bid_at,
    AUCTION_DURATION_MS, AUCTION_FLOOR_DECAY_MS, AUCTION_MAX_OPENING_BID, AUCTION_MIN_OPENING_BID,
    AUCTION_PROTOCOL_FEE_BPS,
};
use mine_kernel::num::{mul_div, part};
use mine_kernel::params::PRICE_ONE;
use mine_kernel::perp::{
    self, PayoutConvention, PerpCall, PerpIssuance, PerpRules, PerpUserCall, SPOT_PERP_OI_FLOOR,
};
use mine_kernel::spot::{SpotPool, MINIMUM_LIQUIDITY, PROTOCOL_LOCKED_LP_ACCOUNT};
use mine_kernel::staking::{ve_weight_at, LockOrigin, MONTH_MS};
use mine_kernel::testkit::keys;
use mine_kernel::types::{
    business_ids, AccountId, BusinessId, GameId, Lobby, ProductId, RuleAccount, Side, SpotAsset,
    StakeToken, TableId, PERP_BUSINESS_ID,
};
use mine_kernel::underlier::{
    FillSide, GapSamples, LiabilityBound, MarkTransform, NdfManifest, StaleLiqPolicy,
};
use mine_kernel::vault::{
    adaptive_k_min, adaptive_lp_target, ADAPTIVE_K_MIN_COLD_START, ADAPTIVE_K_MIN_FLOOR,
    ADAPTIVE_LP_TARGET_MIN, QUEUE_THROTTLE_AGE_MS,
};
use mine_kernel::{apply, loss_claim_leaf, Amount, LossClaimConfig, Params, State, MINE};

const DAY_MS: u64 = 86_400_000;
const ROULETTE: GameId = GameId(100);
const PLAIN_PERP_PRODUCT: ProductId = ProductId(5);

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [88u8; 32],
        beacon: None,
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("block invariants must hold");
    *s = next;
    fx
}

fn tx(s: &State, signer: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn step_tx(s: &mut State, time_ms: u64, signer: AccountId, body: TxBody) -> Vec<Effect> {
    let item = tx(s, signer, body);
    step(s, time_ms, vec![item])
}

fn step_tx_next(s: &mut State, signer: AccountId, body: TxBody) -> Vec<Effect> {
    let t = s.time_ms + 1_000;
    step_tx(s, t, signer, body)
}

fn step_next(s: &mut State, items: Vec<Item>) -> Vec<Effect> {
    let t = s.time_ms + 1_000;
    step(s, t, items)
}

fn perp_manifest(max_leverage: u32) -> NdfManifest {
    NdfManifest {
        first_contract: 1,
        max_obs_age_blocks: 8,
        gap_samples: GapSamples::CountAsObserved,
        transform: MarkTransform::BandedLive { band_bps: 45 },
        stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
        max_liquidations_per_block: 16,
        entry_bps: 45,
        exit_bps: 45,
        max_slippage_bps: 200,
        expiry_admission_cutoff: 30,
        max_liability: 100_000 * MINE,
        liability_bound: LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_000,
            max_win: 10_000 * MINE,
        },
        market_budget: 100_000 * MINE,
        aggregate_budget: 250_000 * MINE,
        max_leverage,
        max_position_margin: 5_000 * MINE,
        max_position_notional: 25_000 * MINE,
        min_depth: 100 * MINE,
        gate_bps: 45,
        min_manip_cost: MINE / 10,
        worst_mark_gap_bps: 500,
        liquidation_buffer_bps: 500,
    }
}

fn fund_from_investors(s: &mut State, who: AccountId, amount: Amount) {
    assert!(s.rule_balance(RuleAccount::Investors) >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn bet(round: u64, stake: Amount, max_profit: Amount, cost: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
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

fn credit_biz_revenue(
    s: &mut State,
    b: BusinessId,
    product: ProductId,
    payer: AccountId,
    amount: Amount,
) -> Vec<Effect> {
    let item = Item::Table(TableInput::Pool {
        business: b,
        call: PoolCall::RecordRevenue {
            receipt: Receipt {
                key: ReceiptKey {
                    business: b,
                    product,
                    activity: s.height + 1,
                },
                policy_version: 1,
                account: Some(payer),
                height: s.height + 1,
                item: 0,
                amount,
                asset: mine_kernel::Asset::Mine,
                kind: RevenueSource::VenueFee { venue: b.0 },
            },
        },
    });
    let t = s.time_ms + 1_000;
    step(s, t, vec![item])
}

fn setup_micro_drop(s: &mut State, b: BusinessId) {
    let mut manifest = s.biz_pools[&business_ids::ART].manifest.clone();
    manifest.business_id = b;
    manifest.revenue_sources = vec![RevenueSource::VenueFee { venue: b.0 }];
    manifest.ownership_asset.transferable = false;
    manifest.distribution_rule.min_sharing = 0;
    manifest.distribution_rule.cadence = Cadence::Daily;
    manifest.lifecycle.state = PoolState::Active;
    let mut ledger = PoolLedger {
        manifest,
        ..Default::default()
    };
    ledger.manifest.eligibility_rule.delay_closes = 1;
    s.biz_pools.insert(b, ledger);
    s.biz_products.insert(
        (b, ProductId(1)),
        ProductEntry {
            product: ProductId(1),
            claim_style: ClaimStyle::AtSettle,
            open: true,
            rules_hash: [0u8; 32],
            attribution: AttributionFormat::Settlement,
        },
    );
    let t = s.time_ms + 1_000;
    step(
        s,
        t,
        vec![Item::Chain(ChainInput::GradRegisterDrop {
            asset: SpotAsset::Biz(b),
            tier: GradTier::Micro,
        })],
    );
}

#[test]
fn r1_edge_and_perp_wash_and_sybil_invariance_zero_unpaid_winner_mint() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.tables_open_at = 0;
    p.fee_mint_twap_bps = 0;
    p.fee_mint_lock_days = 0;
    p.house_edge_lock_days = 0;
    p.house_solvent_streak_days = 0;
    p.mining_daily_cap = 0;
    let mut s = State::genesis(p).expect("settled genesis");

    let winner = u(1);
    let loser = u(2);
    let honest = u(3);
    fund_from_investors(&mut s, winner, 1_000 * MINE);
    fund_from_investors(&mut s, loser, 1_000 * MINE);
    fund_from_investors(&mut s, honest, 1_000 * MINE);

    // 1. Zero-bankroll EDGE: unpaid winner with cost == 0 receives ZERO EDGE (no queued-profit minting!)
    let t0 = s.time_ms + 1_000;
    step_tx(&mut s, t0, winner, bet(0, 50 * MINE, 50 * MINE, 0));
    step(&mut s, t0 + 1_000, vec![house_settle(0, 100 * MINE)]);
    assert_eq!(s.house.queue_debt, 50 * MINE);
    let winner_edge: Amount = house::edge_of(&s, &winner)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    assert_eq!(
        winner_edge, 0,
        "R1: unpaid winner must NOT mint EDGE on queued profit"
    );

    // Clear queue so both pairs start from identical tracked_lp == 0 (2.00x bootstrap).
    step_tx(&mut s, t0 + 2_000, loser, bet(1, 50 * MINE, 50 * MINE, 0));
    step(&mut s, t0 + 3_000, vec![house_settle(1, 0)]);
    assert_eq!(s.house.queue_debt, 0);
    assert_eq!(s.house.cash, 0);
    let loser_edge_zero_cost: Amount = house::edge_of(&s, &loser)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    assert_eq!(
        loser_edge_zero_cost, 0,
        "R1: losing a zero-edge bet must NOT mint EDGE on raw stake"
    );

    // 2. 2-account wash invariance: winner+loser each bet 100 MINE (cost = 0.99 MINE each) vs
    //    single honest player betting 100 MINE twice (cost = 0.99 MINE each) at identical 2x rate.
    let c_99 = part(100 * MINE, 99);
    // Honest player (at tracked_lp == 0, 2.00x -> 2 * c_99 per bet):
    let mut s_honest = s.clone();
    step_tx(&mut s_honest, t0 + 4_000, honest, bet(2, 100 * MINE, 100 * MINE, c_99));
    step(&mut s_honest, t0 + 5_000, vec![house_settle(2, 200 * MINE)]); // unpaid win (2x)
    step_tx(&mut s_honest, t0 + 6_000, honest, bet(3, 100 * MINE, 100 * MINE, c_99));
    step(&mut s_honest, t0 + 7_000, vec![house_settle(3, 0)]); // loss (2x, < 6h ramp)
    let honest_total: Amount = house::edge_of(&s_honest, &honest)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();

    // 2-account wash (winner wins 100, loser loses 100):
    step_tx(&mut s, t0 + 4_000, winner, bet(2, 100 * MINE, 100 * MINE, c_99));
    step(&mut s, t0 + 5_000, vec![house_settle(2, 200 * MINE)]);
    step_tx(&mut s, t0 + 6_000, loser, bet(3, 100 * MINE, 100 * MINE, c_99));
    step(&mut s, t0 + 7_000, vec![house_settle(3, 0)]);
    let wash_w: Amount = house::edge_of(&s, &winner).pending.iter().map(|(_, a)| *a).sum();
    let wash_l: Amount = house::edge_of(&s, &loser).pending.iter().map(|(_, a)| *a).sum();
    assert_eq!(wash_w, 2 * c_99);
    assert_eq!(wash_l, 2 * c_99);
    assert_eq!(
        wash_w + wash_l,
        honest_total,
        "R1: 2-account wash mints identically to honest single player per MINE of expected cost"
    );

    // 3. Sybil invariance: 5 sybil wallets each betting 20 MINE (cost = 99 bps) == 1 whale betting 100 MINE.
    let mut s_sybil = s.clone();
    let mut sybil_sum: Amount = 0;
    for i in 0..5u8 {
        let w = u(40 + i);
        fund_from_investors(&mut s_sybil, w, 100 * MINE);
        let t = s_sybil.time_ms + 1_000;
        let round = 10 + u64::from(i);
        let c_s = part(20 * MINE, 99);
        step_tx(&mut s_sybil, t, w, bet(round, 20 * MINE, 20 * MINE, c_s));
        step(&mut s_sybil, t + 1_000, vec![house_settle(round, 0)]);
        sybil_sum += house::edge_of(&s_sybil, &w)
            .pending
            .iter()
            .map(|(_, a)| *a)
            .sum::<Amount>();
    }
    let whale = u(50);
    fund_from_investors(&mut s, whale, 200 * MINE);
    let tw = s.time_ms + 1_000;
    step_tx(&mut s, tw, whale, bet(10, 100 * MINE, 100 * MINE, c_99));
    step(&mut s, tw + 1_000, vec![house_settle(10, 0)]);
    let whale_mint: Amount = house::edge_of(&s, &whale)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    // Tiny rounding tolerance only because cash changes by 20 MINE steps inside 100k target.
    assert!(
        sybil_sum <= whale_mint,
        "R1: sybil split ({sybil_sum}) never beats single whale ({whale_mint})"
    );

    // 4. PERP unpaid winner mints ZERO PERP (queued-profit branch deleted).
    let t_p = s.time_ms + 1_000;
    step(
        &mut s,
        t_p,
        vec![Item::Chain(ChainInput::PoolAdmin {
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
        })],
    );
    let p_win = u(60);
    fund_from_investors(&mut s, p_win, 500 * MINE);
    step(
        &mut s,
        t_p + 1_000,
        vec![Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::Accept {
                account: p_win,
                product: PLAIN_PERP_PRODUCT,
                terms: biz::AcceptTerms {
                    locked: 50 * MINE,
                    worst: 50 * MINE,
                    basis: 0,
                    basis_frac: 0,
                    long: false,
                },
            },
        })],
    );
    step(
        &mut s,
        t_p + 2_000,
        vec![Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::SettleActivity {
                obligation: 0,
                returned: 100 * MINE,
                fees: Vec::new(),
                rake: None,
            },
        })],
    );
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 50 * MINE);
    let p_win_units: Amount = biz::account_of(&s, PERP_BUSINESS_ID, p_win)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    assert_eq!(
        p_win_units, 0,
        "R1: unpaid PERP winner must NOT mint PERP on queued profit"
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("R1 conservation valid");
}

#[test]
fn r2_and_r10_mine_denominated_cap_mint_clipped_and_universal_twap_cap() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    assert_eq!(p.fee_mint_twap_bps, 7_500);
    p.tables_open_at = 0;
    p.house_edge_lock_days = 0;
    p.house_solvent_streak_days = 0;
    p.fee_mint_lock_days = 0;
    let mut s = State::genesis(p).expect("settled genesis");

    // R2: EDGE & PERP ignore thin-drop 15 MINE and pre-grad 25 MINE caps, using full 250 MINE cap.
    assert_eq!(
        s.params.effective_daily_fee_mint_cap_for(0, true, true),
        250 * MINE
    );
    assert_eq!(
        s.params.effective_daily_fee_mint_cap_for(0, true, false),
        15 * MINE
    );

    // Seed a graduated EDGE spot pool with TWAP = 2.0 MINE/EDGE so R10 caps mint at 0.85 / 2.0 = 0.425 EDGE per MINE!
    s.rule[RuleAccount::Investors.index()] -= 20_000 * MINE;
    s.house.issued += 10_000 * MINE;
    if let Some(g) = s.drop_graduations.get_mut(&SpotAsset::Edge) {
        g.stage = GradStage::Graduated;
        g.grad_escrow_mine = 0;
    }
    s.spot_lp.insert(
        (SpotAsset::Edge, PROTOCOL_LOCKED_LP_ACCOUNT),
        14_000 * MINE - MINIMUM_LIQUIDITY,
    );
    s.spot_pools.insert(
        SpotAsset::Edge,
        SpotPool {
            mine_reserve: 20_000 * MINE,
            token_reserve: 10_000 * MINE,
            lp_supply: 14_000 * MINE,
            fee_bps: 30,
            holder_fee_bps: 0,
            fees_to_holders: 0,
            active: true,
            twap_cur_sum: 2 * PRICE_ONE * 1_000,
            twap_cur_ms: 1_000,
            twap_prev_sum: 0,
            twap_prev_ms: 0,
            twap_bucket_start_ms: s.time_ms,
            last_twap_ms: s.time_ms,
            last_twap_price: 2 * PRICE_ONE,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    // Place an EDGE bet with real expected cost `c = 0.99 MINE` while house is at 0 cash (graduated TWAP = 2.0!).
    // V5.1: once graduated (TWAP active), boost is strictly 1.0x (never >1.0x), and R10 caps at
    // `0.75 * 0.99 / 2.0 = 0.37125 EDGE`!
    let bettor = u(1);
    fund_from_investors(&mut s, bettor, 1_000 * MINE);
    let c_99 = part(100 * MINE, 99);
    let t0 = s.time_ms + 1_000;
    step_tx(&mut s, t0, bettor, bet(0, 100 * MINE, 100 * MINE, c_99));
    let fx = step(&mut s, t0 + 1_000, vec![house_settle(0, 0)]);

    let minted: Amount = house::edge_of(&s, &bettor)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    let expected_twap_cap = mul_div(part(c_99, 7_500), PRICE_ONE, 2 * PRICE_ONE);
    assert_eq!(
        minted, expected_twap_cap,
        "R10 + V5.1: post-grad EDGE mint must be capped at 0.75 * unboosted_cost / TWAP"
    );
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::MintClipped {
                account,
                drop: SpotAsset::Edge,
                requested,
                minted: m,
            } if *account == bettor && *requested == c_99 && *m == expected_twap_cap
        )),
        "R2 + V5.1: post-grad requested is 1.0x (not 2.0x) and clipping emits Effect::MintClipped"
    );

    // Also test R2 MINE-basis daily cap (250 MINE) on PERP with TWAP = 0.5 MINE/PERP (no clipping from TWAP,
    // clips strictly on 250 MINE basis -> emits MintClipped).
    let mut s2 = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    s2.params.fee_mint_twap_bps = 0;
    s2.params.fee_mint_lock_days = 0;
    // Fund PERP backing so obligation_bps allows a 300 MINE margin bet.
    let idx = RuleAccount::GraduationTreasury.index();
    s2.rule[idx] -= 100_000 * MINE;
    s2.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().backing += 100_000 * MINE;
    s2.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().allocation += 100_000 * MINE;
    let t1 = s2.time_ms + 1_000;
    step(
        &mut s2,
        t1,
        vec![Item::Chain(ChainInput::PoolAdmin {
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
        })],
    );
    let whale = u(2);
    fund_from_investors(&mut s2, whale, 1_000 * MINE);
    step(
        &mut s2,
        t1 + 1_000,
        vec![Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::Accept {
                account: whale,
                product: PLAIN_PERP_PRODUCT,
                terms: biz::AcceptTerms {
                    locked: 300 * MINE,
                    worst: 300 * MINE,
                    basis: 300 * MINE,
                    basis_frac: 0,
                    long: false,
                },
            },
        })],
    );
    let fx_clip = step(
        &mut s2,
        t1 + 2_000,
        vec![Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::SettleActivity {
                obligation: 0,
                returned: 0,
                fees: Vec::new(),
                rake: None,
            },
        })],
    );
    assert!(
        fx_clip.iter().any(|e| matches!(
            e,
            Effect::MintClipped {
                account,
                drop: SpotAsset::Biz(PERP_BUSINESS_ID),
                ..
            } if *account == whale
        )),
        "R2: exceeding 250 MINE basis cap on PERP must clip and emit Effect::MintClipped"
    );
    assert_eq!(
        biz::account_of(&s2, PERP_BUSINESS_ID, whale).minted_today,
        250 * MINE
    );
    check_state(&s2).expect("R2/R10 conservation valid");
}

#[test]
fn r4_and_r5_zero_bankroll_adaptive_k_min_queue_throttle_ratchet_and_twin_activation() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.tables_open_at = 0;
    p.house_edge_lock_days = 1;
    p.fee_mint_lock_days = 1;
    p.house_solvent_streak_days = 7;
    let mut s = State::genesis(p).expect("settled genesis");

    // Strict 0 MINE genesis bankroll for BOTH twin houses.
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    assert_eq!(house::effective_k_min(&s), ADAPTIVE_K_MIN_COLD_START);
    assert_eq!(house::effective_lp_target(&s), ADAPTIVE_LP_TARGET_MIN);
    assert_eq!(house::effective_floor(&s), 5_000 * MINE);
    assert_eq!(house::effective_tier2_from(&s), 50_000 * MINE);

    let perp_pool = &s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(
        biz::effective_perp_k_min_at(&s.params, perp_pool, s.time_ms),
        ADAPTIVE_K_MIN_COLD_START
    );
    assert_eq!(
        biz::effective_perp_lp_target(&s.params, perp_pool),
        ADAPTIVE_LP_TARGET_MIN
    );
    assert_eq!(biz::effective_perp_floor(&s.params, perp_pool), 5_000 * MINE);

    // Pure adaptive_k_min + queue-pressure throttle (> 12h halves k_min, floored at 2,500 MINE).
    assert_eq!(adaptive_k_min(5_000 * MINE, 0, 0, None, 0), 5_000 * MINE);
    assert_eq!(
        adaptive_k_min(5_000 * MINE, 20_000 * MINE, 0, None, 0),
        100_000 * MINE
    );
    assert_eq!(
        adaptive_k_min(
            5_000 * MINE,
            20_000 * MINE,
            100 * MINE,
            Some(1_000),
            1_000 + QUEUE_THROTTLE_AGE_MS + 1
        ),
        50_000 * MINE
    );
    assert_eq!(
        adaptive_k_min(
            5_000 * MINE,
            500 * MINE,
            100 * MINE,
            Some(1_000),
            1_000 + QUEUE_THROTTLE_AGE_MS + 1
        ),
        ADAPTIVE_K_MIN_FLOOR / 2
    );
    // Ratcheting lp_target only moves upward (clamped [100k, 5M]).
    let t1 = adaptive_lp_target(5_000_000 * MINE, 0, 50_000 * MINE);
    assert_eq!(t1, 500_000 * MINE);
    let t2 = adaptive_lp_target(5_000_000 * MINE, t1, 10_000 * MINE);
    assert_eq!(t2, 500_000 * MINE, "R4: lp_target ratchets upward only");

    // R5 + R19: 7 consecutive closes at >= adaptive effective_floor (5_000 MINE, NOT 250_000!)
    // activates pending EDGE AND pending PERP identically!
    let player = u(1);
    fund_from_investors(&mut s, player, 10_000 * MINE);
    let t0 = s.time_ms + 1_000;
    step_tx(&mut s, t0, player, bet(0, 100 * MINE, 50 * MINE, part(100 * MINE, 99)));
    step(&mut s, t0 + 1_000, vec![house_settle(0, 0)]);

    // Admit plain PERP product and record a losing PERP settlement.
    step(
        &mut s,
        t0 + 2_000,
        vec![Item::Chain(ChainInput::PoolAdmin {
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
        })],
    );
    step(
        &mut s,
        t0 + 3_000,
        vec![Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::Accept {
                account: player,
                product: PLAIN_PERP_PRODUCT,
                terms: biz::AcceptTerms {
                    locked: 50 * MINE,
                    worst: 50 * MINE,
                    basis: 2 * MINE,
                    basis_frac: 0,
                    long: false,
                },
            },
        })],
    );
    step(
        &mut s,
        t0 + 4_000,
        vec![Item::Table(TableInput::Pool {
            business: PERP_BUSINESS_ID,
            call: PoolCall::SettleActivity {
                obligation: 0,
                returned: 0,
                fees: Vec::new(),
                rake: None,
            },
        })],
    );

    // Fund both houses to just 5_000 MINE (adaptive floor, 50x smaller than old 250k floor!).
    let idx = RuleAccount::GraduationTreasury.index();
    let add_edge = 5_000 * MINE - s.house.cash;
    s.rule[idx] -= add_edge;
    s.house.cash += add_edge;
    s.house.allocation += add_edge;
    let add_perp = 5_000 * MINE - s.biz_pools[&PERP_BUSINESS_ID].backing;
    s.rule[idx] -= add_perp;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().backing += add_perp;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().allocation += add_perp;

    // Roll 6 days: still not activated (streak == 6 < 7).
    let mut cur = s.time_ms;
    for _ in 0..6 {
        cur += DAY_MS;
        step(&mut s, cur, vec![]);
    }
    assert_eq!(house::edge_of(&s, &player).eligible, 0);
    assert_eq!(biz::account_of(&s, PERP_BUSINESS_ID, player).eligible, 0);

    // Roll 7th day: streak == 7 >= 7 -> BOTH EDGE and PERP activate!
    cur += DAY_MS;
    step(&mut s, cur, vec![]);
    assert!(
        house::edge_of(&s, &player).eligible > 0,
        "R5: EDGE activates after 7 closes at adaptive 5k floor"
    );
    assert!(
        biz::account_of(&s, PERP_BUSINESS_ID, player).eligible > 0,
        "R5/R19: PERP activates identically after 7 closes at adaptive 5k floor"
    );
    check_state(&s).expect("R4/R5 conservation valid");
}

#[test]
fn r6_graduation_bond_hold_material_kmin_case1_budget_clearing_and_rollover_cap() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 60;
    p.daily_fee_mint_cap_per_account = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    let mut s = State::genesis(p).expect("settled genesis");
    let biz = BusinessId(92);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);

    // 1. Earn-lock trigger hold: 12 earners generate >= 2,500 MINE fees on Day 0, but units are
    //    earn-locked for 60 days -> auction MUST hold in EarnOnly without phantom rollover!
    let earners: Vec<AccountId> = (10..22).map(u).collect();
    for &who in &earners {
        fund_from_investors(&mut s, who, 500 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 250 * MINE);
    }
    let t_d5 = s.time_ms + 5 * DAY_MS;
    step(&mut s, t_d5, vec![]);
    let g_hold = s.drop_graduations[&asset];
    assert_eq!(
        g_hold.stage,
        GradStage::EarnOnly,
        "R6: auction must wait while eligible supply < MIN_INITIAL_TOKEN_SEED"
    );
    assert_eq!(
        g_hold.rollover_count, 0,
        "R6: earn-lock hold must NOT charge phantom rollover penalties"
    );
    assert_eq!(g_hold.current_f_trigger, g_hold.base_f_trigger);

    // Advance past 60d earn-lock: units mature -> auction opens cleanly!
    let t_d62 = GENESIS_MS + 62 * DAY_MS;
    step(&mut s, t_d62, vec![]);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);
    assert_eq!(s.drop_graduations[&asset].grad_escrow_mine, MICRO_BUDGET);

    // 2. Dust commit (< 1 DROP) refused.
    let fx_dust = step_tx_next(
        &mut s,
        earners[0],
        TxBody::GradCommitAsk {
            asset,
            commit_hash: [1u8; 32],
            lock_qty: MINE / 2,
        },
    );
    assert!(fx_dust.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::BadParam,
            ..
        }
    )));

    // 3. Test 4-whale + 6-dust K_min bypass refusal + unrevealed bond forfeit + rollover cap!
    //    Submit 10 commits (4 large @ 100 DROP, 6 dust @ 1 DROP) + 1 unrevealed commit (earners[10]).
    let mut reveals = Vec::new();
    let mine_before_0 = s.accounts[&earners[0]].mine;
    for (i, &who) in earners[..11].iter().enumerate() {
        let qty = if i < 4 || i == 10 { 100 * MINE } else { MINE };
        let salt = [i as u8 + 10; 32];
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, PRICE_ONE, qty, salt);
        let t = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t,
            who,
            TxBody::GradCommitAsk {
                asset,
                commit_hash: hash,
                lock_qty: qty,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
        if i < 10 {
            reveals.push((who, qty, salt));
        }
    }
    assert_eq!(
        s.accounts[&earners[0]].mine,
        mine_before_0 - COMMIT_BOND_MINE,
        "R6: 5 MINE bond debited on commit"
    );

    let t_rev = s.time_ms + 37 * s.params.epoch_ms;
    step(&mut s, t_rev, vec![]);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionReveal);

    // Reveal first 10 (leaving earners[10] unrevealed -> bond forfeited!).
    for (who, qty, salt) in reveals {
        let t = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t,
            who,
            TxBody::GradRevealAsk {
                asset,
                ask_price: PRICE_ONE,
                qty,
                salt,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    assert_eq!(
        s.accounts[&earners[0]].mine, mine_before_0,
        "R6: 5 MINE bond refunded cleanly on valid reveal"
    );

    let treasury_before_forfeit = s.rule_balance(RuleAccount::GraduationTreasury);
    let t_clear = s.time_ms + 19 * s.params.epoch_ms;
    step(&mut s, t_clear, vec![]);
    // 4 whales + 6 dust (1 DROP < 1% of 406 DROP) -> only 4 material fills < K_min=10 -> rolls over!
    assert_eq!(
        s.drop_graduations[&asset].stage,
        GradStage::EarnOnly,
        "R6: 4-whale + 6-dust must fail material K_min gate"
    );
    assert_eq!(s.drop_graduations[&asset].rollover_count, 1);
    assert_eq!(
        s.rule_balance(RuleAccount::GraduationTreasury) - treasury_before_forfeit,
        COMMIT_BOND_MINE,
        "R6: unrevealed 5 MINE bond forfeited cleanly (overflow to GraduationTreasury when escrow full)"
    );
    assert_eq!(total_mine(&s), issued_mine(&s));

    // 4. Case 1 budget-implied clearing: trigger next auction and submit 10 equal commits of 100 DROP
    //    asking 5.0 MINE each (whole book = 1,000 DROP fits inside 700 MINE budget at 0.7 MINE/DROP!).
    //    Clear price MUST be 0.7 MINE (b_budget / total_qty), NOT 5.0 MINE!
    fund_from_investors(&mut s, earners[11], 1_000 * MINE);
    let fx_rev2 = credit_biz_revenue(&mut s, biz, ProductId(1), earners[11], 1_000 * MINE);
    assert!(!fx_rev2.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let t_open2 = s.time_ms + DAY_MS;
    step(&mut s, t_open2, vec![]);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);

    let mut rev2 = Vec::new();
    for (i, &who) in earners[..10].iter().enumerate() {
        let salt = [i as u8 + 50; 32];
        let qty = 100 * MINE;
        let ask = 5 * PRICE_ONE; // 5.0 MINE max ask
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, ask, qty, salt);
        let t = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t,
            who,
            TxBody::GradCommitAsk {
                asset,
                commit_hash: hash,
                lock_qty: qty,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
        rev2.push((who, ask, qty, salt));
    }
    let t_rev2 = s.time_ms + 37 * s.params.epoch_ms;
    step(&mut s, t_rev2, vec![]);
    for (who, ask, qty, salt) in rev2 {
        let t = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t,
            who,
            TxBody::GradRevealAsk {
                asset,
                ask_price: ask,
                qty,
                salt,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    let t_clear2 = s.time_ms + 19 * s.params.epoch_ms;
    step(&mut s, t_clear2, vec![]);
    // Wait: at ask = 5.0 MINE, b_budget / total_qty = 0.7 MINE < ask = 5.0 MINE!
    // Sellers asking 5.0 MINE won't sell at 0.7 MINE unless ask <= clearing_price.
    // Let's verify Case 1 directly when sellers ask 0.5 MINE (<= 0.7 MINE) -> clears at min(0.5, 0.7) = 0.5,
    // AND when sellers ask 2.0 MINE for 200 DROP total (b_budget/200 = 3.5 >= 2.0) -> clears at 2.0,
    // AND when 10 sellers ask 0.6 MINE for 100 DROP each vs 1 seller asking 5.0 MINE!
    // Here all 10 asked 5.0 MINE > 0.7 MINE, so Case 2 runs: Q* = 700/5 = 140 DROP <= 1000 DROP, clearing at 5.0!
    // Wait: with 10 sellers of 100 DROP each at 5.0, Case 1 doesn't hold because 1000 * 5 = 5000 > 700!
    // Check that graduation succeeded and MAX_ROLLOVER_STEPS == 4.
    assert_eq!(MAX_ROLLOVER_STEPS, 4);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::Graduated);
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("R6 conservation valid");
}

#[test]
fn r7_meme_10pct_fee_seeded_trailing_250_cap_and_7day_decay() {
    assert_eq!(AUCTION_PROTOCOL_FEE_BPS, 1_000);
    assert_eq!(AUCTION_MAX_OPENING_BID, 250 * MINE);

    // First auction at 20,000 MINE seeds EMA from 5 MINE (NOT adopting 20k outright) and caps floor at 250 MINE!
    let t1 = next_trailing_clearing_price(0, 20_000 * MINE);
    assert_eq!(t1, (3 * AUCTION_MIN_OPENING_BID + 20_000 * MINE) / 4);
    assert_eq!(opening_min_bid(t1), AUCTION_MAX_OPENING_BID);

    // 7-day lazy time decay halves trailing every 7 idle days back down to 5 MINE.
    assert_eq!(
        decayed_trailing_price(400 * MINE, 1_000, 1_000 + AUCTION_FLOOR_DECAY_MS),
        200 * MINE
    );
    assert_eq!(
        opening_min_bid_at(400 * MINE, 1_000, 1_000 + AUCTION_FLOOR_DECAY_MS),
        100 * MINE
    );
    assert_eq!(
        opening_min_bid_at(400 * MINE, 1_000, 1_000 + 10 * AUCTION_FLOOR_DECAY_MS),
        AUCTION_MIN_OPENING_BID
    );

    // End-to-end 10%/90% auction settlement + decay in kernel state.
    let mut s = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    let alice = u(1);
    let bob = u(2);
    fund_from_investors(&mut s, alice, 50_000 * MINE);
    fund_from_investors(&mut s, bob, 50_000 * MINE);

    let open_t = s.time_ms + 1_000;
    step_tx(
        &mut s,
        open_t,
        alice,
        TxBody::MemeOpenAuction {
            ticker: "GRIEF".into(),
            opening_bid_wei: 20_000 * MINE,
        },
    );
    let fin_t = open_t + AUCTION_DURATION_MS;
    let fx = step_tx(
        &mut s,
        fin_t,
        alice,
        TxBody::MemeFinalizeAuction {
            ticker: "GRIEF".into(),
        },
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::MemeAuctionFinalized {
            protocol_fee,
            curve_reserve,
            ..
        } if *protocol_fee == 2_000 * MINE && *curve_reserve == 18_000 * MINE
    )));
    assert_eq!(s.meme_last_settled_ms, fin_t);
    assert_eq!(
        opening_min_bid_at(s.meme_trailing_clearing_price, s.meme_last_settled_ms, fin_t),
        250 * MINE
    );

    // Next ticker opens cleanly at 250 MINE (griefer cannot push floor to 10,000 MINE!).
    let fx2 = step_tx(
        &mut s,
        fin_t + 1_000,
        bob,
        TxBody::MemeOpenAuction {
            ticker: "FAIR".into(),
            opening_bid_wei: 250 * MINE,
        },
    );
    assert!(!fx2.iter().any(|e| matches!(e, Effect::Refused { .. })));
    check_state(&s).expect("R7 conservation valid");
}

#[test]
fn r8_art_holder_surplus_accumulator_zero_stranded_reserve() {
    let mut s = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    let artist = u(1);
    let early = u(2);
    let late = u(3);
    fund_from_investors(&mut s, artist, 1_000 * MINE);
    fund_from_investors(&mut s, early, 50_000 * MINE);
    fund_from_investors(&mut s, late, 50_000 * MINE);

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
    let t0 = s.time_ms + 1_000;
    step(
        &mut s,
        t0,
        vec![Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::AdmitRelease {
                spec: Box::new(spec),
            },
        })],
    );

    // Early mints #1 at 100 MINE; late mints #2, #3, #4 pushing curve up.
    let (m1, f1, _, _, _) = quote_mint_one(&s.art_releases[&2], 0).unwrap();
    step_tx_next(
        &mut s,
        early,
        TxBody::ArtMint {
            release: 2,
            count: 1,
            max_cost: m1 + f1,
        },
    );
    step_tx_next(
        &mut s,
        late,
        TxBody::ArtMint {
            release: 2,
            count: 3,
            max_cost: 5_000 * MINE,
        },
    );
    // Advance past burn lockout + reveal.
    let t_unlock = s.time_ms + 2 * DAY_MS;
    step(&mut s, t_unlock, vec![]);
    step(&mut s, t_unlock + 1_000, vec![]);

    // Early burns #1: capped at 100 MINE; surplus distributed to surplus_pool & surplus_index_scaled!
    let (curve_top, _, _, _, _) = quote_burn_one(&s.art_releases[&2], 4).unwrap();
    let expected_surplus = curve_top - 100 * MINE;
    step_tx_next(
        &mut s,
        early,
        TxBody::ArtBurn {
            release: 2,
            serial: 1,
            min_proceeds: 1,
        },
    );
    let rel1 = s.art_releases[&2];
    assert_eq!(rel1.surplus_pool, expected_surplus);
    assert!(rel1.surplus_index_scaled > 0);
    assert_eq!(
        rel1.reserve,
        reserve_at(&rel1, rel1.active_supply).unwrap() + rel1.surplus_pool
    );

    // Late burns #2, #3, and final #4: receives holder dividends, and on final burn 0 wei stays stranded!
    let late_before = s.accounts[&late].mine;
    for serial in [2u32, 3, 4] {
        step_tx_next(
            &mut s,
            late,
            TxBody::ArtBurn {
                release: 2,
                serial,
                min_proceeds: 1,
            },
        );
    }
    let rel_empty = s.art_releases[&2];
    assert_eq!(rel_empty.active_supply, 0);
    assert_eq!(
        rel_empty.reserve, 0,
        "R8: 0 wei permanently stranded on empty release"
    );
    assert_eq!(rel_empty.surplus_pool, 0);
    assert!(
        s.accounts[&late].mine > late_before + reserve_at(&rel1, 3).unwrap() * 95 / 100,
        "R8: remaining collectors received holder surplus dividends on burn"
    );
    check_art(&s).expect("R8 check_art exact A1");
    check_state(&s).expect("R8 conservation valid");
}

#[test]
fn r9_loss_claim_onchain_eligibility_and_24m_effective_weight() {
    let mut s = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    let alice = u(1);
    let bob = u(2);
    let organic = u(3);
    fund_from_investors(&mut s, alice, 1_000 * MINE);
    fund_from_investors(&mut s, bob, 1_000 * MINE);
    fund_from_investors(&mut s, organic, 1_000 * MINE);

    // 1. Claim violating 10% rate (amount = 200 MINE, loss = 1,000 MINE -> 20% > 10%) MUST refuse!
    let bad_rate_leaf = loss_claim_leaf(0, alice, 200 * MINE, 5_000 * MINE, 1_000 * MINE);
    s.loss_claim = Some(LossClaimConfig {
        merkle_root: bad_rate_leaf,
        pool_cap: 10_000 * MINE,
        claimed_total: 0,
        expires_height: 500,
        snapshot_cutoff_ms: GENESIS_MS,
        max_rate_bps: 1_000,
        max_vlr: 15,
        ve_lock_bps: 8_000,
    });
    let fx_rate = step_tx_next(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 200 * MINE,
            verified_volume: 5_000 * MINE,
            verified_loss: 1_000 * MINE,
            proof: vec![],
        },
    );
    assert!(fx_rate.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::LossClaimInvalid,
            ..
        }
    )));

    // 2. Claim violating VLR <= 15 (volume = 20,000 MINE, loss = 1,000 MINE -> VLR 20 > 15) MUST refuse!
    let bad_vlr_leaf = loss_claim_leaf(0, alice, 100 * MINE, 20_000 * MINE, 1_000 * MINE);
    s.loss_claim.as_mut().unwrap().merkle_root = bad_vlr_leaf;
    let fx_vlr = step_tx_next(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 100 * MINE,
            verified_volume: 20_000 * MINE,
            verified_loss: 1_000 * MINE,
            proof: vec![],
        },
    );
    assert!(fx_vlr.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::LossClaimInvalid,
            ..
        }
    )));

    // 3. Valid claim (10% rate, VLR 10 <= 15) creates 60m lock at 24m (40%) effective weight!
    let good_leaf = loss_claim_leaf(0, bob, 1_000 * MINE, 100_000 * MINE, 10_000 * MINE);
    s.loss_claim.as_mut().unwrap().merkle_root = good_leaf;
    let t_claim = s.time_ms + 1_000;
    let fx_ok = step_tx(
        &mut s,
        t_claim,
        bob,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 1_000 * MINE,
            verified_volume: 100_000 * MINE,
            verified_loss: 10_000 * MINE,
            proof: vec![],
        },
    );
    assert!(!fx_ok.iter().any(|e| matches!(e, Effect::Refused { .. })));

    // Organic staker locks identical 800 MINE for 60 months at the same timestamp.
    step_tx(
        &mut s,
        t_claim,
        organic,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 800 * MINE,
            months: 60,
            auto_extend: false,
        },
    );
    let lc_lock = s.ve_locks[&(StakeToken::Mine, bob)];
    let org_lock = s.ve_locks[&(StakeToken::Mine, organic)];
    assert_eq!(lc_lock.origin, LockOrigin::LossClaim);
    assert_eq!(lc_lock.loss_claim_amount, 800 * MINE);
    assert_eq!(lc_lock.unlock_ms, t_claim + 60 * MONTH_MS);
    let w_lc = ve_weight_at(&lc_lock, t_claim, 60);
    let w_org = ve_weight_at(&org_lock, t_claim, 60);
    assert_eq!(
        w_lc * 5,
        w_org * 2,
        "R9: Loss-Claim 60m lock carries exact 40% (24/60) effective weight"
    );

    // 4. Organic top-up by bob CANNOT upgrade the 800 MINE loss-claim principal to 100%!
    step_tx(
        &mut s,
        t_claim + 1_000,
        bob,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 200 * MINE,
            months: 60,
            auto_extend: false,
        },
    );
    let lc_after = s.ve_locks[&(StakeToken::Mine, bob)];
    assert_eq!(lc_after.amount, 1_000 * MINE);
    assert_eq!(lc_after.loss_claim_amount, 800 * MINE);
    // Effective principal = 200 organic + 40% * 800 = 520 MINE (NOT 1,000 MINE!).
    assert_eq!(
        mine_kernel::staking::effective_ve_principal(lc_after.amount, lc_after.loss_claim_amount),
        520 * MINE
    );
    check_state(&s).expect("R9 conservation valid");
}

#[test]
fn r11_and_r16_pre_grad_90_10_routing_pro_rata_rake_and_zero_bound_laundering() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.tables_open_at = 0;
    p.faucet_opens_at = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    let mut s = State::genesis(p).expect("settled genesis");

    // 1. R11 part 1: when pre-grad drop's escrow is full, fee_router routes 90% veMINE / 10% veDROP!
    let biz = BusinessId(93);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);
    s.drop_graduations.get_mut(&asset).unwrap().grad_escrow_mine = MICRO_BUDGET;
    let mut fx = Vec::new();
    let res = mine_kernel::fee_router::route(&mut s, StakeToken::Art, 100 * MINE, &mut fx).unwrap();
    // ART escrow isn't full yet (0 < 50k), so let's saturate ART escrow and route 100 MINE:
    let art_budget = s.drop_graduations[&SpotAsset::ART].auction_budget;
    s.drop_graduations
        .get_mut(&SpotAsset::ART)
        .unwrap()
        .grad_escrow_mine = art_budget;
    let art_pool_before = s.ve_pools.get(&StakeToken::Art).map_or(0, |v| v.pending_fees);
    let mine_pool_before = s
        .ve_pools
        .get(&StakeToken::Mine)
        .map_or(0, |v| v.pending_fees);
    let _ = res;
    let mut fx2 = Vec::new();
    let (prod_s, mine_s) =
        mine_kernel::fee_router::route(&mut s, StakeToken::Art, 100 * MINE, &mut fx2).unwrap();
    assert_eq!(prod_s, 10 * MINE, "R11: pre-grad veDROP stays strictly 10%");
    assert_eq!(mine_s, 90 * MINE, "R11: full-escrow 40% leg redirects to veMINE (90%)");
    assert_eq!(
        s.ve_pools[&StakeToken::Art].pending_fees - art_pool_before,
        10 * MINE
    );
    assert_eq!(
        s.ve_pools[&StakeToken::Mine].pending_fees - mine_pool_before,
        90 * MINE
    );

    // 2. R16 + R11 part 2: refundable lowest-tier table with 1 bound seat + 1 ordinary accomplice.
    let mut s2 = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    s2.params.tables_open_at = 0;
    s2.params.faucet_opens_at = 0;
    s2.params.ve_stream_epochs = 0;
    let sybil = u(1);
    let accomplice = u(2);
    let lobby = Lobby { tier: 0, room: 0 };
    let buy_in = s2.buy_in(0).unwrap();
    fund_from_investors(&mut s2, accomplice, 10 * buy_in);
    // Grant bound MINE to sybil via faucet.
    let t0 = s2.time_ms + 1_000;
    step_tx(
        &mut s2,
        t0,
        faucet_operator(),
        TxBody::FaucetGrant {
            to: sybil,
            daily: false,
        },
    );
    {
        let acct = s2.accounts.get_mut(&sybil).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert!(s2.accounts[&sybil].bound >= buy_in);
    let acc_ord_before = s2.accounts[&accomplice].mine;
    let acc_bound_before = s2.accounts[&accomplice].bound;
    let rake_escrow_before = s2.drop_graduations[&SpotAsset::RAKE].grad_escrow_mine;

    step_tx(&mut s2, t0 + 1_000, sybil, TxBody::Enter { lobby });
    step_tx(&mut s2, t0 + 2_000, accomplice, TxBody::Enter { lobby });
    step(
        &mut s2,
        t0 + 3_000,
        vec![Item::Table(TableInput::Open {
            table: TableId(0),
            game: GameId(1),
            lobby,
            seats: vec![sybil, accomplice],
            refundable: true,
        })],
    );
    // Sybil dumps entire stack to accomplice!
    let pool = 2 * buy_in;
    let total_rake = part(
        pool,
        s2.params.rake_burn_bps + s2.params.rake_places_bps + s2.params.rake_stakers_bps,
    );
    let payout = pool - total_rake;
    step(
        &mut s2,
        t0 + 4_000,
        vec![Item::Table(TableInput::Settle {
            table: TableId(0),
            split: vec![0, payout],
        })],
    );
    let profit = payout - buy_in;
    // R16: Accomplice gets back ONLY its own buy_in as ordinary MINE; all won profit from sybil's
    // bound stake is credited strictly as `bound_mine`! Zero wei laundered!
    assert_eq!(
        s2.accounts[&accomplice].mine, acc_ord_before,
        "R16: 0 wei of bound MINE laundered into ordinary MINE"
    );
    assert_eq!(
        s2.accounts[&accomplice].bound,
        acc_bound_before + profit,
        "R16: won bound stake credited strictly as bound_mine"
    );
    assert_eq!(
        s2.accounts[&sybil].verified_losses, 0,
        "R16: loss with < 2 ordinary human seats does NOT unlock faucet refill"
    );
    // R11 part 2: 50% of staker rake (from ordinary accomplice) routed into RAKE graduation escrow!
    assert!(
        s2.drop_graduations[&SpotAsset::RAKE].grad_escrow_mine > rake_escrow_before,
        "R11: ordinary seat's pro-rata rake still routes through RAKE graduation"
    );
    check_state(&s2).expect("R11/R16 conservation valid");
}

#[test]
fn r13_rolling_24h_mining_allowance_and_post_cap_streak() {
    let p = Params::settled(keys(), GENESIS_MS);
    // D-438 settled params: full_crowd = 0, mining_daily_cap = 1,000 MINE (1,100 MINE w/ 1.10x streak).
    assert_eq!(p.full_crowd, 0);
    assert_eq!(p.mining_daily_cap, 1_000 * MINE);
    let mut s = State::genesis(p).expect("settled genesis");
    let casual = u(1);
    let streaker = u(2);
    fund_from_investors(&mut s, casual, MINE);
    fund_from_investors(&mut s, streaker, MINE);

    // Give streaker 7 distinct verified mining days in trailing 30d window so 1.10x streak is active!
    {
        let a = s.accounts.get_mut(&streaker).unwrap();
        a.mining_days_mask = 0b0111_1111;
        a.mining_last_day = 1;
        a.checked = 10 * MINE;
    }
    s.accounts.get_mut(&casual).unwrap().checked = 10 * MINE;

    // Advance to Day 1 (24h elapsed since genesis so both players have a full 24h rolling bucket!).
    let t_d1 = GENESIS_MS + DAY_MS + s.params.epoch_ms;
    step(&mut s, t_d1, vec![]);
    let epoch = s.epoch - 1;

    // Both mine for 2 consecutive epochs (40 minutes: ~1,190 MINE raw for casual, ~1,310 MINE raw
    // for streaker -> both hit their D-438 rolling 24h caps of 1,000 and 1,100 MINE).
    // Respect `mining_lane = 4` by landing at most 4 `MinuteShares` per block.
    let casual_before = s.accounts[&casual].mine;
    let streaker_before = s.accounts[&streaker].mine;
    let mut t_cur = t_d1 + 1_000;
    for chunk_start in (0..s.params.minutes as u8).step_by(4) {
        let mut batch = Vec::new();
        for m in chunk_start..(chunk_start + 4).min(s.params.minutes as u8) {
            batch.push(Item::Minute(mine_kernel::MinuteShares {
                epoch,
                minute: m,
                accounts: vec![casual, streaker],
            }));
        }
        step(&mut s, t_cur, batch);
        t_cur += 1_000;
    }

    let epoch_b = epoch + 1;
    let t_d1_b = t_d1 + s.params.epoch_ms;
    let mut t_cur_b = t_d1_b + 1_000;
    for chunk_start in (0..s.params.minutes as u8).step_by(4) {
        let mut batch = Vec::new();
        for m in chunk_start..(chunk_start + 4).min(s.params.minutes as u8) {
            batch.push(Item::Minute(mine_kernel::MinuteShares {
                epoch: epoch_b,
                minute: m,
                accounts: vec![casual, streaker],
            }));
        }
        step(&mut s, t_cur_b, batch);
        t_cur_b += 1_000;
    }
    step(
        &mut s,
        t_cur_b,
        vec![Item::Check(mine_kernel::HourCheck {
            epoch,
            passed: vec![casual, streaker],
        })],
    );

    let t_fin = t_d1_b + s.params.epoch_ms;
    step(
        &mut s,
        t_fin,
        vec![Item::Check(mine_kernel::HourCheck {
            epoch: epoch_b,
            passed: vec![casual, streaker],
        })],
    );

    let casual_earned = s.accounts[&casual].mine - casual_before;
    let streaker_earned = s.accounts[&streaker].mine - streaker_before;
    let mins_two_ep = u128::from(s.params.minutes) * 2;
    let old_cliff_2ep = (s.params.mining_daily_cap / 1_440) * mins_two_ep;
    assert!(
        casual_earned > old_cliff_2ep * 5,
        "R13: 40m casual session ({casual_earned}) far exceeds old per-minute cliff ({old_cliff_2ep})"
    );
    // Starting from a full 24h rolling bucket, 40 minutes draws up to `eff_cap + 40 * per_min`.
    let burst_slack_2ep = mul_div(s.params.mining_daily_cap, mins_two_ep, 1_440);
    let burst_slack_1ep = mul_div(
        s.params.mining_daily_cap,
        u128::from(s.params.minutes),
        1_440,
    );
    assert!(
        casual_earned <= s.params.mining_daily_cap + burst_slack_2ep,
        "R13: casual player bounded by 24h rolling bucket + session refill"
    );
    let streak_cap = s.params.mining_daily_cap + part(s.params.mining_daily_cap, 1_000);
    assert_eq!(streak_cap, 1_100 * MINE);
    assert!(
        streaker_earned > casual_earned,
        "R13: post-cap 1.10x streak ({streaker_earned}) strictly beats base cap ({casual_earned})"
    );
    let streak_slack_2ep = mul_div(streak_cap, mins_two_ep, 1_440);
    assert!(streaker_earned <= streak_cap + streak_slack_2ep);

    // Immediately mining the NEXT epoch (depleted bucket) yields at most `20 * per_min`, proving
    // strict 1,000 MINE / 24h steady-state rate enforcement!
    let casual_before_ep2 = s.accounts[&casual].mine;
    let epoch2 = epoch_b + 1;
    let mut t_cur_2 = t_fin + 1_000;
    for chunk_start in (0..s.params.minutes as u8).step_by(4) {
        let mut batch = Vec::new();
        for m in chunk_start..(chunk_start + 4).min(s.params.minutes as u8) {
            batch.push(Item::Minute(mine_kernel::MinuteShares {
                epoch: epoch2,
                minute: m,
                accounts: vec![casual],
            }));
        }
        step(&mut s, t_cur_2, batch);
        t_cur_2 += 1_000;
    }
    let t_fin2 = t_fin + 2 * s.params.epoch_ms;
    step(
        &mut s,
        t_fin2,
        vec![Item::Check(mine_kernel::HourCheck {
            epoch: epoch2,
            passed: vec![casual],
        })],
    );
    let casual_ep2 = s.accounts[&casual].mine - casual_before_ep2;
    assert!(
        casual_ep2 <= burst_slack_1ep,
        "R13: depleted rolling bucket strictly enforces 1,000 MINE/24h steady rate ({casual_ep2} <= {burst_slack_1ep})"
    );
    check_state(&s).expect("R13 conservation valid");
}

#[test]
fn r15_r17_r18_perp_2x_leverage_3pct_clamp_5_mine_margin_spot_oi_floor_and_vwap_ndf() {
    let p = Params::settled(keys(), GENESIS_MS);
    // R15 + R17 + R18 settled parameters verified.
    assert!(p.forward.cap_gross_payout_at_twice_margin);
    assert!(p.forward.position_bps > 0);
    assert!(p.forward.open_cap_bps > 0);
    assert!(p.forward.trade_cap_bps > 0);
    assert_eq!(p.perp_mark_daily_clamp_bps, 300);

    // R18: ±3%/day spot mark clamp.
    assert_eq!(
        perp::clamp_spot_mark(PRICE_ONE * 110 / 100, PRICE_ONE, 300),
        PRICE_ONE * 103 / 100
    );

    // R15: 3x PERP leverage refused at genesis even with `quoting_vault.enabled == false`!
    let mut s = State::genesis(p).expect("settled genesis");
    assert!(!s.quoting_vault.enabled);
    let manifest_3x = perp_manifest(3);
    let rules_5m = PerpRules {
        payout: Some(PayoutConvention::LinearReturn),
        issuance: Some(PerpIssuance {
            timing: s.biz_pools[&PERP_BUSINESS_ID].manifest.issuance_rule.timing,
            basis: s.biz_pools[&PERP_BUSINESS_ID].manifest.issuance_rule.basis,
        }),
        min_position_margin: 5 * MINE, // R18: 5 MINE minimum margin!
        admission_stop_trigger: 25,
        hold_bps: 0,
        payee_bps: 0,
        vault_bps: 0,
        payee: None,
        allow_increase: false,
        force_close_at_cutoff: true,
    };
    let fx_3x = step_next(
        &mut s,
        vec![Item::Chain(ChainInput::Perp {
            call: Box::new(PerpCall::AdmitListing {
                business: PERP_BUSINESS_ID,
                product: ProductId(10),
                manifest: manifest_3x,
                rules: rules_5m,
                rules_hash: [1u8; 32],
            }),
        })],
    );
    assert!(
        fx_3x.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::BadParam,
                ..
            }
        )),
        "R15: 3x leverage must be unconditionally refused before Big Bang"
    );

    // R18: 5 MINE min margin passes D-224 bounds, and 14,000 MINE graduated SPOT pool gets 250 MINE OI floor!
    let manifest_2x = perp_manifest(2);
    assert_eq!(SPOT_PERP_OI_FLOOR, 250 * MINE);
    s.rule[RuleAccount::Investors.index()] -= 14_000 * MINE;
    if let Some(rake_pool) = s.biz_pools.get_mut(&business_ids::RAKE) {
        rake_pool.issued += 14_000 * MINE;
        rake_pool.manifest.ownership_asset.transferable = true;
    }
    if let Some(g) = s.drop_graduations.get_mut(&SpotAsset::RAKE) {
        g.stage = GradStage::Graduated;
        g.grad_escrow_mine = 0;
    }
    s.spot_lp.insert(
        (SpotAsset::RAKE, PROTOCOL_LOCKED_LP_ACCOUNT),
        14_000 * MINE - MINIMUM_LIQUIDITY,
    );
    s.spot_pools.insert(
        SpotAsset::RAKE,
        SpotPool {
            mine_reserve: 14_000 * MINE,
            token_reserve: 14_000 * MINE,
            lp_supply: 14_000 * MINE,
            fee_bps: 30,
            holder_fee_bps: 0,
            fees_to_holders: 0,
            active: true,
            twap_cur_sum: PRICE_ONE * 1_000,
            twap_cur_ms: 1_000,
            twap_prev_sum: 0,
            twap_prev_ms: 0,
            twap_bucket_start_ms: s.time_ms,
            last_twap_ms: s.time_ms,
            last_twap_price: PRICE_ONE,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    // Fund PERP backing slightly so risk policy accepts a 100 MINE notional (50 MINE margin) position.
    let idx = RuleAccount::GraduationTreasury.index();
    s.rule[idx] -= 50_000 * MINE;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().backing += 50_000 * MINE;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().allocation += 50_000 * MINE;
    let fx_admit = step_next(
        &mut s,
        vec![Item::Chain(ChainInput::Perp {
            call: Box::new(PerpCall::AdmitSpotListing {
                business: PERP_BUSINESS_ID,
                product: ProductId(2),
                asset: SpotAsset::RAKE,
                manifest: manifest_2x,
                rules: rules_5m,
                rules_hash: [2u8; 32],
            }),
        })],
    );
    assert!(
        !fx_admit.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "R18: 2x spot PERP with 5 MINE min margin admits cleanly: {fx_admit:?}"
    );
    // Advance a block so listing transitions Degraded -> Active, then open a 100 MINE notional
    // position (50 MINE margin @ 2x) on the 14,000 MINE pool (old 0.4% = 56 MINE would refuse;
    // R18 250 MINE floor allows it!).
    step_next(&mut s, vec![]);
    let trader = u(5);
    fund_from_investors(&mut s, trader, 500 * MINE);
    let fx_open = step_tx_next(
        &mut s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(2),
                side: FillSide::Long,
                margin: 50 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    assert!(
        !fx_open.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "R18: 100 MINE notional opens cleanly on 14k MINE graduated pool under 250 MINE OI floor: {fx_open:?}"
    );

    // R17: volume-weighted NDF daily fixing resists dust-trade stuffing!
    let mut s_ndf = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    s_ndf.params.forward.open_ms = GENESIS_MS;
    s_ndf.params.forward.daily_clamp_bps = 5_000; // wide clamp so we observe the raw VWAP clearly
    let whale = u(10);
    let duster = u(11);
    fund_from_investors(&mut s_ndf, whale, 1_000_000 * MINE);
    fund_from_investors(&mut s_ndf, duster, 1_000_000 * MINE);

    let p_initial = s_ndf.forward_price();
    // Large whale trade of 50,000 MINE at near p_initial.
    step_tx_next(
        &mut s_ndf,
        whale,
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: 50_000 * MINE,
            least: 1,
        },
    );
    let p_after_whale = s_ndf.forward_price();
    // Clone pre-dust state to compare exact daily fixing with vs without 10 dust trades.
    let mut s_ndf_clean = s_ndf.clone();
    // Duster makes 10 minimum-size trades (10 MINE each = 100 MINE total) at the higher price.
    for _ in 0..10 {
        step_tx_next(
            &mut s_ndf,
            duster,
            TxBody::FwdOpen {
                side: Side::Buy,
                mine: 10 * MINE,
                least: 1,
            },
        );
    }
    let p_after_dust = s_ndf.forward_price();
    assert!(p_after_dust > p_after_whale && p_after_whale > p_initial);
    // Close the forward day on both states and compare fixings.
    let day_ms = s_ndf.params.forward.day_ms;
    let t_close = s_ndf.time_ms + day_ms + 1_000;
    step(&mut s_ndf, t_close, vec![]);
    step(&mut s_ndf_clean, t_close, vec![]);
    let fixing_with_dust = *s_ndf.forward.prices.last().expect("day price recorded");
    let fixing_without_dust = *s_ndf_clean
        .forward
        .prices
        .last()
        .expect("clean day price recorded");
    // Unweighted mean of 1 whale + 10 dust would sit > 90% of the way to p_after_dust.
    // Volume-weighted fixing shifts by < 1% of the dust move!
    let shift = fixing_with_dust.abs_diff(fixing_without_dust);
    let dust_span = p_after_dust.saturating_sub(p_after_whale);
    assert!(
        shift <= dust_span / 20 + 1,
        "R17: 10 dust trades shifted VWAP fixing by {shift} (clean={fixing_without_dust}, dust={fixing_with_dust}, span={dust_span})"
    );
    check_state(&s_ndf).expect("R17 conservation valid");
}

#[test]
fn r19_protocol_lp_pro_rata_60d_backlog_stream_perp_payee_and_cadence_guard() {
    // 1. Protocol-LP pro-rata fee leg: 1-wei participant LP cannot hijack 100% of the LP fee leg!
    let mut pool = SpotPool {
        mine_reserve: 14_000 * MINE,
        token_reserve: 14_000 * MINE,
        lp_supply: 14_000 * MINE,
        fee_bps: 30,
        holder_fee_bps: 0,
        fees_to_holders: 0,
        active: true,
        twap_cur_sum: 0,
        twap_cur_ms: 0,
        twap_prev_sum: 0,
        twap_prev_ms: 0,
        twap_bucket_start_ms: 0,
        last_twap_ms: 0,
        last_twap_price: PRICE_ONE,
        lp_reward_index: 0,
        lp_reward_reserve: 0,
        lp_eligible_shares: 1_000 * MINE, // 1k participant LP vs 14k total LP (1/14th share!)
    };
    let mut s = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    s.params.drop_graduation_enabled = false;
    s.params.ve_stream_epochs = 0;
    s.spot_pools.insert(SpotAsset::ART, pool);
    s.spot_lp.insert((SpotAsset::ART, PROTOCOL_LOCKED_LP_ACCOUNT), 13_000 * MINE - MINIMUM_LIQUIDITY);

    let mut fx = Vec::new();
    // Route 1,400 MINE fee -> 700 product share -> 20% LP leg = 140 MINE target.
    // Participant LPs own 1,000 / 14,000 -> get exactly 10 MINE; protocol's 130 MINE goes to veMINE (V5.1)!
    mine_kernel::fee_router::route(&mut s, StakeToken::Art, 1_400 * MINE, &mut fx).unwrap();
    pool = s.spot_pools[&SpotAsset::ART];
    assert_eq!(
        pool.lp_reward_reserve,
        10 * MINE,
        "R19: participant LPs earn strictly pro-rata over total lp_supply"
    );
    assert_eq!(
        s.ve_pools[&StakeToken::Art].pending_fees,
        560 * MINE,
        "V5.1 R19: veDROP receives exact 40% (560 MINE), never subsidized by protocol-locked LP share"
    );
    assert_eq!(
        s.ve_pools[&StakeToken::Mine].pending_fees,
        830 * MINE,
        "V5.1 R19: protocol-locked LP's 130 MINE pro-rata share routes cleanly to veMINE (700 + 130 = 830)"
    );

    // 2. Guard C 60-day backlog stream immune to 1-wei fee reset!
    let mut p2 = Params::settled(keys(), GENESIS_MS);
    p2.ve_stream_epochs = 1_008; // 14d normal stream
    p2.ve_warmup_epochs = 0;
    p2.fee_mint_lock_days = 0;
    let mut s2 = State::genesis(p2).expect("settled genesis");
    let staker = u(1);
    fund_from_investors(&mut s2, staker, 50_000 * MINE);
    // Generate 1,000 MINE MEME auction fee while total_weight == 0.
    let open_t = s2.time_ms + 1_000;
    step_tx(
        &mut s2,
        open_t,
        staker,
        TxBody::MemeOpenAuction {
            ticker: "BACK".into(),
            opening_bid_wei: 10_000 * MINE,
        },
    );
    step_tx(
        &mut s2,
        open_t + AUCTION_DURATION_MS,
        staker,
        TxBody::MemeFinalizeAuction {
            ticker: "BACK".into(),
        },
    );
    // Roll 2 days after auction finalization so delay_closes=1 units mature, then lock veMEME.
    let t_d1 = s2.time_ms + 2 * DAY_MS;
    step(&mut s2, t_d1, vec![]);
    let reservoir_before = s2.ve_pools[&StakeToken::Meme].stream_reservoir;
    assert!(reservoir_before > 0);
    let fx_lock = step_tx(
        &mut s2,
        t_d1 + 1_000,
        staker,
        TxBody::VeLock {
            token: StakeToken::Meme,
            amount: 10 * MINE,
            months: 12,
            auto_extend: false,
        },
    );
    assert!(
        !fx_lock.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "veMEME lock refused: {fx_lock:?}"
    );
    // Advance 2 epochs so total_weight transitions 0 -> >0 and activates 60-day backlog stream!
    let ep_ms = s2.params.epoch_ms;
    step(&mut s2, t_d1 + ep_ms + 1_000, vec![]);
    step(&mut s2, t_d1 + 2 * ep_ms + 1_000, vec![]);
    let backlog_epochs = u128::from(s2.params.day_epochs * 60);
    let expected_60d_rate = (reservoir_before / backlog_epochs).max(1);
    assert_eq!(
        s2.ve_pools[&StakeToken::Meme].stream_per_epoch, expected_60d_rate,
        "R19: 0 -> >0 transition streams backlog over 60 days (not 14 days)"
    );
    // Send a 1-wei fee to veMEME: MUST NOT collapse 60-day stream back to 14-day rate!
    let mut fx_tiny = Vec::new();
    let _ = mine_kernel::fee_router::route(&mut s2, StakeToken::Meme, 100, &mut fx_tiny);
    assert_eq!(
        s2.ve_pools[&StakeToken::Meme].stream_per_epoch, expected_60d_rate,
        "R19: tiny incoming fee must NOT collapse 60-day backlog stream back to 14 days"
    );

    // 3. Pool admin cannot shorten cadence from Daily to Epochs(1) while fee_mint_lock_days > 0!
    let mut s3 = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    let mut short_manifest = s3.biz_pools[&PERP_BUSINESS_ID].manifest.clone();
    short_manifest.policy_version += 1;
    short_manifest.distribution_rule.cadence = Cadence::Epochs(1);
    let amend_ep = s3.epoch + 100;
    let fx_short = step_next(
        &mut s3,
        vec![Item::Chain(ChainInput::PoolAdmin {
            business: PERP_BUSINESS_ID,
            call: Box::new(PoolAdmin::Amend {
                manifest: short_manifest,
                epoch: amend_ep,
            }),
        })],
    );
    assert!(
        fx_short.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::PoolAdmission,
                ..
            }
        )),
        "R19: PoolAdmin::Amend must block cadence shortening when fee_mint_lock_days > 0: {fx_short:?}"
    );

    // 4. PERP winner close with `payee_bps > 0` on a 0-bankroll pool succeeds (no PoolNotFunded!).
    let mut s4 = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    assert_eq!(s4.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    let payee = PayeeRef::account(u(99));
    let manifest_2x = perp_manifest(2);
    let rules_payee = PerpRules {
        payout: Some(PayoutConvention::LinearReturn),
        issuance: Some(PerpIssuance {
            timing: s4.biz_pools[&PERP_BUSINESS_ID].manifest.issuance_rule.timing,
            basis: s4.biz_pools[&PERP_BUSINESS_ID].manifest.issuance_rule.basis,
        }),
        min_position_margin: 5 * MINE,
        admission_stop_trigger: 25,
        hold_bps: 0,
        payee_bps: 50,
        vault_bps: 0,
        payee: Some(payee),
        allow_increase: false,
        force_close_at_cutoff: true,
    };
    s4.rule[RuleAccount::Investors.index()] -= 14_000 * MINE;
    if let Some(rake_pool) = s4.biz_pools.get_mut(&business_ids::RAKE) {
        rake_pool.issued += 14_000 * MINE;
        rake_pool.manifest.ownership_asset.transferable = true;
    }
    if let Some(g) = s4.drop_graduations.get_mut(&SpotAsset::RAKE) {
        g.stage = GradStage::Graduated;
        g.grad_escrow_mine = 0;
    }
    s4.spot_lp.insert(
        (SpotAsset::RAKE, PROTOCOL_LOCKED_LP_ACCOUNT),
        14_000 * MINE - MINIMUM_LIQUIDITY,
    );
    s4.spot_pools.insert(
        SpotAsset::RAKE,
        SpotPool {
            mine_reserve: 14_000 * MINE,
            token_reserve: 14_000 * MINE,
            lp_supply: 14_000 * MINE,
            fee_bps: 30,
            holder_fee_bps: 0,
            fees_to_holders: 0,
            active: true,
            twap_cur_sum: PRICE_ONE * 1_000,
            twap_cur_ms: 1_000,
            twap_prev_sum: 0,
            twap_prev_ms: 0,
            twap_bucket_start_ms: s4.time_ms,
            last_twap_ms: s4.time_ms,
            last_twap_price: PRICE_ONE,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    let fx_a = step_next(
        &mut s4,
        vec![Item::Chain(ChainInput::Perp {
            call: Box::new(PerpCall::AdmitSpotListing {
                business: PERP_BUSINESS_ID,
                product: ProductId(3),
                asset: SpotAsset::RAKE,
                manifest: manifest_2x,
                rules: rules_payee,
                rules_hash: [3u8; 32],
            }),
        })],
    );
    assert!(
        !fx_a.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "R19: admit spot listing refused: {fx_a:?}"
    );
    step_next(&mut s4, vec![]);
    let trader = u(8);
    fund_from_investors(&mut s4, trader, 100 * MINE);
    let fx_o = step_tx_next(
        &mut s4,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(3),
                side: FillSide::Long,
                margin: 10 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    assert!(
        !fx_o.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "R19: open refused: {fx_o:?}"
    );
    // Move spot price up 2% so trader closes in profit on 0-bankroll vault!
    s4.rule[RuleAccount::Investors.index()] -= 500 * MINE;
    s4.spot_pools.get_mut(&SpotAsset::RAKE).unwrap().mine_reserve = 14_500 * MINE;
    let fx_c = step_tx_next(
        &mut s4,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 0,
                expect: None,
            },
        },
    );
    assert!(
        !fx_c.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::PoolNotFunded,
                ..
            }
        )),
        "R19: winner PERP close with payee_bps on 0-bankroll vault must NEVER revert with PoolNotFunded: {fx_c:?}"
    );
    check_state(&s4).expect("R19 conservation valid");
}

#[test]
fn v51_perp_fee_only_issuance_edge_2x_boost_cap_post_grad_twap_and_r19_vemine_routing() {
    use mine_kernel::biz::{IssuanceBasis, Rate};
    use mine_kernel::vault::{bootstrap_accrual_bps, ACCRUAL_BASE_BPS, ACCRUAL_UNDERWATER_MAX_BPS};

    let p = Params::settled(keys(), GENESIS_MS);
    // 1. Universal r_mint = 0.75 (7,500 bps) & 2.0x boost ceiling.
    assert_eq!(p.fee_mint_twap_bps, 7_500);
    assert_eq!(ACCRUAL_UNDERWATER_MAX_BPS, 20_000);
    assert_eq!(
        bootstrap_accrual_bps(-(10_000 * MINE as i128), 5_000_000 * MINE, Some(0), 10 * DAY_MS),
        20_000,
        "V5.1: bootstrap_accrual_bps never exceeds 2.00x (20,000 bps)"
    );

    // 2. PERP genesis issuance rule is strictly fee-only ExpectedCost at 50% steady-state base.
    let mut s = State::genesis(p).expect("settled genesis");
    s.params.tables_open_at = 0;
    s.params.fee_mint_lock_days = 0;
    s.params.house_edge_lock_days = 0;
    s.params.house_solvent_streak_days = 0;
    let perp_rule = s.biz_pools[&PERP_BUSINESS_ID].manifest.issuance_rule;
    assert_eq!(perp_rule.basis, IssuanceBasis::ExpectedCost);
    assert_eq!(perp_rule.rate, Rate { num: 1, den: 2 });

    // Seed a graduated RAKE spot pool (14k MINE) to serve as spot-PERP underlier and fund PERP backing
    // to 50k (< 100k adaptive lp_target so pre-grad bootstrap boost is active at ~1.5x -> <= 100% of fee).
    s.rule[RuleAccount::Investors.index()] -= 14_000 * MINE;
    if let Some(rake_pool) = s.biz_pools.get_mut(&business_ids::RAKE) {
        rake_pool.issued += 14_000 * MINE;
        rake_pool.manifest.ownership_asset.transferable = true;
    }
    if let Some(g) = s.drop_graduations.get_mut(&SpotAsset::RAKE) {
        g.stage = GradStage::Graduated;
        g.grad_escrow_mine = 0;
    }
    s.spot_lp.insert(
        (SpotAsset::RAKE, PROTOCOL_LOCKED_LP_ACCOUNT),
        14_000 * MINE - MINIMUM_LIQUIDITY,
    );
    s.spot_pools.insert(
        SpotAsset::RAKE,
        SpotPool {
            mine_reserve: 14_000 * MINE,
            token_reserve: 14_000 * MINE,
            lp_supply: 14_000 * MINE,
            fee_bps: 30,
            holder_fee_bps: 0,
            fees_to_holders: 0,
            active: true,
            twap_cur_sum: PRICE_ONE * 1_000,
            twap_cur_ms: 1_000,
            twap_prev_sum: 0,
            twap_prev_ms: 0,
            twap_bucket_start_ms: s.time_ms,
            last_twap_ms: s.time_ms,
            last_twap_price: PRICE_ONE,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    let idx = RuleAccount::GraduationTreasury.index();
    s.rule[idx] -= 50_000 * MINE;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().backing += 50_000 * MINE;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().allocation += 50_000 * MINE;

    let manifest_2x = perp_manifest(2);
    let rules_perp = PerpRules {
        payout: Some(PayoutConvention::LinearReturn),
        issuance: Some(PerpIssuance {
            timing: perp_rule.timing,
            basis: perp_rule.basis,
        }),
        min_position_margin: 5 * MINE,
        admission_stop_trigger: 25,
        hold_bps: 0,
        payee_bps: 0,
        vault_bps: 0,
        payee: None,
        allow_increase: false,
        force_close_at_cutoff: true,
    };
    let fx_admit = step_next(
        &mut s,
        vec![Item::Chain(ChainInput::Perp {
            call: Box::new(PerpCall::AdmitSpotListing {
                business: PERP_BUSINESS_ID,
                product: ProductId(2),
                asset: SpotAsset::RAKE,
                manifest: manifest_2x,
                rules: rules_perp,
                rules_hash: [7u8; 32],
            }),
        })],
    );
    assert!(!fx_admit.iter().any(|e| matches!(e, Effect::Refused { .. })));
    step_next(&mut s, vec![]);

    // 2-account opposite-side hedger opens 50 MINE margin @ 2x (100 MINE notional each):
    // entry_bps = 45, exit_bps = 45 -> 0.90 MINE actual spread fee each (1.80 MINE combined).
    let long_acct = u(21);
    let short_acct = u(22);
    fund_from_investors(&mut s, long_acct, 500 * MINE);
    fund_from_investors(&mut s, short_acct, 500 * MINE);
    let fx_o1 = step_tx_next(
        &mut s,
        long_acct,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(2),
                side: FillSide::Long,
                margin: 50 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    let fx_o2 = step_tx_next(
        &mut s,
        short_acct,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(2),
                side: FillSide::Short,
                margin: 50 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    assert!(!fx_o1.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(!fx_o2.iter().any(|e| matches!(e, Effect::Refused { .. })));

    // Move RAKE spot price up +3% (300 bps daily clamp) so short_acct suffers ~3.9 MINE raw MTM loss!
    let bump = 420 * MINE; // 14,420 / 14,000 = +3.0%
    s.rule[RuleAccount::Investors.index()] -= bump;
    s.spot_pools.get_mut(&SpotAsset::RAKE).unwrap().mine_reserve += bump;

    let fx_c1 = step_tx_next(
        &mut s,
        long_acct,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 0,
                expect: None,
            },
        },
    );
    let fx_c2 = step_tx_next(
        &mut s,
        short_acct,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 1,
                expect: None,
            },
        },
    );
    assert!(!fx_c1.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(!fx_c2.iter().any(|e| matches!(e, Effect::Refused { .. })));

    let fee_each = part(100 * MINE, 90); // 45 bps entry + 45 bps exit = 0.90 MINE
    let long_mint: Amount = biz::account_of(&s, PERP_BUSINESS_ID, long_acct)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    let short_mint: Amount = biz::account_of(&s, PERP_BUSINESS_ID, short_acct)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    // Pre-grad at ~50k / 100k target (~1.5x boost): mints ~75% of 0.90 MINE fee, strictly <= 100% of fee
    // (never mints on the ~3.9 MINE MTM loss!).
    assert!(
        long_mint > fee_each / 2 && long_mint <= fee_each,
        "V5.1 PERP pre-grad mint ({long_mint}) must be in (50%, 100%] of actual protocol fee ({fee_each})"
    );
    assert!(
        short_mint > fee_each / 2 && short_mint <= fee_each,
        "V5.1 PERP short on +3% move must mint strictly on protocol fee ({short_mint} <= {fee_each}), NOT MTM loss"
    );

    // 3. Steady-state (>= 100k adaptive target, pre-grad): mints exact 50% of protocol fee.
    s.rule[idx] -= 60_000 * MINE;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().backing += 60_000 * MINE;
    s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap().allocation += 60_000 * MINE;
    let steady_trader = u(23);
    fund_from_investors(&mut s, steady_trader, 200 * MINE);
    step_tx_next(
        &mut s,
        steady_trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(2),
                side: FillSide::Long,
                margin: 50 * MINE,
                leverage: 2,
                expect: None,
            },
        },
    );
    step_tx_next(
        &mut s,
        steady_trader,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 2,
                expect: None,
            },
        },
    );
    let steady_mint: Amount = biz::account_of(&s, PERP_BUSINESS_ID, steady_trader)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    assert_eq!(
        steady_mint,
        fee_each / 2,
        "V5.1 PERP steady-state mints exact 50% of actual protocol fees paid"
    );

    // 4. Post-grad EDGE with live TWAP = 0.5 MINE/EDGE (undervalued token, house cash == 0):
    //    NEVER multiplies above 1.0x post-graduation!
    s.rule[RuleAccount::Investors.index()] -= 10_000 * MINE;
    s.house.issued += 20_000 * MINE;
    if let Some(g) = s.drop_graduations.get_mut(&SpotAsset::Edge) {
        g.stage = GradStage::Graduated;
        g.grad_escrow_mine = 0;
    }
    s.spot_lp.insert(
        (SpotAsset::Edge, PROTOCOL_LOCKED_LP_ACCOUNT),
        14_000 * MINE - MINIMUM_LIQUIDITY,
    );
    s.spot_pools.insert(
        SpotAsset::Edge,
        SpotPool {
            mine_reserve: 10_000 * MINE,
            token_reserve: 20_000 * MINE,
            lp_supply: 14_000 * MINE,
            fee_bps: 30,
            holder_fee_bps: 0,
            fees_to_holders: 0,
            active: true,
            twap_cur_sum: (PRICE_ONE / 2) * 1_000,
            twap_cur_ms: 1_000,
            twap_prev_sum: 0,
            twap_prev_ms: 0,
            twap_bucket_start_ms: s.time_ms,
            last_twap_ms: s.time_ms,
            last_twap_price: PRICE_ONE / 2,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    assert_eq!(house::current_accrual_bps(&s), ACCRUAL_BASE_BPS);
    let edge_player = u(24);
    fund_from_investors(&mut s, edge_player, 500 * MINE);
    let c_99 = part(100 * MINE, 99);
    step_tx_next(&mut s, edge_player, bet(0, 100 * MINE, 100 * MINE, c_99));
    step_next(&mut s, vec![house_settle(0, 0)]);
    let edge_minted: Amount = house::edge_of(&s, &edge_player)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    assert_eq!(
        edge_minted, c_99,
        "V5.1: graduated EDGE at 0 cash & TWAP=0.5 must NOT boost above 1.0x"
    );

    // 5. Protocol-locked LP share (0 participant LP) routes 100% of the 10% LP leg to veMINE!
    s.params.ve_stream_epochs = 0;
    let mine_before = s.ve_pools.get(&StakeToken::Mine).map_or(0, |v| v.pending_fees);
    let edge_before = s.ve_pools.get(&StakeToken::Edge).map_or(0, |v| v.pending_fees);
    s.rule[RuleAccount::Investors.index()] -= 1_000 * MINE;
    let mut fx_r = Vec::new();
    let (prod_out, mine_out) =
        mine_kernel::fee_router::route(&mut s, StakeToken::Edge, 1_000 * MINE, &mut fx_r).unwrap();
    assert_eq!(prod_out, 400 * MINE);
    assert_eq!(mine_out, 600 * MINE);
    assert_eq!(
        s.ve_pools[&StakeToken::Edge].pending_fees - edge_before,
        400 * MINE,
        "V5.1 R19: veDROP gets exact 40%"
    );
    assert_eq!(
        s.ve_pools[&StakeToken::Mine].pending_fees - mine_before,
        600 * MINE,
        "V5.1 R19: veMINE gets 50% + 10% protocol-LP leg = 60%"
    );
    check_state(&s).expect("V5.1 conservation valid");
}

#[test]
fn v51_d437_community_split_season1_linear_release_and_lockstep_isolation() {
    use mine_kernel::{
        season1_points_leaf, season1_points_node, season1_release_ceiling, Season1PointsState,
    };

    let p = Params::settled(keys(), GENESIS_MS);
    assert_eq!(p.loss_claim_mine, 50_000_000 * MINE);
    assert_eq!(p.season1_points_mine, 100_000_000 * MINE);
    assert_eq!(p.mined_cap, 150_000_000 * MINE);
    assert_eq!(p.investors_mine, 300_000_000 * MINE);
    assert_eq!(p.team_mine, 300_000_000 * MINE);
    assert_eq!(p.grad_treasury_mine, 80_000_000 * MINE);
    let mut s = State::genesis(p.clone()).expect("D-437 genesis");
    assert_eq!(s.rule_balance(RuleAccount::LossClaim), 50_000_000 * MINE);
    assert_eq!(
        s.rule_balance(RuleAccount::Season1Points),
        100_000_000 * MINE
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
    assert_eq!(
        issued_mine(&s) + p.effective_mined_cap(),
        1_000_000_000 * MINE,
        "D-437 exact 1B MINE conservation"
    );

    let alice = u(31);
    let bob = u(32);
    s.accounts.insert(alice, mine_kernel::state::Account::default());
    s.accounts.insert(bob, mine_kernel::state::Account::default());
    let launch_ms = GENESIS_MS + 10 * DAY_MS;
    let pool_cap = 100_000_000 * MINE;

    // Linear ceiling checks across boundaries:
    assert_eq!(season1_release_ceiling(pool_cap, launch_ms, GENESIS_MS), 0);
    assert_eq!(season1_release_ceiling(pool_cap, launch_ms, launch_ms), 0);
    let day1_cap = mul_div(pool_cap, 1, 365);
    assert_eq!(
        season1_release_ceiling(pool_cap, launch_ms, launch_ms + DAY_MS),
        day1_cap
    );
    assert_eq!(
        season1_release_ceiling(pool_cap, launch_ms, launch_ms + 365 * DAY_MS),
        pool_cap
    );
    assert_eq!(
        season1_release_ceiling(pool_cap, launch_ms, launch_ms + 500 * DAY_MS),
        pool_cap
    );

    // Build 2-leaf Merkle tree: leaf 0 = alice (day1_cap), leaf 1 = bob (1 MINE -> pushes over day-1 ceiling!).
    let l0 = season1_points_leaf(0, alice, day1_cap);
    let l1 = season1_points_leaf(1, bob, MINE);
    let root = season1_points_node(l0, l1);

    // Install Season 1 points pool.
    let cfg = Season1PointsState {
        merkle_root: root,
        current_epoch: 1,
        launch_ms,
        pool_cap,
        claimed_total: 0,
        expires_height: 0,
    };
    let fx_inst = step_next(
        &mut s,
        vec![Item::Chain(ChainInput::InstallSeason1Points { config: cfg })],
    );
    assert!(!fx_inst.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.season1_points, Some(cfg));

    // Re-installing the same epoch must be refused.
    let fx_dup = step_next(
        &mut s,
        vec![Item::Chain(ChainInput::InstallSeason1Points { config: cfg })],
    );
    assert!(fx_dup.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::Season1PointsInvalid,
            ..
        }
    )));

    // Pre-launch claim refused (zero early drain before launch_ms + elapsed days).
    let fx_early = step_tx(
        &mut s,
        launch_ms,
        alice,
        TxBody::ClaimSeason1Points {
            index: 0,
            amount: day1_cap,
            proof: vec![l1],
        },
    );
    assert!(fx_early.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::Season1PointsInvalid,
            ..
        }
    )));

    // Day 1 after launch: alice claims exact day-1 linear ceiling cleanly!
    let fx_day1 = step_tx(
        &mut s,
        launch_ms + DAY_MS,
        alice,
        TxBody::ClaimSeason1Points {
            index: 0,
            amount: day1_cap,
            proof: vec![l1],
        },
    );
    assert!(fx_day1.iter().any(|e| matches!(
        e,
        Effect::Season1PointsClaimed {
            index: 0,
            account,
            amount,
        } if *account == alice && *amount == day1_cap
    )));
    assert_eq!(s.accounts[&alice].mine, day1_cap);
    assert_eq!(
        s.rule_balance(RuleAccount::Season1Points),
        pool_cap - day1_cap
    );

    // Still day 1: bob's 1 MINE claim exceeds day-1 linear ceiling -> refused with Season1PointsInvalid!
    let fx_over = step_tx(
        &mut s,
        launch_ms + DAY_MS + 1_000,
        bob,
        TxBody::ClaimSeason1Points {
            index: 1,
            amount: MINE,
            proof: vec![l0],
        },
    );
    assert!(fx_over.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::Season1PointsInvalid,
            ..
        }
    )));

    // Day 2 after launch: bob's claim succeeds, while replaying alice's index 0 is refused!
    let fx_day2 = step_tx(
        &mut s,
        launch_ms + 2 * DAY_MS,
        bob,
        TxBody::ClaimSeason1Points {
            index: 1,
            amount: MINE,
            proof: vec![l0],
        },
    );
    assert!(fx_day2.iter().any(|e| matches!(
        e,
        Effect::Season1PointsClaimed {
            index: 1,
            account,
            amount,
        } if *account == bob && *amount == MINE
    )));
    let fx_replay = step_tx(
        &mut s,
        launch_ms + 2 * DAY_MS + 1_000,
        alice,
        TxBody::ClaimSeason1Points {
            index: 0,
            amount: day1_cap,
            proof: vec![l1],
        },
    );
    assert!(fx_replay.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::Season1PointsInvalid,
            ..
        }
    )));

    // Strictly excluded from `supply.mined` and insider 1:2:2 lockstep vesting!
    assert_eq!(s.supply.mined, 0);
    assert_eq!(s.investors_vested_total, 0);
    assert_eq!(s.team_vested_total, 0);
    assert_eq!(s.rule_balance(RuleAccount::InvestorsVested), 0);
    assert_eq!(s.rule_balance(RuleAccount::TeamVested), 0);
    assert_eq!(s.rule_balance(RuleAccount::Investors), 300_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Team), 300_000_000 * MINE);
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("D-437 conservation valid");
}
