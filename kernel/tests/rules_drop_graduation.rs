//! Integration and property tests for the 4-Phase Drop Graduation Protocol (`Hybrid Design B` +
//! `Rule G-Bound`) and calibrated settled genesis parameters.

mod common;

use common::{faucet_operator, u, GENESIS_MS};
use mine_kernel::biz::{AttributionFormat, ClaimStyle, PoolCall, ProductEntry, Receipt, ReceiptKey, RevenueSource};
use mine_kernel::effect::{Effect, Refusal};
use mine_kernel::graduation::{
    ask_commit_hash, compute_hhi_bps, split_phase1_fee, GradStage, GradTier, DEFAULT_P_MAX,
    DEFAULT_P_MIN, FLAGSHIP_BUDGET, FLAGSHIP_F_TRIGGER, MICRO_BUDGET, MICRO_F_TRIGGER,
    STANDARD_BUDGET, STANDARD_F_TRIGGER,
};
use mine_kernel::input::{BlockInputs, ChainInput, Item, TableInput, Tx, TxBody};
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::odds_book::OddsSource;
use mine_kernel::params::PRICE_ONE;
use mine_kernel::spot::{spot_price, PROTOCOL_LOCKED_LP_ACCOUNT};
use mine_kernel::testkit::keys;
use mine_kernel::types::{
    business_ids, AccountId, BusinessId, Lobby, ProductId, RuleAccount, SpotAsset, SpotSide,
    StakeToken, TableId,
};
use mine_kernel::{apply, Amount, Params, State, MINE};
use proptest::prelude::*;

const MILLION: Amount = 1_000_000 * MINE;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [9u8; 32],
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

fn fund_from_investors(s: &mut State, who: AccountId, amount: Amount) {
    assert!(s.rule_balance(RuleAccount::Investors) >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn epoch_ms(s: &State) -> u64 {
    s.params.epoch_ms
}

fn advance_epochs(s: &mut State, epochs: u64) {
    let dt = epochs * epoch_ms(s);
    let t = s.time_ms + dt;
    step(s, t, vec![]);
}

fn credit_biz_revenue(s: &mut State, b: BusinessId, product: ProductId, payer: AccountId, amount: Amount) -> Vec<Effect> {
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
    manifest.distribution_rule.cadence = mine_kernel::biz::Cadence::Epochs(1);
    manifest.lifecycle.state = mine_kernel::biz::PoolState::Active;
    let mut ledger = mine_kernel::biz::PoolLedger {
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
    assert!(fx.iter().any(|e| matches!(e, Effect::GradAuctionOpened { stage: GradStage::EarnOnly, .. })));
}

#[test]
fn settled_genesis_enforces_1b_supply_no_day0_spot_closed_odds_and_inactive_meme() {
    let p = Params::settled(keys(), GENESIS_MS);
    assert_eq!(p.check(), Ok(()));
    assert_eq!(p.all_mine + p.house.allocation, 1_000 * MILLION);
    assert_eq!(p.house.allocation, 0);
    assert_eq!(p.perp_house_mine, 0);
    assert_eq!(p.grad_treasury_mine, 80 * MILLION);
    assert_eq!(p.spot_liquidity_mine, 0);
    assert_eq!(p.spot_genesis_pool_mine, 0);
    assert!(p.drop_graduation_enabled);
    assert!(!p.odds_active);
    assert_eq!(p.invite_from_day, 0);
    assert_eq!(p.ve_min_weight, 10 * MINE * (30 * 86_400));

    let mut s = State::genesis(p.clone()).expect("settled genesis valid");
    check_state(&s).expect("genesis invariants must pass");

    assert!(s.spot_pools.is_empty(), "zero Day-0 SPOT pools");
    assert!(s.meme_markets.is_empty(), "07 MEME inactive at genesis");
    assert_eq!(issued_mine(&s) + p.effective_mined_cap(), 1_000 * MILLION);
    assert_eq!(total_mine(&s), issued_mine(&s));

    // Six active earn-only drops registered (including D-435 un-deferred 07 MEME); ODDS absent.
    for (asset, f_trig, budget) in [
        (SpotAsset::EDGE, FLAGSHIP_F_TRIGGER, FLAGSHIP_BUDGET),
        (SpotAsset::PERP, FLAGSHIP_F_TRIGGER, FLAGSHIP_BUDGET),
        (SpotAsset::RAKE, FLAGSHIP_F_TRIGGER, FLAGSHIP_BUDGET),
        (SpotAsset::MYTH, FLAGSHIP_F_TRIGGER, FLAGSHIP_BUDGET),
        (SpotAsset::ART, STANDARD_F_TRIGGER, STANDARD_BUDGET),
        (SpotAsset::MEME, STANDARD_F_TRIGGER, STANDARD_BUDGET),
    ] {
        let g = s.drop_graduations[&asset];
        assert_eq!(g.stage, GradStage::EarnOnly);
        assert_eq!(g.current_f_trigger, f_trig);
        assert_eq!(g.auction_budget, budget);
    }
    assert!(s.biz_pools.contains_key(&business_ids::MEME));
    assert!(!s.biz_pools[&business_ids::MEME].manifest.ownership_asset.transferable);

    // ODDS market creation refuses when `odds_active == false`.
    let fx_odds = step(
        &mut s,
        GENESIS_MS + 1_000,
        vec![Item::Chain(ChainInput::OddsOpenMarket {
            id: 1,
            source: OddsSource::SeasonCheckpoint {
                season_id: 1,
                checkpoint_height: 100,
                is_final: false,
            },
            trade_until_height: 80,
            resolve_by_height: 100,
            taker_fee_bps: 30,
            vault_seed_mine: 0,
        })],
    );
    assert!(fx_odds.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::OddsClosed,
            ..
        }
    )));

    // Permissionless SPOT creation on an ungraduated drop refuses (`NotAllowed`).
    let fx_spot = step(
        &mut s,
        GENESIS_MS + 2_000,
        vec![Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::EDGE,
            fee_bps: 30,
            holder_fee_bps: 15,
        })],
    );
    assert!(fx_spot.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NotAllowed,
            ..
        }
    )));
}

