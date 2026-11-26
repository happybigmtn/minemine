//! D-307 TRADE split verification (`docs/build/TRADE-SPLIT.md`):
//! 1. Exact 1B MINE genesis conservation across D-304 + D-307 buckets.
//! 2. NDF is a pure passive CP-AMM + 30-day VWAP fixing (refuses house obligations).
//! 3. PERP (`BusinessId(1)`) is the sole trading house (35M MINE genesis), issues PERP 1:1 on
//!    loss, trades delivered `PERP/MINE` on SPOT, and supports both NDF and SPOT underliers.
//! 4. Rule-bound MM rebalancing guard (`RuleAccount::MarketMaker`, 5M MINE genesis, leaf `kG`)
//!    damps NDF and SPOT manipulation spikes near PERP liquidation clusters before `perp::clock`,
//!    obeys per-trade, per-window, and cooldown bounds, and conserves all assets.

mod common;

use common::{u, DAY, GENESIS_MS};
use mine_kernel::biz::{IssuanceBasis, IssuanceTiming, PoolState};
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::mm_guard;
use mine_kernel::perp::{PayoutConvention, PerpCall, PerpIssuance, PerpRules, PerpUserCall};
use mine_kernel::spot;
use mine_kernel::testkit::keys;
use mine_kernel::underlier::{
    FillSide, GapSamples, LiabilityBound, MarkTransform, NdfManifest, StaleLiqPolicy,
};
use mine_kernel::{
    apply, AccountId, Amount, BlockInputs, ChainInput, Effect, Item, MmVenue, Params, ProductId,
    Refusal, RuleAccount, Side, SpotAsset, SpotSide, State, TableInput, Tx, TxBody, MINE,
    PERP_BUSINESS_ID,
};
use proptest::prelude::*;

const MILLION: Amount = 1_000_000 * MINE;

fn d307_params() -> Params {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    // D-307 split mechanics tests exercise transferable PERP/EDGE spot pools and exact fee
    // routing; V2 genesis receipt rules and 50% fee burn are tested in `rules_economy_v2.rs`.
    p.receipts_non_transferable = false;
    p.fee_burn_bps = 0;
    p.fee_router_enabled = false;
    p.drop_graduation_enabled = false;
    p.investors_mine += p.spot_genesis_total_mine();
    p.spot_genesis_pool_mine = 0;
    p.perp_oi_cap_bps_of_depth = 0;
    p.perp_house_mine = 25 * MILLION;
    p.grad_treasury_mine -= 25 * MILLION;
    p.perp_lp_target = 0;
    p.perp_mark_daily_clamp_bps = 0;
    p.daily_fee_mint_cap_per_account = 0;
    p.fee_mint_twap_bps = 0;
    p.fee_mint_lock_days = 0;
    p.house_edge_lock_days = 0;
    p.house_max_edge_mint_bps = 0;
    p.house.lp_target = 0;
    p.house.k_min = 700_000 * MINE;
    p.forward.position_bps = 0;
    p.forward.open_cap_bps = 0;
    p.forward.trade_cap_bps = 0;
    p.forward.cap_gross_payout_at_twice_margin = false;
    p
}

fn fund(s: &mut State, who: AccountId, amount: Amount) {
    assert!(s.rule_balance(RuleAccount::Investors) >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn step(s: &mut State, dt_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms: s.time_ms + dt_ms,
        beacon: None,
        seed: [1; 32],
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("D-307 block invariants hold");
    *s = next;
    fx
}

fn tx(s: &State, who: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&who).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer: who,
        nonce,
        body,
    })
}

fn ndf_manifest() -> NdfManifest {
    NdfManifest {
        first_contract: 1,
        max_obs_age_blocks: 30,
        gap_samples: GapSamples::CountAsObserved,
        transform: MarkTransform::BandedLive { band_bps: 45 },
        stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
        max_liquidations_per_block: 8,
        entry_bps: 45,
        exit_bps: 45,
        max_slippage_bps: 200,
        expiry_admission_cutoff: 30,
        max_liability: 200_000 * MINE,
        liability_bound: LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_000,
            max_win: 10_000 * MINE,
        },
        market_budget: 200_000 * MINE,
        aggregate_budget: 500_000 * MINE,
        max_leverage: 5,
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
        min_position_margin: 50 * MINE,
        admission_stop_trigger: 25,
        hold_bps: 0,
        vault_bps: 0,
        payee_bps: 0,
        payee: None,
        allow_increase: false,
        force_close_at_cutoff: true,
    }
}

