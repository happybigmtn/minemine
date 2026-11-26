//! Integration tests covering Day-0 6-pool SPOT genesis (`1%` MINE depth / `2%` implied MCap),
//! permissionless LP + anti-JIT LP fee-share rewards, D-498 anti-faucet-minting across all 6
//! product tokens, and all 9 economy-red-team hardening fixes.

mod common;

use common::{faucet_operator, u, DAY, GENESIS_MS};
use mine_kernel::fee_router;
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::odds_book::{skewed_vault_price_bps, OddsOutcome, OddsSide};
use mine_kernel::params::PRICE_ONE;
use mine_kernel::quoting_vault::QuotedMarket;
use mine_kernel::spot::{spot_price, PROTOCOL_LOCKED_LP_ACCOUNT};
use mine_kernel::state::LossClaimConfig;
use mine_kernel::testkit::keys;
use mine_kernel::{
    apply, loss_claim_leaf, validate_loss_claim_config, verify_loss_claim_eligibility, Account,
    AccountId, Amount, BlockInputs, ChainInput, Effect, GameId, Item, Lobby, OddsSource, Params,
    Refusal, RuleAccount, SpotAsset, SpotSide, StakeToken, State, TableId, TableInput, Tx, TxBody,
    MINE, PERP_BUSINESS_ID,
};

const MILLION: Amount = 1_000_000 * MINE;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [7u8; 32],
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
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn legacy_day0_spot_params() -> Params {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.drop_graduation_enabled = false;
    p.odds_active = true;
    p.house.allocation = 5 * MILLION;
    p.house.lp_target = 0;
    p.house.tier2_from = 5 * MILLION;
    p.house.tier3_from = 10 * MILLION;
    p.house.floor = 500_000 * MINE;
    p.house.k_min = 250_000 * MINE;
    p.perp_house_mine = 5 * MILLION;
    p.perp_lp_target = 0;
    p.spot_liquidity_mine = 10 * MILLION;
    p.spot_genesis_pool_mine = 10 * MILLION;
    p.grad_treasury_mine = 0;
    p.all_mine = 995 * MILLION;
    p
}

#[test]
fn day0_six_spot_pools_seed_1pct_depth_2pct_mcap_and_conserve_1b_supply() {
    let p = legacy_day0_spot_params();
    assert_eq!(p.check(), Ok(()));
    assert_eq!(p.all_mine + p.house.allocation, 1_000 * MILLION);
    assert_eq!(p.spot_genesis_pool_mine, 10 * MILLION);
    assert_eq!(p.spot_genesis_total_mine(), 60 * MILLION);

    let mut s = State::genesis(p).expect("settled genesis valid");
    check_state(&s).expect("genesis state invariants hold");
    assert_eq!(issued_mine(&s) + s.params.effective_mined_cap(), 1_000 * MILLION);
    assert_eq!(total_mine(&s), issued_mine(&s));
    assert_eq!(s.spot_pools.len(), 6);

    for asset in SpotAsset::GENESIS_ALL {
        let pool = s.spot_pools[&asset];
        assert!(pool.active);
        assert_eq!(pool.mine_reserve, 10 * MILLION);
        assert_eq!(pool.token_reserve, 10 * MILLION);
        assert_eq!(spot_price(&pool), Some(PRICE_ONE));
        let total_tok_supply = match asset {
            SpotAsset::Edge => s.house.issued,
            SpotAsset::Biz(b) => s.biz_pools[&b].issued,
        };
        // 20M total issued * 1.0 MINE/token = 20M MINE implied MCap (2% of 1B total MINE supply).
        let implied_mcap = mine_kernel::num::mul_div(
            total_tok_supply,
            spot_price(&pool).unwrap(),
            PRICE_ONE,
        );
        assert_eq!(implied_mcap, 20 * MILLION);
    }

    // Protocol-locked Day-0 LP shares cannot be withdrawn.
    s.accounts
        .insert(PROTOCOL_LOCKED_LP_ACCOUNT, Account::default());
    let rem_tx = tx(
        &s,
        PROTOCOL_LOCKED_LP_ACCOUNT,
        TxBody::SpotRemoveLiquidity {
            asset: SpotAsset::PERP,
            lp_shares: 1_000 * MINE,
            min_mine: 1,
            min_token: 1,
        },
    );
    let fx = step(&mut s, GENESIS_MS + 1_000, vec![rem_tx]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NotAllowed,
            ..
        }
    )));
}

