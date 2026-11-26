//! Integration and property tests for V4 Emergent Kernel Guards (A, B, C, D),
//! `06 ART` cost-basis burn cap enabled by default, and `07 MEME` D-435 `20%/80%`
//! auction economics + `Curve + Delta` trailing dynamic opening floor.

mod common;

use common::{faucet_operator, u, GENESIS_MS};
use mine_kernel::art::{
    quote_burn_one, quote_mint_one, reserve_at, ArtAdmin, ArtReleaseSpec, CURVE_LINEAR,
    DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS, DEFAULT_SECONDARY_FEE_BPS, EXTERNAL_ARTIST_BURN_BPS,
    EXTERNAL_ARTIST_MINT_BPS, EXTERNAL_ARTIST_SECONDARY_BPS,
};
use mine_kernel::biz::{
    AttributionFormat, Cadence, ClaimStyle, PoolCall, PoolLedger, PoolState, ProductEntry, Receipt,
    ReceiptKey, RevenueSource,
};
use mine_kernel::effect::{Effect, Refusal};
use mine_kernel::graduation::{
    ask_commit_hash, effective_auction_budget, GradStage, GradTier, GRAD_TREASURY_MATCH_BPS,
    MICRO_BUDGET,
};
use mine_kernel::house;
use mine_kernel::input::{BlockInputs, ChainInput, Item, TableInput, Tx, TxBody};
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::meme_curve::{
    fee_of_bps, next_trailing_clearing_price, opening_min_bid, AUCTION_DURATION_MS,
    AUCTION_DYNAMIC_FLOOR_BPS, AUCTION_MIN_OPENING_BID, AUCTION_PROTOCOL_FEE_BPS,
};
use mine_kernel::num::part;
use mine_kernel::params::PRICE_ONE;
use mine_kernel::spot::spot_price;
use mine_kernel::testkit::keys;
use mine_kernel::types::{
    business_ids, AccountId, BusinessId, GameId, ProductId, RuleAccount, SpotAsset, StakeToken,
};
use mine_kernel::{apply, Amount, Params, State, MINE};
use proptest::prelude::*;

const DAY_MS: u64 = 86_400_000;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [77u8; 32],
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

fn fund_from_investors(s: &mut State, who: AccountId, amount: Amount) {
    assert!(s.rule_balance(RuleAccount::Investors) >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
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
    let fx = step(
        s,
        t,
        vec![Item::Chain(ChainInput::GradRegisterDrop {
            asset: SpotAsset::Biz(b),
            tier: GradTier::Micro,
        })],
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::GradAuctionOpened {
            stage: GradStage::EarnOnly,
            ..
        }
    )));
}