fn seed_edge_spot_pool(s: &mut State, lp: AccountId, mine_in: Amount, edge_in: Amount) {
    // Give LP eligible EDGE by settling a small losing house bet and advancing 2 days,
    // or crediting directly via house_edge + house.supply/issued (preserving house invariants).
    s.house.issued += edge_in;
    s.house.supply += edge_in;
    let mut ea = s.house_edge.get(&lp).cloned().unwrap_or_default();
    ea.eligible += edge_in;
    ea.checkpoint = s.house.index;
    s.house_edge.insert(lp, ea);
    check_state(s).expect("EDGE seed state valid");

    step(
        s,
        1_000,
        vec![Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::Edge,
            fee_bps: 30,
            holder_fee_bps: 15,
        })],
    );
    let add = tx(
        s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: mine_in,
            token_amount: edge_in,
            min_lp: 1,
        },
    );
    let fx = step(s, 1_000, vec![add]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "EDGE/MINE pool seed failed: {fx:?}"
    );
}

#[test]
fn genesis_conserves_one_billion_across_d307_trade_split() {
    let p = Params::settled(keys(), GENESIS_MS);
    let s = State::genesis(p.clone()).expect("D-307 genesis");
    check_state(&s).expect("genesis invariants");

    let edge = s.house.cash;
    let perp = s.biz_pools[&PERP_BUSINESS_ID].backing;
    let ndf = s.forward.maker
        + s.forward.pot
        + s.forward.bank.mine
        + s.rewards
        + s.rule_balance(RuleAccount::MarketReserve);
    let spot_liq = s.rule_balance(RuleAccount::Liquidity);
    let mm_guard = s.rule_balance(RuleAccount::MarketMaker);
    let spot_pools: Amount = s.spot_pools.values().map(|sp| sp.mine_reserve).sum();

    assert_eq!(edge, 0);
    assert_eq!(perp, 0);
    assert_eq!(ndf, 10 * MILLION);
    assert_eq!(spot_liq, 0);
    let grad_treasury = s.rule_balance(RuleAccount::GraduationTreasury);
    assert_eq!(grad_treasury, 80 * MILLION);
    assert_eq!(mm_guard, 5 * MILLION);
    assert_eq!(spot_pools, 0);
    let treasury_gen = s.rule_balance(RuleAccount::HeldBack);
    let bots_gen = s.rule_balance(RuleAccount::Bots);
    assert_eq!(treasury_gen, 3 * MILLION);
    assert_eq!(bots_gen, 2 * MILLION);
    assert_eq!(
        edge + perp
            + ndf
            + spot_liq
            + grad_treasury
            + mm_guard
            + spot_pools
            + treasury_gen
            + bots_gen,
        100 * MILLION
    );
    assert_eq!(s.rule_balance(RuleAccount::LossClaim), 50 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Season1Points), 100 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Investors), 300 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Team), 300 * MILLION);
    assert_eq!(p.mined_cap, 150 * MILLION);
    // D-497 + D-432: 850M + 1.89M faucet reserve issued at genesis + 148.11M mineable = 1B.
    assert_eq!(total_mine(&s), 850 * MILLION + p.faucet_reserve);
    assert_eq!(issued_mine(&s), 850 * MILLION + p.faucet_reserve);
    assert_eq!(
        total_mine(&s) + p.effective_mined_cap(),
        1_000 * MILLION
    );
}