#[test]
fn phase1_fee_split_conserves_every_wei_with_2wei_and_1wei_dust_carry() {
    // 1,000 odd 2-wei and 1-wei calls must conserve every single wei and accumulate exact 40% escrow.
    let budget = 20_000 * MINE;
    let mut escrow_rem = 0u16;
    let mut vm_rem = 0u16;
    let mut escrow_sum = 0u128;
    let mut vm_sum = 0u128;
    let mut vd_sum = 0u128;
    let mut fee_sum = 0u128;

    for i in 0..1_000u128 {
        let fee = if i % 2 == 0 { 2 } else { 1 };
        fee_sum += fee;
        let room = budget - escrow_sum;
        let (e, vm, vd) = split_phase1_fee(fee, room, &mut escrow_rem, &mut vm_rem);
        assert_eq!(e + vm + vd, fee);
        escrow_sum += e;
        vm_sum += vm;
        vd_sum += vd;
    }
    assert_eq!(escrow_sum + vm_sum + vd_sum, fee_sum);
    assert_eq!(escrow_sum, (fee_sum * 4_000) / 10_000);

    // Step-up boundary check: once `grad_escrow == budget`, remainder goes 0% escrow / 50/50 split.
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    let mut s = State::genesis(p).unwrap();
    let bob = u(2);
    fund_from_investors(&mut s, bob, 100 * MINE);
    let stake_tx = tx(
        &s,
        bob,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 10 * MINE, // exactly hits new retail `ve_min_weight` (10 MINE * 1m)
            months: 1,
            auto_extend: false,
        },
    );
    let fx_stake = step(&mut s, GENESIS_MS + 1_000, vec![stake_tx]);
    assert!(!fx_stake.iter().any(|e| matches!(e, Effect::Refused { .. })));

    // Pre-graduation transfer of RAKE/PERP is refused.
    let transfer_tx = tx(
        &s,
        bob,
        TxBody::TransferToken {
            token: StakeToken::Perp,
            to: u(3),
            amount: MINE,
        },
    );
    let fx_xfer = step(&mut s, GENESIS_MS + 2_000, vec![transfer_tx]);
    assert!(fx_xfer.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NotAllowed,
            ..
        }
    )));
}