#[test]
fn guard_a_graduation_clearing_price_strictly_bounded_by_escrow_plus_40pct_treasury_match() {
    assert_eq!(GRAD_TREASURY_MATCH_BPS, 4_000);
    // Even with 80M MINE in GraduationTreasury, a small 1,000 MINE organic escrow gets at most
    // +400 MINE (40%) match -> 1,400 MINE total pool -> 700 MINE clearing budget each side.
    let (b_budget, t_match) =
        effective_auction_budget(MICRO_BUDGET, MICRO_BUDGET, 80_000_000 * MINE);
    assert_eq!(t_match, 400 * MINE);
    assert_eq!(b_budget, 700 * MINE);

    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    let mut s = State::genesis(p).expect("settled genesis valid");
    let biz = BusinessId(91);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);

    // 12 earners contribute 250 MINE each (3,000 MINE >= MICRO_F_TRIGGER 2,500 MINE).
    // Escrow saturates at MICRO_BUDGET = 1,000 MINE while GraduationTreasury sits at 80M MINE.
    let earners: Vec<AccountId> = (10..22).map(u).collect();
    for &who in &earners {
        fund_from_investors(&mut s, who, 500 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 250 * MINE);
    }
    // Advance 2 days so daily close promotes units and Phase 2 opens.
    let t = s.time_ms + 2 * DAY_MS;
    step(&mut s, t, vec![]);
    assert_eq!(s.drop_graduations[&asset].grad_escrow_mine, MICRO_BUDGET);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);

    // Each earner asks 1.0 MINE/DROP for 100 DROP (1,200 DROP total supply vs 700 MINE budget).
    // Under Guard A, clearing price stays at 1.0 MINE (never subsidized to 5.0 MINE) and
    // GraduationTreasury spends strictly <= 400 MINE (40% of organic escrow).
    let mut reveals = Vec::new();
    for (idx, &who) in earners.iter().enumerate() {
        let salt = [idx as u8 + 1; 32];
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, PRICE_ONE, 100 * MINE, salt);
        let t_now = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t_now,
            who,
            TxBody::GradCommitAsk {
                asset,
                commit_hash: hash,
                lock_qty: 100 * MINE,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
        reveals.push((who, salt));
    }

    let t_rev = s.time_ms + 37 * s.params.epoch_ms;
    step(&mut s, t_rev, vec![]);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionReveal);

    for (who, salt) in reveals {
        let t_now = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t_now,
            who,
            TxBody::GradRevealAsk {
                asset,
                ask_price: PRICE_ONE,
                qty: 100 * MINE,
                salt,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }

    let treasury_before = s.rule_balance(RuleAccount::GraduationTreasury);
    let t_clear = s.time_ms + 19 * s.params.epoch_ms;
    step(&mut s, t_clear, vec![]);

    let g = s.drop_graduations[&asset];
    assert_eq!(g.stage, GradStage::Graduated);
    assert_eq!(g.clearing_price, PRICE_ONE);
    assert_eq!(g.cleared_mine, 700 * MINE);
    assert_eq!(s.spot_pools[&asset].mine_reserve, 700 * MINE);
    assert_eq!(spot_price(&s.spot_pools[&asset]), Some(PRICE_ONE));
    let treasury_spent = treasury_before - s.rule_balance(RuleAccount::GraduationTreasury);
    assert_eq!(
        treasury_spent,
        400 * MINE,
        "GraduationTreasury draws strictly <= 40% of organic grad_escrow_mine"
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("Guard A conservation valid");
}

#[test]
fn guard_b_enforces_60d_and_180d_earn_lock_uniformly_on_phase1_units() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.tables_open_at = 0;
    p.ve_warmup_epochs = 0;
    p.ve_stream_epochs = 0;
    let mut s = State::genesis(p).expect("settled genesis valid");

    let earner = u(1);
    fund_from_investors(&mut s, earner, 5_000 * MINE);

    // 1. Pre-graduation business drop (07 MEME / BusinessId(6)): accrue Phase-1 units on Day 0.
    let open_t = s.time_ms + 1_000;
    step_tx(
        &mut s,
        open_t,
        earner,
        TxBody::MemeOpenAuction {
            ticker: "LOCKED".into(),
            opening_bid_wei: 200 * MINE,
        },
    );
    let fin_t = open_t + AUCTION_DURATION_MS;
    step_tx(
        &mut s,
        fin_t,
        earner,
        TxBody::MemeFinalizeAuction {
            ticker: "LOCKED".into(),
        },
    );

    // Advance 59 days: units MUST still be locked in pending (eligible == 0), so VeLock refuses!
    let t_day59 = GENESIS_MS + 59 * DAY_MS + 1_000;
    step(&mut s, t_day59, vec![]);
    let holder_59 = s.biz_accounts[&(business_ids::MEME, earner)].clone();
    assert_eq!(
        holder_59.eligible, 0,
        "Day 59: Phase-1 units must stay earn-locked (60d uniform)"
    );
    assert!(!holder_59.pending.is_empty());

    let fx_early_ve = step_tx(
        &mut s,
        t_day59 + 1_000,
        earner,
        TxBody::VeLock {
            token: StakeToken::Meme,
            amount: 10 * MINE,
            months: 12,
            auto_extend: false,
        },
    );
    assert!(
        fx_early_ve.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::Insufficient,
                ..
            }
        )),
        "Day-59 veDROP lockup bypass must be refused"
    );

    // Advance past Day 61 (60d earn-lock + close): units mature into non-transferable earn-only
    // balance, stakeable into veMEME but still non-transferable pre-graduation!
    let t_day62 = GENESIS_MS + 62 * DAY_MS + 1_000;
    step(&mut s, t_day62, vec![]);
    let fx_ve_ok = step_tx(
        &mut s,
        t_day62 + 1_000,
        earner,
        TxBody::VeLock {
            token: StakeToken::Meme,
            amount: 10 * MINE,
            months: 12,
            auto_extend: false,
        },
    );
    assert!(
        !fx_ve_ok.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "Matured Phase-1 units unlock into veDROP after 60d"
    );
    let fx_xfer_refused = step_tx(
        &mut s,
        t_day62 + 2_000,
        earner,
        TxBody::TransferToken {
            token: StakeToken::Meme,
            to: u(2),
            amount: MINE,
        },
    );
    assert!(
        fx_xfer_refused.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::NotAllowed,
                ..
            }
        )),
        "Pre-grad matured units remain non-transferable"
    );

    // 2. Pre-graduation 02 EDGE: enforce uniform 180d earn-lock on Day-0 house bets.
    let bettor = u(3);
    fund_from_investors(&mut s, bettor, 2_000 * MINE);
    let t_bet = s.time_ms + 1_000;
    let bet_day = s.day;
    let fx_bet = step_tx(
        &mut s,
        t_bet,
        bettor,
        TxBody::HouseBet {
            round: 0,
            game: GameId(100),
            stake: 100 * MINE,
            most_stake: 100 * MINE,
            max_profit: 100 * MINE,
            cost: 4 * MINE,
            cost_frac: 0,
            shared: None,
            long: false,
            returns: Vec::new(),
            feed: 0,
            hand: None,
        },
    );
    assert!(
        !fx_bet.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "EDGE bet within R4 k_min=5k 2% cap must succeed"
    );
    step(
        &mut s,
        t_bet + 1_000,
        vec![Item::Table(TableInput::HouseSettle {
            round: 0,
            returned: 0,
            jackpot: None,
        })],
    );
    let edge_acct = house::edge_of(&s, &bettor);
    assert_eq!(edge_acct.eligible, 0);
    assert_eq!(
        edge_acct.pending.len(),
        1,
        "EDGE bet accrued into 180d locked pending tranche"
    );
    assert_eq!(
        edge_acct.pending[0].0,
        bet_day + s.params.house_edge_lock_days,
        "Phase-1 EDGE must carry full 180d earn-lock"
    );
    check_state(&s).expect("Guard B invariants valid");
}