#[test]
fn ndf_is_pure_passive_amm_and_refuses_house_obligations() {
    let mut s = State::genesis(d307_params()).unwrap();
    let trader = u(1);
    fund(&mut s, trader, 10_000 * MINE);

    // Passive AMM open & close work normally.
    let open = tx(
        &s,
        trader,
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: 500 * MINE,
            least: 0,
        },
    );
    let fx = step(&mut s, 1_000, vec![open]);
    assert!(fx.iter().any(|e| matches!(e, Effect::FwdTraded { .. })));

    let buy_shares = s.positions[&trader].buy;
    assert!(buy_shares > 0);
    let close = tx(
        &s,
        trader,
        TxBody::FwdClose {
            side: Side::Buy,
            shares: buy_shares,
            least: 0,
        },
    );
    let fx = step(&mut s, 1_000, vec![close]);
    assert!(fx.iter().any(|e| matches!(e, Effect::FwdTraded { .. })));

    // NDF house obligations are permanently shut under D-307.
    let h_open = tx(
        &s,
        trader,
        TxBody::FwdHouseOpen {
            id: 0,
            side: Side::Buy,
            margin: 100 * MINE,
            max_profit: 100 * MINE,
        },
    );
    let fx = step(
        &mut s,
        1_000,
        vec![
            h_open,
            Item::Table(TableInput::FwdHouseSettle {
                id: 0,
                returned: 100 * MINE,
            }),
        ],
    );
    let shut_count = fx
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::Refused {
                    why: Refusal::FwdShut,
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        shut_count, 2,
        "both FwdHouseOpen and FwdHouseSettle must refuse FwdShut: {fx:?}"
    );
    assert!(s.fwd_obligations.is_empty());
    assert!(s.fwd_queue.is_empty());
    assert_eq!(s.forward.queue_debt, 0);
    assert_eq!(s.forward.open_profit, 0);
}

#[test]
fn perp_is_sole_house_issues_perp_on_loss_and_trades_on_perp_mine_spot() {
    let mut s = State::genesis(d307_params()).unwrap();
    let (trader, buyer) = (u(1), u(2));
    fund(&mut s, trader, 50_000 * MINE);
    fund(&mut s, buyer, 50_000 * MINE);

    // 1. Admit NDF-underlier PERP listing on canonical PERP_BUSINESS_ID.
    let admit = Item::Chain(ChainInput::Perp {
        call: Box::new(PerpCall::AdmitListing {
            business: PERP_BUSINESS_ID,
            product: ProductId(1),
            manifest: ndf_manifest(),
            rules: perp_rules(),
            rules_hash: [0x11; 32],
        }),
    });
    let fx = step(&mut s, 1_000, vec![admit]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "admit failed: {fx:?}"
    );
    assert_eq!(
        s.biz_pools[&PERP_BUSINESS_ID].manifest.lifecycle.state,
        PoolState::Active
    );

    // 2. Trader opens a 4x Long PERP position with 10,000 MINE margin and closes immediately
    //    paying entry+exit spread so settled loss >= 100 MINE -> issues 1:1 PERP ownership units
    //    sufficient to meet AUD-10 MIN_INITIAL_TOKEN_SEED (100 tokens) when seeding PERP/MINE!
    let open = tx(
        &s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(1),
                side: FillSide::Long,
                margin: 10_000 * MINE,
                leverage: 4,
                expect: None,
            },
        },
    );
    let fx = step(&mut s, 1_000, vec![open]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "perp open failed: {fx:?}"
    );
    let close = tx(
        &s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 0,
                expect: None,
            },
        },
    );
    let fx = step(&mut s, 1_000, vec![close]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "perp close failed: {fx:?}"
    );
    let issued_perp = s.biz_pools[&PERP_BUSINESS_ID].issued;
    assert!(
        issued_perp > 0,
        "losing to the PERP house must issue PERP 1:1: issued={issued_perp}"
    );

    // 3. Advance 2 daily closes so pending PERP units become eligible and transferable.
    step(&mut s, DAY, vec![]);
    step(&mut s, DAY, vec![]);
    let eligible_perp = mine_kernel::biz::account_of(&s, PERP_BUSINESS_ID, trader).eligible;
    assert_eq!(eligible_perp, issued_perp);

    // 4. Create the canonical PERP/MINE delivered spot pool, seed liquidity, and swap both ways!
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::PERP,
            fee_bps: 30,
            holder_fee_bps: 15,
        })],
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "PERP/MINE pool create failed: {fx:?}"
    );

    let add = tx(
        &s,
        trader,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::PERP,
            mine_amount: 500 * MINE,
            token_amount: eligible_perp,
            min_lp: 1,
        },
    );
    let fx = step(&mut s, 1_000, vec![add]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "PERP/MINE add liquidity failed: {fx:?}"
    );

    // Buyer buys PERP with ordinary MINE (physical delivery into biz_accounts).
    let swap_buy = tx(
        &s,
        buyer,
        TxBody::SpotSwap {
            asset: SpotAsset::PERP,
            side: SpotSide::SellMine,
            amount: 50 * MINE,
            min_out: 1,
        },
    );
    let fx = step(&mut s, 1_000, vec![swap_buy]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "PERP/MINE buy swap failed: {fx:?}"
    );
    let buyer_perp = s.biz_accounts[&(PERP_BUSINESS_ID, buyer)].eligible;
    assert!(buyer_perp > 0, "buyer must receive delivered PERP tokens");

    // Buyer sells half their PERP back for ordinary MINE.
    let buyer_mine_before = s.accounts[&buyer].mine;
    let swap_sell = tx(
        &s,
        buyer,
        TxBody::SpotSwap {
            asset: SpotAsset::PERP,
            side: SpotSide::SellToken,
            amount: buyer_perp / 2,
            min_out: 1,
        },
    );
    step(&mut s, 1_000, vec![swap_sell]);
    assert!(s.accounts[&buyer].mine > buyer_mine_before);
    assert!(s.spot_pools[&SpotAsset::PERP].fees_to_holders > 0);
}