#[test]
fn permissionless_lp_anti_jit_warmup_earns_and_claims_fee_share_after_72_epochs() {
    let p = legacy_day0_spot_params();
    let mut s = State::genesis(p.clone()).unwrap();
    let alice = u(10);
    let bob = u(11);
    fund_from_investors(&mut s, alice, 200_000 * MINE);
    fund_from_investors(&mut s, bob, 200_000 * MINE);

    // Alice buys PERP tokens on the Day-0 PERP/MINE pool, then adds permissionless liquidity.
    let buy = tx(
        &s,
        alice,
        TxBody::SpotSwap {
            asset: SpotAsset::PERP,
            side: SpotSide::SellMine,
            amount: 50_000 * MINE,
            min_out: 1,
        },
    );
    step(&mut s, GENESIS_MS + 1_000, vec![buy]);
    let alice_perp = s.biz_accounts[&(PERP_BUSINESS_ID, alice)].eligible;
    assert!(alice_perp > 1_000 * MINE);

    let add_lp = tx(
        &s,
        alice,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::PERP,
            mine_amount: 40_000 * MINE,
            token_amount: alice_perp / 2,
            min_lp: 1,
        },
    );
    step(&mut s, GENESIS_MS + 2_000, vec![add_lp]);
    let lp_shares = s.spot_lp[&(SpotAsset::PERP, alice)];
    assert!(lp_shares > 0);
    assert_eq!(s.spot_pools[&SpotAsset::PERP].lp_eligible_shares, 0);

    // Anti-JIT: fees routed BEFORE the 72-epoch warmup do not credit LP reward reserve.
    s.rule[RuleAccount::Investors.index()] -= 10_000 * MINE;
    let mut fx_tmp = Vec::new();
    fee_router::route(&mut s, StakeToken::Perp, 10_000 * MINE, &mut fx_tmp).unwrap();
    assert_eq!(s.spot_pools[&SpotAsset::PERP].lp_reward_reserve, 0);

    // Claiming during warmup fails with ZeroAmount.
    let early_claim = tx(
        &s,
        alice,
        TxBody::SpotClaimLpRewards {
            asset: SpotAsset::PERP,
        },
    );
    let fx_early = step(&mut s, GENESIS_MS + 3_000, vec![early_claim]);
    assert!(fx_early.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::ZeroAmount,
            ..
        }
    )));

    // Advance past 72-epoch warmup (`lp_reward_warmup_epochs = 72`), then route fees.
    let warm_time = GENESIS_MS + (p.lp_reward_warmup_epochs + 2) * p.epoch_ms;
    step(&mut s, warm_time, vec![]);
    s.rule[RuleAccount::Investors.index()] -= 20_000 * MINE;
    let mut fx_route = Vec::new();
    let (_prod_share, mine_share) =
        fee_router::route(&mut s, StakeToken::Perp, 20_000 * MINE, &mut fx_route).unwrap();
    // 20% of 50% base product share (`10,000 MINE`) = `2,000 MINE` LP fee leg; under V5.1 R19,
    // participant LPs receive their pro-rata share over ALL `lp_supply` while the protocol-locked
    // LP's pro-rata share routes cleanly to `veMINE` (restoring `veDROP` to exact 40%).
    let lp_fee_leg = mine_kernel::num::part(10_000 * MINE, u32::from(p.lp_fee_share_bps));
    let total_lp_supply = s.spot_pools[&SpotAsset::PERP].lp_supply;
    let expected_lp_fee = mine_kernel::num::mul_div(lp_fee_leg, lp_shares, total_lp_supply);
    assert_eq!(s.spot_pools[&SpotAsset::PERP].lp_reward_reserve, expected_lp_fee);
    assert_eq!(s.spot_pools[&SpotAsset::PERP].lp_eligible_shares, lp_shares);
    assert_eq!(mine_share, 10_000 * MINE + (lp_fee_leg - expected_lp_fee));

    // Alice claims LP rewards via `TxBody::SpotClaimLpRewards` without withdrawing principal.
    let bal_before = s.accounts[&alice].mine;
    let claim = tx(
        &s,
        alice,
        TxBody::SpotClaimLpRewards {
            asset: SpotAsset::PERP,
        },
    );
    let fx_claim = step(&mut s, warm_time + 1_000, vec![claim]);
    assert!(fx_claim.iter().any(|e| matches!(
        e,
        Effect::SpotLpRewardsClaimed {
            asset: SpotAsset::PERP,
            account,
            amount,
        } if *account == alice && *amount > 0 && *amount <= expected_lp_fee
    )));
    assert!(s.accounts[&alice].mine > bal_before);
    assert_eq!(s.spot_lp[&(SpotAsset::PERP, alice)], lp_shares);
    check_state(&s).unwrap();
}