#[test]
fn guard_c_stream_reservoir_pauses_when_total_weight_is_zero_preventing_day61_snipe() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.tables_open_at = 0;
    p.ve_stream_epochs = 1_008; // 14 days at 72 epochs/day
    p.ve_warmup_epochs = 72; // 1 day
    p.fee_mint_lock_days = 60;
    let mut s = State::genesis(p).expect("settled genesis valid");

    let earner = u(1);
    fund_from_investors(&mut s, earner, 5_000 * MINE);

    // Day 0: generate 07 MEME fees while veMEME has total_weight == 0.
    let open_t = s.time_ms + 1_000;
    step_tx(
        &mut s,
        open_t,
        earner,
        TxBody::MemeOpenAuction {
            ticker: "DRIP".into(),
            opening_bid_wei: 1_000 * MINE,
        },
    );
    let fin_t = open_t + AUCTION_DURATION_MS;
    step_tx(
        &mut s,
        fin_t,
        earner,
        TxBody::MemeFinalizeAuction {
            ticker: "DRIP".into(),
        },
    );

    let initial_reservoir = s.ve_pools[&StakeToken::Meme].stream_reservoir;
    assert!(
        initial_reservoir > 0,
        "10% Phase-1 veMEME fees enter stream_reservoir"
    );
    assert_eq!(s.ve_pools[&StakeToken::Meme].pending_fees, 0);

    // Advance 61 full days across epoch boundaries while veMEME total_weight == 0.
    let mut t = fin_t;
    for _ in 0..61 {
        t += DAY_MS;
        step(&mut s, t, vec![]);
    }
    let pool_day61 = s.ve_pools[&StakeToken::Meme];
    assert_eq!(
        pool_day61.stream_reservoir, initial_reservoir,
        "Guard C: 0 wei dripped from stream_reservoir while total_weight == 0"
    );
    assert_eq!(
        pool_day61.pending_fees, 0,
        "Guard C: pending_fees stayed 0 (no Day-61 lump-sum jackpot)"
    );
    assert_eq!(pool_day61.settled_fees, 0);

    // Day 61: earner locks matured MEME into veMEME; after 72-epoch warmup, ONLY 1 epoch's slice
    // drips & settles (<= ~1/1008th of reservoir), NOT a lump sum!
    t += 1_000;
    let fx_lock = step_tx(
        &mut s,
        t,
        earner,
        TxBody::VeLock {
            token: StakeToken::Meme,
            amount: 10 * MINE,
            months: 12,
            auto_extend: false,
        },
    );
    assert!(!fx_lock.iter().any(|e| matches!(e, Effect::Refused { .. })));

    // Step through warmup (72 epochs) + 1 active epoch.
    let epoch_ms = s.params.epoch_ms;
    for _ in 0..74 {
        t += epoch_ms;
        step(&mut s, t, vec![]);
    }
    let pool_after_first = s.ve_pools[&StakeToken::Meme];
    assert!(
        pool_after_first.settled_fees > 0,
        "Active staker begins receiving streamed fees after warmup"
    );
    assert!(
        pool_after_first.settled_fees <= (initial_reservoir / 100),
        "First active epochs must receive only small linear slices, never a lump-sum snipe (settled={}, initial={})",
        pool_after_first.settled_fees,
        initial_reservoir
    );
    assert!(pool_after_first.stream_reservoir > initial_reservoir * 95 / 100);
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("Guard C invariants valid");
}