#[test]
fn perp_supports_spot_underlier_listings_and_settles_with_zero_contagion() {
    let mut s = State::genesis(d307_params()).unwrap();
    let (lp, trader, swapper) = (u(1), u(2), u(3));
    for acc in [lp, trader, swapper] {
        fund(&mut s, acc, 500_000 * MINE);
    }
    seed_edge_spot_pool(&mut s, lp, 200_000 * MINE, 200_000 * MINE);

    // Admit SPOT-underlier PERP listing on EDGE/MINE (ProductId(2)).
    let admit = Item::Chain(ChainInput::Perp {
        call: Box::new(PerpCall::AdmitSpotListing {
            business: PERP_BUSINESS_ID,
            product: ProductId(2),
            asset: SpotAsset::Edge,
            manifest: ndf_manifest(),
            rules: perp_rules(),
            rules_hash: [0x22; 32],
        }),
    });
    let fx = step(&mut s, 1_000, vec![admit]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "AdmitSpotListing failed: {fx:?}"
    );

    // Run one empty block so the SPOT perp clock records its initial mark.
    step(&mut s, 1_000, vec![]);
    assert!(s.perp_markets[&ProductId(2)].last_mark.is_some());

    let edge_house_before = s.house.cash;
    // Open a 3x Long on EDGE/MINE perp.
    let open = tx(
        &s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(2),
                side: FillSide::Long,
                margin: 500 * MINE,
                leverage: 3,
                expect: None,
            },
        },
    );
    let fx = step(&mut s, 1_000, vec![open]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "SPOT perp open failed: {fx:?}"
    );
    assert_eq!(s.perp_markets[&ProductId(2)].positions, 1);

    // Swapper buys EDGE on SPOT, pushing EDGE/MINE price slightly upward.
    let swap = tx(
        &s,
        swapper,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 2_000 * MINE,
            min_out: 1,
        },
    );
    step(&mut s, 1_000, vec![swap]);
    // Advance one block for mark refresh, then close position cleanly.
    step(&mut s, 1_000, vec![]);
    let close = tx(
        &s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 0,
                expect: None,
            },
        },
    );
    let fx = step(&mut s, 1_000, vec![close]);
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "SPOT perp close failed: {fx:?}"
    );
    assert_eq!(s.perp_markets[&ProductId(2)].positions, 0);
    // EDGE house cash may only increase (from spot holder fees), never lose backing to PERP!
    assert!(s.house.cash >= edge_house_before);
}