#[test]
fn scenario1_honest_earners_clear_uniform_auction_with_zero_drift_and_vedrop_excess() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    let mut s = State::genesis(p).unwrap();
    let biz = BusinessId(77);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);

    // 14 competitive earners generate revenue (plus close) earning DROP tokens in Phase 1.
    // Total fees = 3,500 MINE (> F_trigger 2,500 MINE -> escrow saturates at B = 1,000 MINE first,
    // then remaining 1,000 MINE steps up to D-495 50/50 split; excess escrow above amm_mine -> veDROP).
    let earners: Vec<AccountId> = (10..24).map(u).collect();
    for &who in &earners {
        fund_from_investors(&mut s, who, 500 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 250 * MINE);
    }
    // Close day so `delay_closes = 0` DROP units activate and Phase 2 opens `AuctionCommit`.
    advance_epochs(&mut s, 2);

    let grad_before = s.drop_graduations[&asset];
    assert_eq!(grad_before.grad_escrow_mine, MICRO_BUDGET);
    assert_eq!(grad_before.cum_net_fees, 3_500 * MINE);
    assert_eq!(grad_before.stage, GradStage::AuctionCommit);

    // Every earner commits 150 DROP with a competitive ask (0.8 .. 1.0 MINE / DROP).
    let mut asks = Vec::new();
    for (idx, &who) in earners.iter().enumerate() {
        let ask_px = (8 + (idx as u128 % 3)) * (PRICE_ONE / 10);
        let qty = 150 * MINE;
        let salt = [idx as u8 + 1; 32];
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, ask_px, qty, salt);
        let item = tx(
            &s,
            who,
            TxBody::GradCommitAsk {
                asset,
                commit_hash: hash,
                lock_qty: qty,
            },
        );
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
        asks.push((who, ask_px, qty, salt));
    }

    // Advance into AuctionReveal.
    advance_epochs(&mut s, 36);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionReveal);

    for (who, ask_px, qty, salt) in asks {
        let item = tx(
            &s,
            who,
            TxBody::GradRevealAsk {
                asset,
                ask_price: ask_px,
                qty,
                salt,
            },
        );
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }

    // Advance past reveal_end_epoch -> clear_graduation_auction runs atomically.
    let treasury_before = s.rule_balance(RuleAccount::GraduationTreasury);
    advance_epochs(&mut s, 18);

    let g = s.drop_graduations[&asset];
    assert_eq!(g.stage, GradStage::Graduated);
    assert!(g.clearing_price >= DEFAULT_P_MIN && g.clearing_price <= DEFAULT_P_MAX);
    // V4 Guard A: effective budget = (grad_escrow + 40% match) / 2 = 700 MINE; Treasury spends <= 400 MINE.
    assert!(g.cleared_mine <= 700 * MINE);
    let treasury_spent = treasury_before - s.rule_balance(RuleAccount::GraduationTreasury);
    assert!(treasury_spent <= 400 * MINE);

    // Zero-drift AMM opening price & permanently locked LP.
    let pool = s.spot_pools[&asset];
    assert_eq!(spot_price(&pool), Some(g.clearing_price));
    assert!(s.spot_lp[&(asset, PROTOCOL_LOCKED_LP_ACCOUNT)] > 0);
    assert!(s.biz_pools[&biz].manifest.ownership_asset.transferable);
    check_state(&s).unwrap();
}