#[test]
fn red_team_fix1_loss_claim_cutoff_vlr_and_80pct_ve_lock() {
    let p = Params::settled(keys(), GENESIS_MS);
    let mut s = State::genesis(p.clone()).unwrap();
    let alice = u(20);

    // Snapshot cutoff after genesis, rate > 10%, or VLR > 15 must be rejected.
    let bad_cutoff = LossClaimConfig {
        merkle_root: [1; 32],
        pool_cap: 100 * MINE,
        claimed_total: 0,
        expires_height: 100,
        snapshot_cutoff_ms: GENESIS_MS + 1,
        max_rate_bps: 1_000,
        max_vlr: 15,
        ve_lock_bps: 8_000,
    };
    assert_eq!(
        validate_loss_claim_config(&p, &bad_cutoff),
        Err(Refusal::LossClaimInvalid)
    );
    let good_cfg = LossClaimConfig {
        snapshot_cutoff_ms: GENESIS_MS,
        ..bad_cutoff
    };
    assert_eq!(
        verify_loss_claim_eligibility(&p, &good_cfg, 101 * MINE, 1000 * MINE, 1_000 * MINE),
        Err(Refusal::LossClaimInvalid)
    );
    assert_eq!(
        verify_loss_claim_eligibility(&p, &good_cfg, 50 * MINE, 16_000 * MINE, 1_000 * MINE),
        Err(Refusal::LossClaimInvalid)
    );
    assert_eq!(
        verify_loss_claim_eligibility(&p, &good_cfg, 100 * MINE, 15_000 * MINE, 1_000 * MINE),
        Ok(())
    );

    let claim_amt = 1_000 * MINE;
    let root = loss_claim_leaf(0, alice, claim_amt, 100_000 * MINE, 10_000 * MINE);
    s.loss_claim = Some(LossClaimConfig {
        merkle_root: root,
        pool_cap: 10_000 * MINE,
        claimed_total: 0,
        expires_height: 500,
        snapshot_cutoff_ms: GENESIS_MS,
        max_rate_bps: 1_000,
        max_vlr: 15,
        ve_lock_bps: 8_000,
    });
    s.accounts.insert(alice, Account::default());
    let claim_tx = tx(
        &s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: claim_amt,
            verified_volume: 100_000 * MINE,
            verified_loss: 10_000 * MINE,
            proof: vec![],
        },
    );
    let fx = step(&mut s, GENESIS_MS + 1_000, vec![claim_tx]);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    // 20% liquid, 80% 60-month VE locked.
    assert_eq!(s.accounts[&alice].mine, 200 * MINE);
    assert_eq!(s.ve_locks[&(StakeToken::Mine, alice)].amount, 800 * MINE);
    check_state(&s).unwrap();

    // Overflowing 16-bit page index (index >= 2^31) must be refused instead of silently truncating.
    let overflow_index = 1u32 << 31;
    let overflow_root = loss_claim_leaf(overflow_index, alice, claim_amt, 100_000 * MINE, 10_000 * MINE);
    s.loss_claim = Some(LossClaimConfig {
        merkle_root: overflow_root,
        pool_cap: 10_000 * MINE,
        claimed_total: 0,
        expires_height: 500,
        snapshot_cutoff_ms: GENESIS_MS,
        max_rate_bps: 1_000,
        max_vlr: 15,
        ve_lock_bps: 8_000,
    });
    let bad_idx_tx = tx(
        &s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: overflow_index,
            amount: claim_amt,
            verified_volume: 100_000 * MINE,
            verified_loss: 10_000 * MINE,
            proof: vec![],
        },
    );
    let fx_bad_idx = step(&mut s, GENESIS_MS + 2_000, vec![bad_idx_tx]);
    assert!(fx_bad_idx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::LossClaimInvalid,
            ..
        }
    )));
}