#[test]
fn mm_guard_damps_ndf_manipulation_and_prevents_liquidation_cascade() {
    let mut s = State::genesis(d307_params()).unwrap();
    let (trader, attacker) = (u(1), u(2));
    fund(&mut s, trader, 50_000 * MINE);
    fund(&mut s, attacker, 200_000 * MINE);

    // Admit NDF PERP listing.
    step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::Perp {
            call: Box::new(PerpCall::AdmitListing {
                business: PERP_BUSINESS_ID,
                product: ProductId(1),
                manifest: ndf_manifest(),
                rules: perp_rules(),
                rules_hash: [0x33; 32],
            }),
        })],
    );
    step(&mut s, 1_000, vec![]);
    let anchor = s.forward_price();

    // Trader opens a 5x Long PERP position (~15% below entry liquidation boundary).
    let open = tx(
        &s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(1),
                side: FillSide::Long,
                margin: 1_000 * MINE,
                leverage: 5,
                expect: None,
            },
        },
    );
    let fx = step(&mut s, 1_000, vec![open]);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let pos = s.perp_positions[&(PERP_BUSINESS_ID, 0)];
    let liq_boundary = pos.boundary;
    assert!(liq_boundary < anchor);

    // Attacker dumps MINE on NDF AMM (FwdOpen Sell) to push price sharply downward toward liquidation.
    let dump = tx(
        &s,
        attacker,
        TxBody::FwdOpen {
            side: Side::Sell,
            mine: 60_000 * MINE,
            least: 0,
        },
    );
    step(&mut s, 1_000, vec![dump]);
    let manipulated_price = s.forward_price();
    assert!(
        manipulated_price < anchor,
        "attacker dump must push NDF price below anchor"
    );

    // Next block: mm_guard::clock runs BEFORE perp::clock, counter-trend buys NDF without
    // overshooting anchor, and damps the manipulation spike!
    let fx = step(&mut s, 1_000, vec![]);
    let guard_ev = fx.iter().find_map(|e| match e {
        Effect::MmGuardRebalanced {
            venue: MmVenue::Ndf,
            buy_base,
            mine_amount,
            price_before,
            price_after,
            anchor_price,
            ..
        } => Some((
            *buy_base,
            *mine_amount,
            *price_before,
            *price_after,
            *anchor_price,
        )),
        _ => None,
    });
    let (buy_base, mine_amount, before_p, after_p, anchor_p) =
        guard_ev.expect("mm_guard::clock must emit MmGuardRebalanced on NDF spike");
    assert!(
        buy_base,
        "guard must trade counter-trend (buy against dump)"
    );
    assert!(mine_amount > 0 && mine_amount <= s.params.mm_guard.max_trade_mine);
    assert_eq!(before_p, manipulated_price);
    assert!(
        after_p > before_p,
        "guard must damp price back toward anchor"
    );
    assert!(
        after_p <= anchor_p,
        "guard must never overshoot rolling window anchor"
    );
    assert!(s.mm_guard.total_actions >= 1);
    assert!(s.mm_guard.window_used <= s.params.mm_guard.window_budget_mine);
    // Trader's leveraged PERP position survived the manipulation attempt!
    assert!(
        s.perp_positions.contains_key(&(PERP_BUSINESS_ID, 0)),
        "damped spike must keep trader position alive"
    );
}

#[test]
fn mm_guard_damps_spot_manipulation_on_edge_mine_perp() {
    let mut s = State::genesis(d307_params()).unwrap();
    let (lp, trader, attacker) = (u(1), u(2), u(3));
    for acc in [lp, trader, attacker] {
        fund(&mut s, acc, 300_000 * MINE);
    }
    seed_edge_spot_pool(&mut s, lp, 100_000 * MINE, 100_000 * MINE);
    // Give attacker eligible EDGE to dump into the spot pool.
    s.house.issued += 20_000 * MINE;
    s.house.supply += 20_000 * MINE;
    let mut ea = s.house_edge.get(&attacker).cloned().unwrap_or_default();
    ea.eligible += 20_000 * MINE;
    ea.checkpoint = s.house.index;
    s.house_edge.insert(attacker, ea);
    check_state(&s).unwrap();

    // Admit SPOT PERP listing on EDGE/MINE.
    step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::Perp {
            call: Box::new(PerpCall::AdmitSpotListing {
                business: PERP_BUSINESS_ID,
                product: ProductId(2),
                asset: SpotAsset::Edge,
                manifest: ndf_manifest(),
                rules: perp_rules(),
                rules_hash: [0x44; 32],
            }),
        })],
    );
    step(&mut s, 1_000, vec![]);
    let anchor = spot::spot_price(&s.spot_pools[&SpotAsset::Edge]).unwrap();

    // Trader opens a 4x Long on EDGE/MINE perp.
    let open = tx(
        &s,
        trader,
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(2),
                side: FillSide::Long,
                margin: 1_000 * MINE,
                leverage: 4,
                expect: None,
            },
        },
    );
    step(&mut s, 1_000, vec![open]);

    // Attacker dumps 5,000 EDGE into the spot pool (~9% price drop).
    let dump = tx(
        &s,
        attacker,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellToken,
            amount: 5_000 * MINE,
            min_out: 1,
        },
    );
    step(&mut s, 1_000, vec![dump]);
    let manipulated = spot::spot_price(&s.spot_pools[&SpotAsset::Edge]).unwrap();
    assert!(manipulated < anchor);

    // Next block: mm_guard::clock buys EDGE counter-trend using RuleAccount::MarketMaker MINE,
    // holding dormant EDGE in s.mm_guard.spot_inventory without overshooting anchor!
    let fx = step(&mut s, 1_000, vec![]);
    let ev = fx.iter().find_map(|e| match e {
        Effect::MmGuardRebalanced {
            venue: MmVenue::Spot(SpotAsset::Edge),
            buy_base,
            mine_amount,
            token_amount,
            price_before,
            price_after,
            anchor_price,
            ..
        } => Some((
            *buy_base,
            *mine_amount,
            *token_amount,
            *price_before,
            *price_after,
            *anchor_price,
        )),
        _ => None,
    });
    let (buy_base, mine_amount, token_amount, before_p, after_p, anchor_p) =
        ev.expect("mm_guard::clock must damp EDGE/MINE manipulation spike");
    assert!(buy_base);
    assert!(mine_amount > 0 && mine_amount <= s.params.mm_guard.max_trade_mine);
    assert!(token_amount > 0);
    assert_eq!(before_p, manipulated);
    assert!(after_p > before_p && after_p <= anchor_p);
    assert_eq!(
        s.mm_guard.spot_inventory.get(&SpotAsset::Edge).copied(),
        Some(token_amount)
    );
    assert!(s.perp_positions.contains_key(&(PERP_BUSINESS_ID, 0)));
}