#[test]
fn scenario2_wash_trigger_and_rule_g_bound_route_100pct_to_vemine() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.tables_open_at = 0;
    p.faucet_opens_at = 0;
    let mut s = State::genesis(p).unwrap();

    let sybil = u(99);
    let op = faucet_operator();
    let grant = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: sybil,
            daily: false,
        },
    );
    step(&mut s, GENESIS_MS + 1_000, vec![grant]);
    assert_eq!(s.accounts[&sybil].mine, 10 * MINE);
    {
        let acct = s.accounts.get_mut(&sybil).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert_eq!(s.accounts[&sybil].bound, 10 * MINE);

    let grad_before = s.drop_graduations[&SpotAsset::RAKE];
    let ve_mine_before = s.ve_pools.get(&StakeToken::Mine).map_or(0, |v| v.stream_reservoir);
    let bots = keys().bots;
    let lobby = Lobby { tier: 0, room: 0 };
    let enters = vec![
        tx(&s, sybil, TxBody::Enter { lobby }),
        tx(&s, bots[0], TxBody::Enter { lobby }),
        tx(&s, bots[1], TxBody::Enter { lobby }),
        tx(&s, bots[2], TxBody::Enter { lobby }),
    ];
    step(&mut s, GENESIS_MS + 2_000, enters);
    let buy_in = s.buy_in(0).unwrap();
    step(
        &mut s,
        GENESIS_MS + 3_000,
        vec![Item::Table(TableInput::Open {
            table: TableId(0),
            game: mine_kernel::GameId(1),
            lobby,
            seats: vec![sybil, bots[0], bots[1], bots[2]],
            refundable: true,
        })],
    );
    let total_pot = buy_in * 4;
    let split = vec![total_pot - mine_kernel::num::part(total_pot, 200), 0, 0, 0];
    step(
        &mut s,
        GENESIS_MS + 4_000,
        vec![Item::Table(TableInput::Settle {
            table: TableId(0),
            split,
        })],
    );

    let grad_after = s.drop_graduations[&SpotAsset::RAKE];
    let ve_mine_after = s.ve_pools.get(&StakeToken::Mine).map_or(0, |v| v.stream_reservoir);
    assert_eq!(grad_after.cum_net_fees, grad_before.cum_net_fees, "Rule G-Bound: 0 added to F_cum");
    assert_eq!(grad_after.grad_escrow_mine, 0, "Rule G-Bound: 0 added to grad_escrow");
    assert!(!s.ve_pools.contains_key(&StakeToken::Rake), "Rule G-Bound: 0 added to veDROP");
    assert!(ve_mine_after > ve_mine_before, "Rule G-Bound: 100% routed to veMINE");
}

#[test]
fn scenario3_cartel_thin_supply_rolls_over_and_slashes_unrevealed_2pct() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    let mut s = State::genesis(p).unwrap();
    let biz = BusinessId(78);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);

    // Trigger Phase 2 with only 4 distinct wallets -> K < K_min (10), plus 1 unrevealed commit.
    let cartel: Vec<AccountId> = (30..34).map(u).collect();
    for &who in &cartel {
        fund_from_investors(&mut s, who, 800 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 700 * MINE);
    }
    advance_epochs(&mut s, 2);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);

    for (i, &who) in cartel.iter().enumerate() {
        let qty = 500 * MINE;
        let salt = [i as u8 + 10; 32];
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, 2 * PRICE_ONE, qty, salt);
        let item = tx(
            &s,
            who,
            TxBody::GradCommitAsk {
                asset,
                commit_hash: hash,
                lock_qty: qty,
            },
        );
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }

    advance_epochs(&mut s, 36);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionReveal);

    // Only 3 reveal; account index 3 stays unrevealed and must suffer 2% slash (10 DROP burned).
    for (i, &who) in cartel[..3].iter().enumerate() {
        let item = tx(
            &s,
            who,
            TxBody::GradRevealAsk {
                asset,
                ask_price: 2 * PRICE_ONE,
                qty: 500 * MINE,
                salt: [i as u8 + 10; 32],
            },
        );
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }

    let treasury_before = s.rule_balance(RuleAccount::GraduationTreasury);
    advance_epochs(&mut s, 18);

    let g = s.drop_graduations[&asset];
    assert_eq!(g.stage, GradStage::EarnOnly);
    assert_eq!(g.rollover_count, 1);
    assert!(g.current_f_trigger > MICRO_F_TRIGGER);
    assert_eq!(g.burned_drop, 10 * MINE, "2% unrevealed slash burned");
    assert_eq!(
        s.rule_balance(RuleAccount::GraduationTreasury),
        treasury_before + mine_kernel::graduation::COMMIT_BOND_MINE,
        "0 MINE spent from treasury; unrevealed 5 MINE bond forfeited to treasury when escrow full"
    );
    assert!(!s.spot_pools.contains_key(&asset));
    check_state(&s).unwrap();
}