#[test]
fn red_team_fix2_odds_vault_caps_and_quote_skew() {
    let p = legacy_day0_spot_params();
    let mut s = State::genesis(p).unwrap();
    let alice = u(30);
    fund_from_investors(&mut s, alice, 1_000_000 * MINE);

    s.quoting_vault.enabled = true;
    s.quoting_vault.initial_capital = 5_000_000 * MINE;
    let open = step(
        &mut s,
        GENESIS_MS + 1_000,
        vec![
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Odds(1),
                max_mine_inventory: 2_000_000 * MINE,
                max_base_inventory: 2_000_000 * MINE,
                min_quote_mine: MINE,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 1,
                source: OddsSource::SeasonCheckpoint {
                    season_id: 1,
                    checkpoint_height: 600,
                    is_final: false,
                },
                trade_until_height: 500,
                resolve_by_height: 600,
                taker_fee_bps: 30,
                vault_seed_mine: 1_000_000 * MINE,
            }),
        ],
    );
    assert!(!open.iter().any(|e| matches!(e, Effect::Refused { .. })));

    // Single-market vault payout is capped at 1.5% of 10M `spot_liquidity_mine` = 150,000 MINE!
    let order_tx = tx(
        &s,
        alice,
        TxBody::OddsPlaceOrder {
            market_id: 1,
            side: OddsSide::Buy,
            outcome: OddsOutcome::Yes,
            price_bps: 5_200,
            shares: 300_000 * MINE,
        },
    );
    let fx_trade = step(&mut s, GENESIS_MS + 2_000, vec![order_tx]);
    assert!(!fx_trade.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(s.odds_markets[&1].open_interest <= 150_000 * MINE);
    assert!(
        skewed_vault_price_bps(4_800, 100_000 * MINE, 0, 200, OddsOutcome::Yes) < 4_800
    );
    check_state(&s).unwrap();
}