#[test]
fn mm_guard_respects_thresholds_cooldown_and_window_budget_caps() {
    let mut p = d307_params();
    p.mm_guard.window_blocks = 10;
    p.mm_guard.cooldown_blocks = 3;
    p.mm_guard.max_trade_mine = 5_000 * MINE;
    p.mm_guard.window_budget_mine = 8_000 * MINE;
    let mut s = State::genesis(p).unwrap();
    let attacker = u(1);
    fund(&mut s, attacker, 200_000 * MINE);

    // 1. Inside threshold (zero deviation): explicit MmRebalance refuses Refusal::MmGuardBound.
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 1_000 * MINE,
        })],
    );
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::MmGuardBound,
                ..
            }
        )),
        "rebalance within threshold must refuse Refusal::MmGuardBound: {fx:?}"
    );

    // 2. Push NDF well past 150 bps threshold (no PERP listing so automatic clock stays idle).
    let dump = tx(
        &s,
        attacker,
        TxBody::FwdOpen {
            side: Side::Sell,
            mine: 80_000 * MINE,
            least: 0,
        },
    );
    step(&mut s, 1_000, vec![dump]);

    // 3. First explicit MmRebalance succeeds and caps at max_trade_mine (5,000 MINE).
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 50_000 * MINE,
        })],
    );
    let spent1 = fx
        .iter()
        .find_map(|e| match e {
            Effect::MmGuardRebalanced { mine_amount, .. } => Some(*mine_amount),
            _ => None,
        })
        .expect("first rebalance must execute");
    assert!(spent1 > 0 && spent1 <= 5_000 * MINE);
    assert_eq!(s.mm_guard.window_used, spent1);

    // 4. Immediate retry inside cooldown_blocks (3 blocks) refuses Refusal::MmGuardBound.
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 5_000 * MINE,
        })],
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::MmGuardBound,
            ..
        }
    )));

    // 5. After cooldown expires (same window), second rebalance is capped by remaining window budget (8,000 - spent1).
    step(&mut s, 1_000, vec![]);
    step(&mut s, 1_000, vec![]);
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 5_000 * MINE,
        })],
    );
    let spent2 = fx
        .iter()
        .find_map(|e| match e {
            Effect::MmGuardRebalanced { mine_amount, .. } => Some(*mine_amount),
            _ => None,
        })
        .expect("second rebalance after cooldown must execute within remaining window budget");
    assert!(spent1 + spent2 <= 8_000 * MINE);
    assert_eq!(s.mm_guard.window_used, spent1 + spent2);

    // 6. Verify deviation_bps helper sanity.
    assert_eq!(mm_guard::deviation_bps(1_000, 1_000), 0);
    assert_eq!(mm_guard::deviation_bps(980, 1_000), 200);
}