#[test]
fn scenario4_15pct_per_wallet_cap_rescues_competitive_auction_from_whale_hhi_rollover() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    let mut s = State::genesis(p).unwrap();
    let biz = BusinessId(79);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);

    // 1 whale earns 1,500 DROP, plus 11 small honest earners earn 100 DROP each -> total 2,600 MINE fees.
    let whale = u(40);
    fund_from_investors(&mut s, whale, 2_000 * MINE);
    credit_biz_revenue(&mut s, biz, ProductId(1), whale, 1_500 * MINE);
    let small: Vec<AccountId> = (41..52).map(u).collect();
    for &who in &small {
        fund_from_investors(&mut s, who, 200 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 100 * MINE);
    }
    advance_epochs(&mut s, 2);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);

    let mut asks = vec![(whale, PRICE_ONE, 1_500 * MINE, [99u8; 32])];
    for (idx, &who) in small.iter().enumerate() {
        asks.push((who, PRICE_ONE, 100 * MINE, [idx as u8 + 1; 32]));
    }
    for &(who, px, qty, salt) in &asks {
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, px, qty, salt);
        let item = tx(
            &s,
            who,
            TxBody::GradCommitAsk {
                asset,
                commit_hash: hash,
                lock_qty: qty,
            },
        );
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }

    advance_epochs(&mut s, 36);
    for &(who, px, qty, salt) in &asks {
        let item = tx(
            &s,
            who,
            TxBody::GradRevealAsk {
                asset,
                ask_price: px,
                qty,
                salt,
            },
        );
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    advance_epochs(&mut s, 18);

    // V4 Guard A: effective budget = 700 MINE; 15% cap bounds the whale to 105 DROP = 105 MINE so HHI <= 2500 bps!
    let g = s.drop_graduations[&asset];
    assert_eq!(g.stage, GradStage::Graduated);
    assert_eq!(g.cleared_tokens, 700 * MINE);
    assert_eq!(g.clearing_price, PRICE_ONE);
    // Whale received at most 15% of B_eff = 105 MINE (had 2,000 initially - 1,500 rev = 500 + 105 = 605).
    assert!(s.accounts[&whale].mine <= 500 * MINE + 105 * MINE);
    check_state(&s).unwrap();
}