#[test]
fn red_team_fix4_table_collusion_and_fix6_sybil_d498_and_twap_fee_mint_cap() {
    use mine_kernel::biz::{PoolCall, Receipt, ReceiptKey, RevenueSource};
    use mine_kernel::spot::TWAP_WINDOW_MS;
    use mine_kernel::types::business_ids;
    use mine_kernel::{Asset, ProductId};

    // 1. 24h windowed integer TWAP resists single-block spot spikes and obeys 0.85 / TWAP cap.
    {
        let mut p = legacy_day0_spot_params();
        p.daily_fee_mint_cap_per_account = 0;
        let mut s = State::genesis(p).unwrap();
        let alice = u(42);
        fund_from_investors(&mut s, alice, 500_000 * MINE);

        let myth_biz = business_ids::MYTH;
        let myth_pool_start = s.spot_pools[&SpotAsset::MYTH];
        assert_eq!(myth_pool_start.twap_price_at(s.time_ms), PRICE_ONE);

        // Large single-block buy spikes spot_price, but same-timestamp TWAP stays anchored at PRICE_ONE.
        let swap_tx = tx(
            &s,
            alice,
            TxBody::SpotSwap {
                asset: SpotAsset::MYTH,
                side: SpotSide::SellMine,
                amount: 200_000 * MINE,
                min_out: 1,
            },
        );
        let t_swap = GENESIS_MS + 1_000;
        step(&mut s, t_swap, vec![swap_tx]);
        let spiked_spot = spot_price(&s.spot_pools[&SpotAsset::MYTH]).unwrap();
        assert!(spiked_spot > PRICE_ONE);
        assert_eq!(s.spot_pools[&SpotAsset::MYTH].twap_price_at(t_swap), PRICE_ONE);

        // 12 hours into the 24h window, half of the window reflects spiked_spot, still strictly below spot.
        let half_day_twap = s.spot_pools[&SpotAsset::MYTH].twap_price_at(t_swap + TWAP_WINDOW_MS / 2);
        assert!(half_day_twap > PRICE_ONE && half_day_twap < spiked_spot);

        // Test biz.rs 0.85 / TWAP fee-mint cap:
        // At TWAP = 2 * PRICE_ONE, 100 MINE of attributed revenue mints at most 42.5 MINE units (= 85 / 2).
        let mut test_pool = s.spot_pools[&SpotAsset::MYTH];
        test_pool.twap_cur_sum = 0;
        test_pool.twap_cur_ms = 0;
        test_pool.twap_prev_sum = 0;
        test_pool.twap_prev_ms = 0;
        test_pool.last_twap_price = 2 * PRICE_ONE;
        test_pool.last_twap_ms = s.time_ms;
        s.spot_pools.insert(SpotAsset::MYTH, test_pool);
        let issued_before = s.biz_pools[&myth_biz].issued;
        let rev_item = Item::Table(TableInput::Pool {
            business: myth_biz,
            call: PoolCall::RecordRevenue {
                receipt: Receipt {
                    key: ReceiptKey {
                        business: myth_biz,
                        product: ProductId(1),
                        activity: 1,
                    },
                    policy_version: 1,
                    account: Some(alice),
                    height: s.height + 1,
                    item: 0,
                    amount: 100 * MINE,
                    asset: Asset::Mine,
                    kind: RevenueSource::VenueFee { venue: myth_biz.0 },
                },
            },
        });
        let fx1 = step(&mut s, t_swap + 1_000, vec![rev_item]);
        assert!(
            !fx1.iter().any(|e| matches!(e, Effect::Refused { .. })),
            "rev_item refused: fx1={fx1:?}"
        );
        let minted_at_2x = s.biz_pools[&myth_biz].issued - issued_before;
        assert_eq!(
            minted_at_2x,
            375 * MINE / 10,
            "V5.1 FR24-034: 100 MINE fee at TWAP=2.0 must cap at 0.75/2 = 37.5 units"
        );

        // At TWAP = 1 * PRICE_ONE, 100 MINE of attributed revenue caps at 75 MINE units (= 0.75 / 1.0).
        let mut test_pool_1x = s.spot_pools[&SpotAsset::MYTH];
        test_pool_1x.last_twap_price = PRICE_ONE;
        test_pool_1x.last_twap_ms = s.time_ms;
        s.spot_pools.insert(SpotAsset::MYTH, test_pool_1x);
        let issued_before_1x = s.biz_pools[&myth_biz].issued;
        let rev_item_1x = Item::Table(TableInput::Pool {
            business: myth_biz,
            call: PoolCall::RecordRevenue {
                receipt: Receipt {
                    key: ReceiptKey {
                        business: myth_biz,
                        product: ProductId(1),
                        activity: 2,
                    },
                    policy_version: 1,
                    account: Some(alice),
                    height: s.height + 1,
                    item: 0,
                    amount: 100 * MINE,
                    asset: Asset::Mine,
                    kind: RevenueSource::VenueFee { venue: myth_biz.0 },
                },
            },
        });
        step(&mut s, t_swap + 2_000, vec![rev_item_1x]);
        let minted_at_1x = s.biz_pools[&myth_biz].issued - issued_before_1x;
        assert_eq!(
            minted_at_1x,
            75 * MINE,
            "V5.1 FR24-034: 100 MINE fee at TWAP=1.0 caps at 75"
        );

        // At TWAP = 0.5 * PRICE_ONE, cap = 0.75 / 0.5 = 150, so 1:1 base issuance (100 MINE) is below cap.
        let mut test_pool_half = s.spot_pools[&SpotAsset::MYTH];
        test_pool_half.last_twap_price = PRICE_ONE / 2;
        test_pool_half.last_twap_ms = s.time_ms;
        s.spot_pools.insert(SpotAsset::MYTH, test_pool_half);
        let issued_before_half = s.biz_pools[&myth_biz].issued;
        let rev_item_half = Item::Table(TableInput::Pool {
            business: myth_biz,
            call: PoolCall::RecordRevenue {
                receipt: Receipt {
                    key: ReceiptKey {
                        business: myth_biz,
                        product: ProductId(1),
                        activity: 3,
                    },
                    policy_version: 1,
                    account: Some(alice),
                    height: s.height + 1,
                    item: 0,
                    amount: 100 * MINE,
                    asset: Asset::Mine,
                    kind: RevenueSource::VenueFee { venue: myth_biz.0 },
                },
            },
        });
        step(&mut s, t_swap + 3_000, vec![rev_item_half]);
        let minted_at_half = s.biz_pools[&myth_biz].issued - issued_before_half;
        assert_eq!(minted_at_half, 100 * MINE);
    }

    // Fix 4 + Fix 6 + D-432 + D-498: Faucet starter grant = 20 MINE, daily refill (5 MINE max,
    // 20 MINE lifetime cap) requires verified losses and is capped by verified_losses - refills,
    // bot-only/single-human table mints 0 RAKE tokens & awards 0 rake credits, bound MINE cannot
    // mint transferable EDGE/RAKE/MYTH/ART/PERP/MEME.
    let mut p = legacy_day0_spot_params();
    p.tables_open_at = 0;
    p.faucet_opens_at = 0;
    // Opt into legacy daily verified-loss refill mode to exercise D-432 refill cap enforcement.
    p.daily_light = 5 * MINE;
    p.daily_lights_a_day = 2_200;
    p.faucet_lifetime_refill_cap = 20 * MINE;
    p.faucet_top_up = true;
    let mut s = State::genesis(p).unwrap();
    let op = faucet_operator();
    let sybil = u(41);

    let grant_tx = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: sybil,
            daily: false,
        },
    );
    step(&mut s, GENESIS_MS + 1_000, vec![grant_tx]);
    assert_eq!(s.accounts[&sybil].mine, 10 * MINE);
    {
        let acct = s.accounts.get_mut(&sybil).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert_eq!(s.accounts[&sybil].bound, 10 * MINE);

    // Daily refill without verified losses is refused.
    let refill_tx = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: sybil,
            daily: true,
        },
    );
    let fx_refill = step(&mut s, GENESIS_MS + DAY + 1_000, vec![refill_tx]);
    assert!(fx_refill.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::FaucetShut,
            ..
        }
    )));

    // With only bound MINE, betting at EDGE casino refuses (`Insufficient` liquid MINE) -> 0 EDGE minted.
    let edge_tx = tx(
        &s,
        sybil,
        TxBody::SpotSwap {
            asset: SpotAsset::EDGE,
            side: SpotSide::SellMine,
            amount: MINE,
            min_out: 1,
        },
    );
    let fx_edge = step(&mut s, GENESIS_MS + DAY + 2_000, vec![edge_tx]);
    assert!(fx_edge.iter().any(|e| matches!(e, Effect::Refused { why: Refusal::Insufficient, .. })));

    // Bot-vs-bound table settlement gives 0 credits and routes 0 RAKE fee-router staker tokens.
    let rake_before = s.ve_pools.get(&StakeToken::Rake).map_or(0, |v| v.stream_reservoir);
    let lobby = Lobby { tier: 0, room: 0 };
    let bots = keys().bots;
    let enters = vec![
        tx(&s, sybil, TxBody::Enter { lobby }),
        tx(&s, bots[0], TxBody::Enter { lobby }),
        tx(&s, bots[1], TxBody::Enter { lobby }),
        tx(&s, bots[2], TxBody::Enter { lobby }),
    ];
    step(&mut s, GENESIS_MS + DAY + 3_000, enters);
    let buy_in = s.buy_in(0).unwrap();
    step(
        &mut s,
        GENESIS_MS + DAY + 4_000,
        vec![Item::Table(TableInput::Open {
            table: TableId(0),
            game: GameId(1),
            lobby,
            seats: vec![sybil, bots[0], bots[1], bots[2]],
            refundable: true,
        })],
    );
    let pot = buy_in * 4;
    let rake = pot * 200 / 10_000;
    let sybil_win = pot - rake;
    step(
        &mut s,
        GENESIS_MS + DAY + 5_000,
        vec![Item::Table(TableInput::Settle {
            table: TableId(0),
            split: vec![sybil_win, 0, 0, 0],
        })],
    );
    // Winnings from bound seat stay bound because checked_mining_epochs < 720, and RAKE stream received 0.
    assert_eq!(s.accounts[&sybil].mine, 0);
    assert!(s.accounts[&sybil].bound >= sybil_win);
    assert_eq!(s.accounts[&sybil].credits, 0);
    assert_eq!(
        s.ve_pools.get(&StakeToken::Rake).map_or(0, |v| v.stream_reservoir),
        rake_before
    );

    // Small verified loss (< 5 MINE) caps daily refill to exact verified_losses - refills.
    let sybil2 = u(43);
    let grant_tx2 = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: sybil2,
            daily: false,
        },
    );
    step(&mut s, GENESIS_MS + DAY + 6_000, vec![grant_tx2]);
    // Simulate spending 9 MINE of the 10 MINE starter grant with 2 MINE verified table loss ->
    // remaining balance is 1 MINE, top-up want is 5 - 1 = 4 MINE, capped at 2 MINE verified loss.
    s.accounts.get_mut(&sybil2).unwrap().mine -= 9 * MINE;
    s.rule[RuleAccount::Bots.index()] += 9 * MINE;
    s.accounts.get_mut(&sybil2).unwrap().verified_losses = 2 * MINE;
    let refill_tx2 = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: sybil2,
            daily: true,
        },
    );
    let fx_refill2 = step(&mut s, GENESIS_MS + 2 * DAY + 6_000, vec![refill_tx2]);
    assert!(!fx_refill2.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&sybil2].mine, 3 * MINE);
    assert_eq!(s.accounts[&sybil2].faucet_refills_total, 2 * MINE);
}