#[test]
fn aud04_ewma_anchor_resists_boundary_poisoning_and_per_venue_caps_prevent_starvation() {
    // Verify AUD-04 settled defaults.
    let settled = mine_kernel::MmGuardParams::settled();
    assert_eq!(settled.cooldown_blocks, 10);
    assert_eq!(settled.ndf_window_budget_mine, 100_000 * MINE);
    assert_eq!(settled.spot_window_budget_mine, 37_500 * MINE);
    assert_eq!(settled.anchor_step_clamp_bps, 50);

    let mut p = d307_params();
    p.mm_guard.window_blocks = 10;
    p.mm_guard.cooldown_blocks = 2;
    p.mm_guard.max_trade_mine = 5_000 * MINE;
    p.mm_guard.window_budget_mine = 12_000 * MINE;
    p.mm_guard.ndf_window_budget_mine = 6_000 * MINE;
    p.mm_guard.spot_window_budget_mine = 6_000 * MINE;
    p.mm_guard.anchor_step_clamp_bps = 50;

    let mut s = State::genesis(p).unwrap();
    let (lp, attacker) = (u(1), u(2));
    fund(&mut s, lp, 300_000 * MINE);
    fund(&mut s, attacker, 300_000 * MINE);
    seed_edge_spot_pool(&mut s, lp, 100_000 * MINE, 100_000 * MINE);
    // Give attacker EDGE to manipulate SPOT price too.
    s.house.issued += 20_000 * MINE;
    s.house.supply += 20_000 * MINE;
    let mut ea = s.house_edge.get(&attacker).cloned().unwrap_or_default();
    ea.eligible += 20_000 * MINE;
    ea.checkpoint = s.house.index;
    s.house_edge.insert(attacker, ea);

    // Initialize NDF anchor at height 1 (window 0).
    let _ = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 1_000 * MINE,
        })],
    );
    let anchor_before = s.mm_guard.venues[&MmVenue::Ndf].anchor_price;
    // Initialize SPOT anchor at height 2 (window 0).
    let _ = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Spot(SpotAsset::Edge),
            max_mine: 1_000 * MINE,
        })],
    );

    // Advance to block 8, dump SPOT on block 8, then dump NDF on block 9 (distinct nonces!).
    while s.height < 7 {
        step(&mut s, 1_000, vec![]);
    }
    let dump_spot = tx(
        &s,
        attacker,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellToken,
            amount: 5_000 * MINE,
            min_out: 1,
        },
    );
    step(&mut s, 1_000, vec![dump_spot]);
    let dump_ndf = tx(
        &s,
        attacker,
        TxBody::FwdOpen {
            side: Side::Sell,
            mine: 80_000 * MINE,
            least: 0,
        },
    );
    step(&mut s, 1_000, vec![dump_ndf]);
    assert_eq!(s.height, 9);
    let manipulated_ndf = s.forward_price();
    assert!(mm_guard::deviation_bps(manipulated_ndf, anchor_before) > 150);

    // Block 10 crosses window boundary (window 0 -> window 1). Anchor MUST NOT snap to
    // manipulated_ndf; EWMA step is clamped to <= anchor_step_clamp_bps (50 bps).
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 5_000 * MINE,
        })],
    );
    assert_eq!(s.height, 10);
    assert_eq!(s.mm_guard.window, 1);
    let anchor_at_boundary = s.mm_guard.venues[&MmVenue::Ndf].anchor_price;
    assert!(
        mm_guard::deviation_bps(anchor_at_boundary, anchor_before) <= 50,
        "boundary EWMA anchor drifted > 50 bps: before={anchor_before} after={anchor_at_boundary}"
    );
    let ndf_spent1 = fx
        .iter()
        .find_map(|e| match e {
            Effect::MmGuardRebalanced {
                venue: MmVenue::Ndf,
                mine_amount,
                ..
            } => Some(*mine_amount),
            _ => None,
        })
        .expect("NDF guard must still damp manipulation across window boundary");
    assert!(ndf_spent1 > 0 && ndf_spent1 <= 5_000 * MINE);

    // Exhaust NDF's 6,000 MINE per-venue cap (after 2-block cooldown).
    step(&mut s, 1_000, vec![]);
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 5_000 * MINE,
        })],
    );
    let ndf_spent2 = fx
        .iter()
        .find_map(|e| match e {
            Effect::MmGuardRebalanced {
                venue: MmVenue::Ndf,
                mine_amount,
                ..
            } => Some(*mine_amount),
            _ => None,
        })
        .expect("second NDF rebalance up to per-venue cap must execute");
    assert!(ndf_spent1 + ndf_spent2 <= 6_000 * MINE);
    assert_eq!(
        s.mm_guard.venues[&MmVenue::Ndf].window_used,
        ndf_spent1 + ndf_spent2
    );

    // Further NDF rebalance after cooldown is blocked because NDF hit its 6,000 MINE per-venue cap
    // (or remaining is < min_trade).
    step(&mut s, 1_000, vec![]);
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 5_000 * MINE,
        })],
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::MmGuardBound,
            ..
        }
    )));

    // SPOT venue MUST remain unstarved with its own 6,000 MINE budget in the same window!
    let fx = step(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::MmRebalance {
            venue: MmVenue::Spot(SpotAsset::Edge),
            max_mine: 5_000 * MINE,
        })],
    );
    let spot_spent = fx
        .iter()
        .find_map(|e| match e {
            Effect::MmGuardRebalanced {
                venue: MmVenue::Spot(SpotAsset::Edge),
                mine_amount,
                ..
            } => Some(*mine_amount),
            _ => None,
        })
        .expect("SPOT rebalance must succeed despite NDF exhausting its per-venue cap");
    assert!(spot_spent > 0 && spot_spent <= 5_000 * MINE);
    assert_eq!(
        s.mm_guard.venues[&MmVenue::Spot(SpotAsset::Edge)].window_used,
        spot_spent
    );
}