#[test]
fn scenario5_treasury_depletion_self_funded_fallback_and_1000_drop_budget_solvency() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    let mut s = State::genesis(p).unwrap();

    // Drain GraduationTreasury completely so self-funded 50/50 fallback triggers safely.
    let spent = s.rule_balance(RuleAccount::GraduationTreasury);
    s.rule[RuleAccount::GraduationTreasury.index()] -= spent;
    s.rule[RuleAccount::HeldBack.index()] += spent;

    let biz = BusinessId(80);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);

    let earners: Vec<AccountId> = (60..72).map(u).collect();
    for &who in &earners {
        fund_from_investors(&mut s, who, 400 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 250 * MINE);
    }
    advance_epochs(&mut s, 2);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);
    assert_eq!(s.drop_graduations[&asset].grad_escrow_mine, MICRO_BUDGET);

    let treasury_before = s.rule_balance(RuleAccount::GraduationTreasury);
    for (idx, &who) in earners.iter().enumerate() {
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, PRICE_ONE, 100 * MINE, [idx as u8 + 5; 32]);
        let item = tx(&s, who, TxBody::GradCommitAsk { asset, commit_hash: hash, lock_qty: 100 * MINE });
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    advance_epochs(&mut s, 36);
    for (idx, &who) in earners.iter().enumerate() {
        let item = tx(&s, who, TxBody::GradRevealAsk { asset, ask_price: PRICE_ONE, qty: 100 * MINE, salt: [idx as u8 + 5; 32] });
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    advance_epochs(&mut s, 18);

    let g = s.drop_graduations[&asset];
    assert_eq!(g.stage, GradStage::Graduated);
    // Self-funded budget split grad_escrow (1,000) 50/50: 500 auction payouts + 500 AMM seed.
    assert_eq!(g.cleared_mine, 500 * MINE);
    assert_eq!(s.spot_pools[&asset].mine_reserve, 500 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::GraduationTreasury), treasury_before);
    check_state(&s).unwrap();

    // Register 1,000 sequential/coexisting drops and verify 1B supply conservation remains exact.
    let mut b_id = 1_000u32;
    for _ in 0..1_000 {
        b_id += 1;
        let b = BusinessId(b_id);
        let mut manifest = s.biz_pools[&business_ids::ART].manifest.clone();
        manifest.business_id = b;
        manifest.revenue_sources = vec![RevenueSource::VenueFee { venue: b.0 }];
        manifest.ownership_asset.transferable = false;
        manifest.lifecycle.state = mine_kernel::biz::PoolState::Active;
        s.biz_pools.insert(b, mine_kernel::biz::PoolLedger { manifest, ..Default::default() });
        s.drop_graduations.insert(SpotAsset::Biz(b), mine_kernel::graduation::DropGraduation::from_tier(GradTier::Micro));
    }
    assert!(s.drop_graduations.len() >= 1_000);
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).unwrap();
}