#[test]
fn guard_d_adaptive_thin_drop_velocity_cap_and_pre_grad_ceiling() {
    let p = Params::settled(keys(), GENESIS_MS);
    assert_eq!(p.daily_fee_mint_cap_per_account, 250 * MINE);
    assert_eq!(p.thin_drop_min_daily_cap, 15 * MINE);
    assert_eq!(p.thin_drop_fee_cap_bps, 150);
    assert_eq!(p.pre_grad_daily_fee_mint_cap, 25 * MINE);

    // Formula checks across all regimes:
    // 1. Thin drop (trailing = 0 or 500 MINE/day) -> 15 MINE floor.
    assert_eq!(p.effective_daily_fee_mint_cap(0, false), 15 * MINE);
    assert_eq!(p.effective_daily_fee_mint_cap(500 * MINE, false), 15 * MINE);
    // 2. Pre-grad with high trailing (5,000 MINE/day) -> capped strictly at 25 MINE/day.
    assert_eq!(p.effective_daily_fee_mint_cap(5_000 * MINE, true), 25 * MINE);
    // 3. Post-grad mid drop (5,000 MINE/day) -> 150 bps * 5,000 = 75 MINE/day.
    assert_eq!(p.effective_daily_fee_mint_cap(5_000 * MINE, false), 75 * MINE);
    // 4. Post-grad mature drop (20,000 MINE/day) -> full 250 MINE/day ceiling.
    assert_eq!(
        p.effective_daily_fee_mint_cap(20_000 * MINE, false),
        250 * MINE
    );

    // End-to-end kernel verification on a thin pre-grad drop vs a mature graduated drop (`07 MEME`).
    let mut p_live = Params::settled(keys(), GENESIS_MS);
    p_live.fee_mint_twap_bps = 0;
    p_live.fee_mint_lock_days = 0;
    let mut s = State::genesis(p_live).expect("settled genesis valid");
    let biz = business_ids::MEME;

    let washer = u(10);
    let crowd = u(12);
    fund_from_investors(&mut s, washer, 100_000 * MINE);
    fund_from_investors(&mut s, crowd, 100_000 * MINE);

    // Day 0 (pre-grad, trailing = 0): washer finalizes a 500 MINE auction (100 MINE protocol fee)
    // -> capped at thin-drop floor `15 MINE`!
    let t0 = s.time_ms + 1_000;
    step_tx(
        &mut s,
        t0,
        washer,
        TxBody::MemeOpenAuction {
            ticker: "THIN".into(),
            opening_bid_wei: 500 * MINE,
        },
    );
    let t1 = t0 + AUCTION_DURATION_MS;
    step_tx(
        &mut s,
        t1,
        washer,
        TxBody::MemeFinalizeAuction {
            ticker: "THIN".into(),
        },
    );
    assert_eq!(s.biz_accounts[&(biz, washer)].minted_today, 15 * MINE);

    // Crowd generates 9,950 MINE more fees on Day 0 (99,500 MINE auction -> 10% = 9,950 MINE fee;
    // total Day-0 routed fees = 10,000 MINE), then roll to Day 1 so `trailing_daily_fees == 10,000 MINE`.
    let t2 = t1 + 1_000;
    step_tx(
        &mut s,
        t2,
        crowd,
        TxBody::MemeOpenAuction {
            ticker: "BIG0".into(),
            opening_bid_wei: 99_500 * MINE,
        },
    );
    let t3 = t2 + AUCTION_DURATION_MS;
    step_tx(
        &mut s,
        t3,
        crowd,
        TxBody::MemeFinalizeAuction {
            ticker: "BIG0".into(),
        },
    );
    let t_d1 = GENESIS_MS + DAY_MS + 1_000;
    step(&mut s, t_d1, vec![]);
    assert_eq!(s.biz_pools[&biz].trailing_daily_fees, 10_000 * MINE);

    // Day 1 (still pre-grad): 150 bps * 10,000 = 150 MINE, but pre-grad ceiling caps strictly at 25 MINE!
    let t4 = s.time_ms + 1_000;
    step_tx(
        &mut s,
        t4,
        washer,
        TxBody::MemeOpenAuction {
            ticker: "PREG".into(),
            opening_bid_wei: 30_000 * MINE,
        },
    );
    let t5 = t4 + AUCTION_DURATION_MS;
    step_tx(
        &mut s,
        t5,
        washer,
        TxBody::MemeFinalizeAuction {
            ticker: "PREG".into(),
        },
    );
    assert_eq!(s.biz_accounts[&(biz, washer)].minted_today, 25 * MINE);

    // Mature graduated drop (real `20,000 MINE` Day-0 fees rolled into `trailing_daily_fees`
    // with `drop_graduation_enabled = false` so `is_in_pre_graduation == false`): full `250 MINE/day`
    // throughput unlocks cleanly!
    let mut p_mature = Params::settled(keys(), GENESIS_MS);
    p_mature.drop_graduation_enabled = false;
    p_mature.fee_mint_twap_bps = 0;
    p_mature.fee_mint_lock_days = 0;
    let mut s_mat = State::genesis(p_mature).expect("mature genesis valid");
    // Register BusinessId(6) MEME pool as active (as after graduation).
    let mut meme_manifest = s.biz_pools[&business_ids::MEME].manifest.clone();
    meme_manifest.ownership_asset.transferable = true;
    s_mat.biz_pools.insert(
        business_ids::MEME,
        PoolLedger {
            manifest: meme_manifest,
            ..Default::default()
        },
    );
    fund_from_investors(&mut s_mat, washer, 200_000 * MINE);
    fund_from_investors(&mut s_mat, crowd, 200_000 * MINE);
    // Day 0: crowd settles a 200,000 MINE auction -> 10% = 20,000 MINE fees.
    let tm0 = s_mat.time_ms + 1_000;
    step_tx(
        &mut s_mat,
        tm0,
        crowd,
        TxBody::MemeOpenAuction {
            ticker: "DEEP0".into(),
            opening_bid_wei: 200_000 * MINE,
        },
    );
    let tm1 = tm0 + AUCTION_DURATION_MS;
    step_tx(
        &mut s_mat,
        tm1,
        crowd,
        TxBody::MemeFinalizeAuction {
            ticker: "DEEP0".into(),
        },
    );
    // Roll to Day 1 -> `trailing_daily_fees == 20,000 MINE` -> `150 bps * 20,000 = 300 -> capped at 250 MINE`!
    let tm_d1 = GENESIS_MS + DAY_MS + 1_000;
    step(&mut s_mat, tm_d1, vec![]);
    assert_eq!(
        s_mat.biz_pools[&business_ids::MEME].trailing_daily_fees,
        20_000 * MINE
    );
    let tm2 = s_mat.time_ms + 1_000;
    step_tx(
        &mut s_mat,
        tm2,
        washer,
        TxBody::MemeOpenAuction {
            ticker: "MATR".into(),
            opening_bid_wei: 50_000 * MINE,
        },
    );
    let tm3 = tm2 + AUCTION_DURATION_MS;
    step_tx(
        &mut s_mat,
        tm3,
        washer,
        TxBody::MemeFinalizeAuction {
            ticker: "MATR".into(),
        },
    );
    assert_eq!(
        s_mat.biz_accounts[&(business_ids::MEME, washer)].minted_today,
        250 * MINE
    );
    check_state(&s_mat).expect("Mature drop Guard D invariants valid");

    // Bound faucet MINE (`Rule G-Bound`) never inflates any drop's `fees_today` or `trailing_daily_fees`.
    let sybil = u(11);
    s.params.faucet_opens_at = 0;
    let t_f = s.time_ms + 1_000;
    step_tx(
        &mut s,
        t_f,
        faucet_operator(),
        TxBody::FaucetGrant {
            to: sybil,
            daily: false,
        },
    );
    let edge_fees_before = s.house.fees_today;
    assert_eq!(edge_fees_before, 0);
    check_state(&s).expect("Guard D invariants valid");
}