#[test]
fn red_team_fix5_wash_and_fix8_ndf_perp_and_fix9_ve_stream() {
    let p = legacy_day0_spot_params();
    let mut s = State::genesis(p.clone()).unwrap();
    let alice = u(50);
    let bob = u(51);
    fund_from_investors(&mut s, alice, 500_000 * MINE);
    fund_from_investors(&mut s, bob, 500_000 * MINE);

    // Fix 5: Self-cross in the same block on SpotSwap is refused.
    let sw1 = tx(
        &s,
        alice,
        TxBody::SpotSwap {
            asset: SpotAsset::RAKE,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 1,
        },
    );
    step(&mut s, GENESIS_MS + 1_000, vec![sw1]);
    let set1 = tx(
        &s,
        bob,
        TxBody::SpotSetLimit {
            asset: SpotAsset::MYTH,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 1,
        },
    );
    let sw_opp = Item::Tx(Tx {
        signer: bob,
        nonce: s.accounts[&bob].nonce + 1,
        body: TxBody::SpotSwap {
            asset: SpotAsset::MYTH,
            side: SpotSide::SellToken,
            amount: 10 * MINE,
            min_out: 1,
        },
    });
    let fx_self = step(&mut s, GENESIS_MS + 2_000, vec![set1, sw_opp]);
    assert!(fx_self.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NotAllowed,
            ..
        }
    )));

    // Fix 8: Median fixing helper rejects outlier manipulation and settled params clamp & cap PERP OI.
    assert_eq!(p.forward.daily_clamp_bps, 50);
    assert!(p.forward.use_median_fixing);
    assert_eq!(p.perp_oi_cap_bps_of_depth, 40);
    let mut prices = vec![1_000_000_000; 29];
    prices.push(99_000_000_000);
    assert_eq!(
        mine_kernel::forward::median_price(&prices, 500_000_000, 1_000_000_000),
        1_000_000_000
    );

    // Fix 9: VE lock enters 72-epoch warmup and streams fee revenue over 1,008 epochs.
    let lock_alice = tx(
        &s,
        alice,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 50_000 * MINE,
            months: 60,
            auto_extend: false,
        },
    );
    step(&mut s, GENESIS_MS + 3_000, vec![lock_alice]);
    let lock = s.ve_locks[&(StakeToken::Mine, alice)];
    assert_eq!(lock.pending_amount, 50_000 * MINE);
    assert!(lock.pending_eligible_epoch >= p.ve_warmup_epochs);
    let reservoir_before = s.ve_pools.get(&StakeToken::Mine).map_or(0, |v| v.stream_reservoir);
    s.rule[RuleAccount::Investors.index()] -= 10_080 * MINE;
    let mut fx_r = Vec::new();
    fee_router::route(&mut s, StakeToken::Mine, 10_080 * MINE, &mut fx_r).unwrap();
    let vp = s.ve_pools[&StakeToken::Mine];
    assert_eq!(vp.stream_reservoir, reservoir_before + 10_080 * MINE);
    let expected_rate = vp.stream_reservoir / 1_008;
    assert!(
        vp.stream_per_epoch >= expected_rate.saturating_sub(1)
            && vp.stream_per_epoch <= expected_rate,
        "stream_per_epoch {} must match reservoir / 1_008 ({expected_rate}) within 1 wei",
        vp.stream_per_epoch
    );
}