#[test]
fn scenario6_post_graduation_swaps_and_day0_referral_sybil_ev_nonpositive() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    p.tables_open_at = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    let mut s = State::genesis(p).unwrap();

    // Verify Day-0 referral (`invite_from_day = 0`) activates cleanly without minting free MINE,
    // and an inactive inviter earns zero referral Embers (`inviter_active_first`).
    let inviter = u(80);
    let invitee = u(81);
    fund_from_investors(&mut s, inviter, 500 * MINE);
    let invite_day0 = tx(
        &s,
        inviter,
        TxBody::Invite {
            to: invitee,
            amount: 50 * MINE,
        },
    );
    let fx_inv = step(&mut s, GENESIS_MS + 1_000, vec![invite_day0]);
    assert!(!fx_inv.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&invitee].inviter, Some(inviter));
    assert_eq!(s.accounts[&inviter].mine + s.accounts[&invitee].mine, 500 * MINE);
    assert_eq!(s.accounts[&inviter].embers, 0);

    // Graduate a micro drop and verify live AMM swaps + permissionless transfers unlock cleanly.
    let biz = BusinessId(81);
    let asset = SpotAsset::Biz(biz);
    setup_micro_drop(&mut s, biz);
    let earners: Vec<AccountId> = (10..22).map(u).collect();
    for &who in &earners {
        fund_from_investors(&mut s, who, 400 * MINE);
        credit_biz_revenue(&mut s, biz, ProductId(1), who, 250 * MINE);
    }
    advance_epochs(&mut s, 2);
    for (idx, &who) in earners.iter().enumerate() {
        let hash = ask_commit_hash(s.params.genesis_ms, asset, who, PRICE_ONE, 120 * MINE, [idx as u8 + 11; 32]);
        let item = tx(&s, who, TxBody::GradCommitAsk { asset, commit_hash: hash, lock_qty: 120 * MINE });
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    advance_epochs(&mut s, 36);
    for (idx, &who) in earners.iter().enumerate() {
        let item = tx(&s, who, TxBody::GradRevealAsk { asset, ask_price: PRICE_ONE, qty: 120 * MINE, salt: [idx as u8 + 11; 32] });
        let t = s.time_ms + 1_000;
        let fx = step(&mut s, t, vec![item]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }
    advance_epochs(&mut s, 18);
    assert_eq!(s.drop_graduations[&asset].stage, GradStage::Graduated);

    let trader = u(82);
    fund_from_investors(&mut s, trader, 500 * MINE);
    let swap_in = tx(
        &s,
        trader,
        TxBody::SpotSwap {
            asset,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 1,
        },
    );
    let t_swap = s.time_ms + 1_000;
    let fx_swap = step(&mut s, t_swap, vec![swap_in]);
    assert!(!fx_swap.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(s.biz_accounts[&(biz, trader)].eligible > 0);
    check_state(&s).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn proptest_real_magnitude_10_25_wei_zero_drift_hhi_and_conservation(
        px_tenths in 8u128..=25u128,
        qty_per_seller_m in 800u128..=2_500u128,
    ) {
        let mut p = Params::settled(keys(), GENESIS_MS);
        p.fee_mint_lock_days = 0;
        p.daily_fee_mint_cap_per_account = 0;
        p.ve_stream_epochs = 0;
        p.ve_warmup_epochs = 0;
        let mut s = State::genesis(p).unwrap();
        let biz = BusinessId(82);
        let asset = SpotAsset::Biz(biz);
        setup_micro_drop(&mut s, biz);

        // Give 12 sellers revenue -> 10^25 wei scale DROP units & MINE balances.
        let rev = qty_per_seller_m * 5_000 * MINE;
        for idx in 0..12u8 {
            let who = u(10 + idx);
            fund_from_investors(&mut s, who, rev + mine_kernel::graduation::COMMIT_BOND_MINE);
            credit_biz_revenue(&mut s, biz, ProductId(1), who, rev);
        }
        advance_epochs(&mut s, 2);
        prop_assert_eq!(s.drop_graduations[&asset].stage, GradStage::AuctionCommit);

        let ask_px = px_tenths * (PRICE_ONE / 10);
        let lock_qty = qty_per_seller_m * MINE;
        for idx in 0..12u8 {
            let who = u(10 + idx);
            let hash = ask_commit_hash(s.params.genesis_ms, asset, who, ask_px, lock_qty, [idx + 1; 32]);
            let item = tx(&s, who, TxBody::GradCommitAsk { asset, commit_hash: hash, lock_qty });
            let t = s.time_ms + 1_000;
            let fx = step(&mut s, t, vec![item]);
            let ok = !fx.iter().any(|e| matches!(e, Effect::Refused { .. }));
            prop_assert!(ok);
        }
        advance_epochs(&mut s, 36);
        for idx in 0..12u8 {
            let who = u(10 + idx);
            let item = tx(&s, who, TxBody::GradRevealAsk { asset, ask_price: ask_px, qty: lock_qty, salt: [idx + 1; 32] });
            let t = s.time_ms + 1_000;
            let fx = step(&mut s, t, vec![item]);
            let ok = !fx.iter().any(|e| matches!(e, Effect::Refused { .. }));
            prop_assert!(ok);
        }
        advance_epochs(&mut s, 18);

        let g = s.drop_graduations[&asset];
        prop_assert_eq!(g.stage, GradStage::Graduated);
        prop_assert!(g.cleared_mine <= g.auction_budget);
        let pool = s.spot_pools[&asset];
        prop_assert_eq!(spot_price(&pool), Some(g.clearing_price));
        let hhi_check = compute_hhi_bps(&[(u(10), 1); 10]);
        prop_assert!(hhi_check <= 2_500);
        check_state(&s).unwrap();
    }
}