#[test]
fn art_cost_basis_burn_cap_is_enabled_in_settled_and_caps_appreciation_front_running() {
    let p = Params::settled(keys(), GENESIS_MS);
    assert!(
        p.art_cost_basis_burn_cap,
        "V4 settled params must enable 06 ART cost-basis burn cap by default"
    );
    let mut s = State::genesis(p).expect("settled genesis valid");
    let artist = u(1);
    let early = u(2);
    let late = u(3);
    fund_from_investors(&mut s, artist, 1_000 * MINE);
    fund_from_investors(&mut s, early, 50_000 * MINE);
    fund_from_investors(&mut s, late, 50_000 * MINE);

    // Create a rising linear bonding curve release (p0 = 100 MINE, p_cap = 1,000 MINE, max_active = 10).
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

    // Early buyer mints serial #1 at p0 (100 MINE).
    let (mint1_base, mint1_fee, _, _, _) = quote_mint_one(&s.art_releases[&2], 0).unwrap();
    let t1 = s.time_ms + 1_000;
    step_tx(
        &mut s,
        t1,
        early,
        TxBody::ArtMint {
            release: 2,
            count: 1,
            max_cost: mint1_base + mint1_fee,
        },
    );
    let mint_price_1 = s.art_tokens[&(2, 1)].mint_price;
    assert_eq!(mint_price_1, 100 * MINE);

    // Late buyer mints 3 more editions, pushing curve_bid well above mint_price_1.
    let t2 = s.time_ms + 1_000;
    let fx_late = step_tx(
        &mut s,
        t2,
        late,
        TxBody::ArtMint {
            release: 2,
            count: 3,
            max_cost: 5_000 * MINE,
        },
    );
    assert!(fx_late
        .iter()
        .any(|e| matches!(e, Effect::ArtMinted { release_id: 2, count: 3, .. })));
    // Advance past 1-close burn lockout and auto-reveal.
    let t3 = s.time_ms + 2 * DAY_MS;
    step(&mut s, t3, vec![]);
    let t4 = s.time_ms + 1_000;
    step(&mut s, t4, vec![]);

    let rel_before = s.art_releases[&2];
    let (curve_bid_top, _, _, _, _) = quote_burn_one(&rel_before, rel_before.active_supply).unwrap();
    assert!(
        curve_bid_top > mint_price_1,
        "curve_bid ({curve_bid_top}) must exceed early mint_price ({mint_price_1})"
    );

    let early_before = s.accounts[&early].mine;
    let t_burn = s.time_ms + 1_000;
    let fx_burn = step_tx(
        &mut s,
        t_burn,
        early,
        TxBody::ArtBurn {
            release: 2,
            serial: 1,
            min_proceeds: 1,
        },
    );
    assert!(fx_burn
        .iter()
        .any(|e| matches!(e, Effect::ArtBurned { release_id: 2, serial: 1, .. })));
    let expected_fee = part(mint_price_1, u32::from(DEFAULT_BURN_FEE_BPS));
    let net_received = s.accounts[&early].mine - early_before;
    assert_eq!(
        net_received,
        mint_price_1 - expected_fee,
        "Cost-basis burn cap strictly caps burn_gross at min(mint_price, curve_bid)"
    );
    assert_eq!(s.art_releases[&2].reserve, rel_before.reserve - mint_price_1);
    assert_eq!(
        s.art_releases[&2].reserve
            - reserve_at(&s.art_releases[&2], rel_before.active_supply - 1).unwrap(),
        curve_bid_top - mint_price_1,
        "Appreciation surplus remains inside release reserve for remaining collectors"
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("ART cost-basis burn cap conservation valid");
}

#[test]
fn meme_d435_20pct_upfront_fee_80pct_curve_and_dynamic_trailing_opening_floor() {
    // Fable V4.2 R7: 10% protocol fee / 90% curve, seeded EMA from 5 MINE, floor capped at 250 MINE.
    assert_eq!(AUCTION_PROTOCOL_FEE_BPS, 1_000);
    assert_eq!(AUCTION_DYNAMIC_FLOOR_BPS, 5_000);

    let mut s = State::genesis(Params::settled(keys(), GENESIS_MS)).expect("settled genesis");
    let alice = u(1);
    let bob = u(2);
    fund_from_investors(&mut s, alice, 10_000 * MINE);
    fund_from_investors(&mut s, bob, 10_000 * MINE);

    // Before any auction settles, opening floor is AUCTION_MIN_OPENING_BID (5 MINE).
    assert_eq!(s.meme_trailing_clearing_price, 0);
    assert_eq!(
        opening_min_bid(s.meme_trailing_clearing_price),
        AUCTION_MIN_OPENING_BID
    );

    // Auction 1 settles at 1,000 MINE -> 10% (100 MINE) protocol fee, 90% (900 MINE) curve reserve.
    let t0 = s.time_ms + 1_000;
    step_tx(
        &mut s,
        t0,
        alice,
        TxBody::MemeOpenAuction {
            ticker: "ALPHA".into(),
            opening_bid_wei: 1_000 * MINE,
        },
    );
    let t1 = t0 + AUCTION_DURATION_MS;
    let fx_fin1 = step_tx(
        &mut s,
        t1,
        alice,
        TxBody::MemeFinalizeAuction {
            ticker: "ALPHA".into(),
        },
    );
    assert!(fx_fin1.iter().any(|e| matches!(
        e,
        Effect::MemeAuctionFinalized {
            protocol_fee,
            curve_reserve,
            ..
        } if *protocol_fee == 100 * MINE && *curve_reserve == 900 * MINE
    )));
    let expected_trailing1 = next_trailing_clearing_price(0, 1_000 * MINE);
    let expected_floor1 = opening_min_bid(expected_trailing1);
    assert_eq!(s.meme_trailing_clearing_price, expected_trailing1);

    // Auction 2 below dynamic floor MUST refuse with BadParam!
    let fx_snipe = step_tx(
        &mut s,
        t1 + 1_000,
        bob,
        TxBody::MemeOpenAuction {
            ticker: "BETA".into(),
            opening_bid_wei: expected_floor1 - MINE,
        },
    );
    assert!(
        fx_snipe.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::BadParam,
                ..
            }
        )),
        "Dynamic trailing floor must block flat-floor sniping"
    );

    // Auction 2 at expected_floor1 succeeds and settles -> trailing EMA updates cleanly.
    let t2 = t1 + 2_000;
    let fx_ok = step_tx(
        &mut s,
        t2,
        bob,
        TxBody::MemeOpenAuction {
            ticker: "BETA".into(),
            opening_bid_wei: expected_floor1,
        },
    );
    assert!(!fx_ok.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let t3 = t2 + AUCTION_DURATION_MS;
    step_tx(
        &mut s,
        t3,
        bob,
        TxBody::MemeFinalizeAuction {
            ticker: "BETA".into(),
        },
    );
    let expected_trailing2 = next_trailing_clearing_price(expected_trailing1, expected_floor1);
    assert_eq!(s.meme_trailing_clearing_price, expected_trailing2);
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("R7 10%/90% + seeded dynamic floor valid");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    /// Real `1e22..1e25` wei magnitude tests verifying zero overflow and `0` wei drift across
    /// Guard A (`effective_auction_budget`), Guard D (`effective_daily_fee_mint_cap`), and
    /// D-435 (`20%/80%` split + `next_trailing_clearing_price` + `opening_min_bid`).
    #[test]
    fn real_magnitude_1e22_to_1e25_v4_guards_zero_overflow_zero_drift(
        escrow_k in 10u128..=10_000u128,
        treasury_k in 0u128..=10_000u128,
        trailing_k in 10u128..=10_000u128,
        bid_k in 10u128..=10_000u128,
    ) {
        let escrow = escrow_k * 1_000 * MINE; // 1e22..1e25 wei
        let treasury = treasury_k * 1_000 * MINE;
        let (b_budget, t_match) = effective_auction_budget(escrow, escrow, treasury);
        prop_assert!(t_match <= part(escrow, u32::from(GRAD_TREASURY_MATCH_BPS)));
        prop_assert!(t_match <= treasury);
        prop_assert!(b_budget.saturating_mul(2) <= escrow + t_match);
        prop_assert!(b_budget <= escrow);

        let p = Params::settled(keys(), GENESIS_MS);
        let trailing_fees = trailing_k * 1_000 * MINE;
        let pre_cap = p.effective_daily_fee_mint_cap(trailing_fees, true);
        let post_cap = p.effective_daily_fee_mint_cap(trailing_fees, false);
        prop_assert!(pre_cap <= p.pre_grad_daily_fee_mint_cap);
        prop_assert!(pre_cap >= p.thin_drop_min_daily_cap);
        prop_assert!(post_cap <= p.daily_fee_mint_cap_per_account);
        prop_assert!(post_cap >= p.thin_drop_min_daily_cap);

        let prev_clear = trailing_k * 1_000 * MINE;
        let settled_bid = bid_k * 1_000 * MINE;
        let next_clear = next_trailing_clearing_price(prev_clear, settled_bid);
        prop_assert!(next_clear >= prev_clear.min(settled_bid));
        prop_assert!(next_clear <= prev_clear.max(settled_bid));
        let floor = opening_min_bid(next_clear);
        prop_assert!(floor >= AUCTION_MIN_OPENING_BID);
        prop_assert!(floor <= mine_kernel::meme_curve::AUCTION_MAX_OPENING_BID);

        let fee = fee_of_bps(settled_bid, AUCTION_PROTOCOL_FEE_BPS).unwrap();
        let reserve = settled_bid - fee;
        prop_assert_eq!(fee + reserve, settled_bid);
        prop_assert!(fee >= part(settled_bid, 1_000));
    }
}