#[derive(Clone, Debug)]
enum SplitAction {
    NdfOpen { buy: bool, mine: u64 },
    SpotSwapMine { mine: u64 },
    MmRebalance { ndf: bool, max_mine: u64 },
    Tick,
}

fn split_action_strategy() -> impl Strategy<Value = SplitAction> {
    prop_oneof![
        3 => (any::<bool>(), 20u64..1500).prop_map(|(buy, mine)| SplitAction::NdfOpen { buy, mine }),
        3 => (10u64..500).prop_map(|mine| SplitAction::SpotSwapMine { mine }),
        2 => (any::<bool>(), 10u64..500).prop_map(|(ndf, max_mine)| SplitAction::MmRebalance { ndf, max_mine }),
        2 => Just(SplitAction::Tick),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn proptest_d307_conservation_and_mm_guard_bounds(
        actions in prop::collection::vec(split_action_strategy(), 1..30)
    ) {
        let mut s = State::genesis(d307_params()).unwrap();
        let (lp, trader) = (u(1), u(2));
        fund(&mut s, lp, 200_000 * MINE);
        fund(&mut s, trader, 200_000 * MINE);
        seed_edge_spot_pool(&mut s, lp, 50_000 * MINE, 50_000 * MINE);
        let total0 = total_mine(&s);

        for action in actions {
            let items = match action {
                SplitAction::NdfOpen { buy, mine } => vec![tx(
                    &s,
                    trader,
                    TxBody::FwdOpen {
                        side: if buy { Side::Buy } else { Side::Sell },
                        mine: Amount::from(mine) * MINE,
                        least: 0,
                    },
                )],
                SplitAction::SpotSwapMine { mine } => vec![tx(
                    &s,
                    trader,
                    TxBody::SpotSwap {
                        asset: SpotAsset::Edge,
                        side: SpotSide::SellMine,
                        amount: Amount::from(mine) * MINE,
                        min_out: 1,
                    },
                )],
                SplitAction::MmRebalance { ndf, max_mine } => vec![Item::Chain(ChainInput::MmRebalance {
                    venue: if ndf { MmVenue::Ndf } else { MmVenue::Spot(SpotAsset::Edge) },
                    max_mine: Amount::from(max_mine) * MINE,
                })],
                SplitAction::Tick => vec![],
            };
            step(&mut s, 1_000, items);
            prop_assert_eq!(total_mine(&s), total0);
            prop_assert!(s.mm_guard.window_used <= s.params.mm_guard.window_budget_mine);
            prop_assert!(s.fwd_obligations.is_empty());
            prop_assert!(s.fwd_queue.is_empty());
            prop_assert_eq!(s.forward.queue_debt, 0);
        }
    }
}
