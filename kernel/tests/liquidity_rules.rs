//! Consensus integration tests for genesis market liquidity rules:
//! 1. Shared protocol quoting vault with per-market inventory caps, listing gate, and loss tracking.
//! 2. Operator-free HIP-2 SPOT ladder (0.3% geometric grid, >= 3s refresh, seed-gated bids).
//! 3. Two-sided depth maker rebates (<= 90% of net fees, zero MINE for volume) and D-495 50/50
//!    product/MINE staker fee split with zero burn.
//! 4. NDF VWAP settlement on eligible SPOT prints (vault and contracted makers excluded, daily
//!    volume floor drops thin days, OI capped to trailing eligible spot volume, <= 2x pre-Big-Bang).
//! 5. ODDS v1 central limit order book with 20 curated house markets resolved atomically from
//!    chain state in the settling transaction (no oracle, no user-created markets).

use mine_kernel::effect::{Effect, Refusal};
use mine_kernel::fee_split::{FeeProduct, FEE_BURN_BPS, MAX_MAKER_REBATE_BPS};
use mine_kernel::input::{BlockInputs, ChainInput, Item, TableInput, Tx, TxBody};
use mine_kernel::odds_book::{
    HousePredicate, OddsOutcome, OddsResolution, OddsSide, OddsSource,
};
use mine_kernel::params::PRICE_ONE;
use mine_kernel::quoting_vault::{hip2_grid_price, QuotedMarket, HIP2_MIN_REFRESH_MS};
use mine_kernel::testkit::keys;
use mine_kernel::types::{
    AccountId, Asset, GameId, Lobby, ProductId, RuleAccount, Side, SpotAsset, SpotSide, TableId,
};
use mine_kernel::{apply, Params, State, MINE};

const TREASURY: AccountId = AccountId([0x01; 32]);
const ALICE: AccountId = AccountId([0xA1; 32]);
const BOB: AccountId = AccountId([0xB2; 32]);
const CAROL: AccountId = AccountId([0xC3; 32]);
const CONTRACTED_MM: AccountId = AccountId([0xD4; 32]);

fn base_state() -> State {
    let mut p = Params::settled(keys(), 1_000_000);
    // Legacy liquidity & ODDS v1 mechanics tests predate Day-0 drop graduation gating.
    p.drop_graduation_enabled = false;
    p.odds_active = true;
    p.spot_liquidity_mine = 10_000_000 * MINE;
    p.grad_treasury_mine -= p.spot_liquidity_mine;
    p.keys.treasury = TREASURY;
    p.forward.open_ms = p.genesis_ms;
    p.forward.cap_gross_payout_at_twice_margin = true;
    p.house.games |= 1 << 4; // GameId(104)
    let mut s = State::genesis(p).expect("genesis");
    s.opened.tables_day = 1;
    // Fund test accounts from RuleAccount::Investors (300M MINE at genesis) so exact MINE
    // conservation (`total_mine(s) == issued_mine(s)`) holds on every block.
    let give = 100_000 * MINE;
    for acct in [ALICE, BOB, CAROL, CONTRACTED_MM] {
        s.rule[RuleAccount::Investors.index()] -= give;
        s.accounts.insert(
            acct,
            mine_kernel::Account {
                mine: give,
                ..mine_kernel::Account::default()
            },
        );
    }
    mine_kernel::invariants::check_state(&s).expect("base_state invariants");
    s
}

fn step(s: &State, dt_ms: u64, items: Vec<Item>) -> (State, Vec<Effect>) {
    let (next, fx) = apply(
        s,
        &BlockInputs {
            height: s.height + 1,
            time_ms: s.time_ms + dt_ms,
            seed: [0x42; 32],
            beacon: None,
            items,
        },
    );
    mine_kernel::invariants::check_state(&next).expect("block state invariants");
    (next, fx)
}

fn tx(s: &State, signer: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn give_edge(s: &mut State, who: AccountId, amount: u128) {
    // Issue eligible EDGE to `who` preserving `house.issued == house.supply + pending + spot`.
    s.house.issued += amount;
    s.house.supply += amount;
    let mut ea = s.house_edge.get(&who).cloned().unwrap_or_default();
    ea.eligible += amount;
    ea.checkpoint = s.house.index;
    s.house_edge.insert(who, ea);
}

#[test]
fn protocol_vault_enforces_listing_gate_caps_and_realized_loss() {
    let s0 = base_state();

    // 1. Activate shared protocol vault (20% vault share, 50% maker rebate <= 90% cap).
    let (s1, fx1) = step(
        &s0,
        1_000,
        vec![Item::Chain(ChainInput::VaultConfigure {
            vault_fee_bps: 2_000,
            maker_rebate_bps: 5_000,
        })],
    );
    assert!(s1.quoting_vault.enabled);
    assert!(fx1
        .iter()
        .any(|e| matches!(e, Effect::VaultConfigured { vault_fee_bps: 2_000, .. })));

    // Attempting > 90% maker rebate must be refused.
    let (_, fx_bad) = step(
        &s1,
        1_000,
        vec![Item::Chain(ChainInput::VaultConfigure {
            vault_fee_bps: 2_000,
            maker_rebate_bps: MAX_MAKER_REBATE_BPS + 1,
        })],
    );
    assert!(fx_bad.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::BadParam,
            ..
        }
    )));

    // 2. Listing gate: opening a SPOT pool or ODDS market WITHOUT registering a vault cap refuses VaultCap.
    let (_, fx_gate) = step(
        &s1,
        1_000,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(mine_kernel::BusinessId(999)),
                fee_bps: 30,
                holder_fee_bps: 15,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 1,
                source: OddsSource::SeasonCheckpoint {
                    season_id: 1,
                    checkpoint_height: 50,
                    is_final: false,
                },
                trade_until_height: 40,
                resolve_by_height: 50,
                taker_fee_bps: 100,
                vault_seed_mine: 1_000 * MINE,
            }),
        ],
    );
    let vault_caps = fx_gate
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::Refused {
                    why: Refusal::VaultCap,
                    ..
                }
            )
        })
        .count();
    assert_eq!(vault_caps, 2, "unregistered markets must be refused by vault gate");

    // 3. Register ODDS market 1 with a 500 MINE cap, then try seeding 600 MINE -> refused VaultCap.
    let (s2, _) = step(
        &s1,
        1_000,
        vec![Item::Chain(ChainInput::VaultRegisterMarket {
            market: QuotedMarket::Odds(1),
            max_mine_inventory: 500 * MINE,
            max_base_inventory: 500 * MINE,
            min_quote_mine: 100 * MINE,
        })],
    );
    let (_, fx_overcap) = step(
        &s2,
        1_000,
        vec![Item::Chain(ChainInput::OddsOpenMarket {
            id: 1,
            source: OddsSource::SeasonCheckpoint {
                season_id: 1,
                checkpoint_height: 20,
                is_final: false,
            },
            trade_until_height: 15,
            resolve_by_height: 20,
            taker_fee_bps: 100,
            vault_seed_mine: 600 * MINE,
        })],
    );
    assert!(fx_overcap.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::VaultCap,
            ..
        }
    )));

    // 4. Open within cap (400 MINE), let Alice buy Yes against vault's resting Buy No @ 48%,
    //    then resolve Yes -> vault holds losing No shares and records realized loss!
    let (s3, _) = step(
        &s2,
        1_000,
        vec![
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 1,
                source: OddsSource::SeasonCheckpoint {
                    season_id: 1,
                    checkpoint_height: s2.height + 3,
                    is_final: true,
                },
                trade_until_height: s2.height + 2,
                resolve_by_height: s2.height + 3,
                taker_fee_bps: 100,
                vault_seed_mine: 400 * MINE,
            }),
            Item::Chain(ChainInput::OddsUpdateSeason {
                season_id: 1,
                team_a_score: 10,
                team_b_score: 2,
                finalized: true,
            }),
        ],
    );
    // Alice buys 200 Yes shares @ 55% (crosses vault's Buy No @ 48% at 52% Yes / 48% No).
    let (s4, _) = step(
        &s3,
        1_000,
        vec![tx(
            &s3,
            ALICE,
            TxBody::OddsPlaceOrder {
                market_id: 1,
                side: OddsSide::Buy,
                outcome: OddsOutcome::Yes,
                price_bps: 5_500,
                shares: 200 * MINE,
            },
        )],
    );
    assert!(s4.odds_markets[&1].vault_no == 200 * MINE);

    // Advance to checkpoint_height: resolves Yes atomically; vault loses its 48% stake on No!
    let (s5, _) = step(&s4, 1_000, vec![]);
    assert_eq!(s5.odds_markets[&1].resolution, Some(OddsResolution::Yes));
    let (is_loss, mag) = s5.quoting_vault.realized_pnl();
    assert!(is_loss && mag > 0, "vault must explicitly record realized losses");
    assert_eq!(s5.supply.burned, 0, "D-495: zero MINE burned");
}

#[test]
fn hip2_spot_ladder_uses_30bp_grid_3s_refresh_and_seed_gated_bids() {
    let mut s0 = base_state();
    give_edge(&mut s0, ALICE, 5_000 * MINE);

    let (s1, _) = step(
        &s0,
        1_000,
        vec![
            Item::Chain(ChainInput::VaultConfigure {
                vault_fee_bps: 2_000,
                maker_rebate_bps: 5_000,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Spot(SpotAsset::Edge),
                max_mine_inventory: 50_000 * MINE,
                max_base_inventory: 50_000 * MINE,
                min_quote_mine: 1_000 * MINE,
            }),
        ],
    );

    // Refresh cadence below 3,000 ms is refused.
    let (_, fx_fast) = step(
        &s1,
        1_000,
        vec![Item::Chain(ChainInput::SpotConfigureLadder {
            asset: SpotAsset::Edge,
            anchor_price: PRICE_ONE,
            order_size_base: 100 * MINE,
            levels_per_side: 5,
            refresh_ms: HIP2_MIN_REFRESH_MS - 1,
            fee_bps: 25,
            seed_mine: 1_000 * MINE,
        })],
    );
    assert!(fx_fast.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::BadParam,
            ..
        }
    )));

    // Unseeded quote asset (seed_mine == 0) creates zero bids (HIP-2).
    let (s_unseeded, _) = step(
        &s1,
        1_000,
        vec![Item::Chain(ChainInput::SpotConfigureLadder {
            asset: SpotAsset::Edge,
            anchor_price: PRICE_ONE,
            order_size_base: 100 * MINE,
            levels_per_side: 5,
            refresh_ms: HIP2_MIN_REFRESH_MS,
            fee_bps: 25,
            seed_mine: 0,
        })],
    );
    assert!(s_unseeded.spot_ladders[&SpotAsset::Edge].bids.is_empty());

    // Seed with 5,000 MINE on a 0.3% grid, 3s refresh.
    let (s2, _) = step(
        &s1,
        1_000,
        vec![Item::Chain(ChainInput::SpotConfigureLadder {
            asset: SpotAsset::Edge,
            anchor_price: PRICE_ONE,
            order_size_base: 100 * MINE,
            levels_per_side: 5,
            refresh_ms: HIP2_MIN_REFRESH_MS,
            fee_bps: 25,
            seed_mine: 5_000 * MINE,
        })],
    );
    let ladder = &s2.spot_ladders[&SpotAsset::Edge];
    assert_eq!(ladder.bids.len(), 5);
    assert_eq!(
        ladder.bids[0].price,
        hip2_grid_price(PRICE_ONE, 1, false).unwrap()
    );
    assert_eq!(
        ladder.bids[4].price,
        hip2_grid_price(PRICE_ONE, 5, false).unwrap()
    );

    // Block arriving after 2,000 ms (< 3,000 ms) does NOT refresh.
    let (s3, fx3) = step(&s2, 2_000, vec![]);
    assert!(!fx3
        .iter()
        .any(|e| matches!(e, Effect::SpotLadderRefreshed { .. })));

    // Alice sells 200 EDGE into the vault ladder bids -> vault accumulates ask tokens, fees route
    // through D-495 zero-burn waterfall, and vault fill is EXCLUDED from NDF VWAP.
    let (s4, fx4) = step(
        &s3,
        500,
        vec![tx(
            &s3,
            ALICE,
            TxBody::SpotLadderTrade {
                asset: SpotAsset::Edge,
                side: SpotSide::SellToken,
                amount: 200 * MINE,
                min_out: 1,
            },
        )],
    );
    assert!(fx4
        .iter()
        .any(|e| matches!(e, Effect::SpotLadderTraded { .. })));
    assert_eq!(s4.ndf_guard.day_eligible_mine, 0, "vault fill excluded from VWAP");
    assert!(s4.ndf_guard.day_excluded_mine > 0);
    assert_eq!(s4.supply.burned, 0, "D-495: zero burn");

    // Block arriving >= 3,000 ms after last refresh rebuilds BOTH bids and asks on the 0.3% grid!
    let (s5, fx5) = step(&s4, 1_000, vec![]);
    assert!(fx5
        .iter()
        .any(|e| matches!(e, Effect::SpotLadderRefreshed { ask_levels, .. } if *ask_levels > 0)));
    assert!(!s5.spot_ladders[&SpotAsset::Edge].asks.is_empty());
}

#[test]
fn two_sided_depth_maker_rebates_cap_at_90pct_and_zero_mine_for_volume() {
    let mut s0 = base_state();
    give_edge(&mut s0, ALICE, 5_000 * MINE);
    give_edge(&mut s0, BOB, 5_000 * MINE);
    give_edge(&mut s0, CAROL, 5_000 * MINE);

    let (s1, _) = step(
        &s0,
        1_000,
        vec![
            Item::Chain(ChainInput::VaultConfigure {
                vault_fee_bps: 2_000,
                maker_rebate_bps: 9_000, // maximum legal 90% of net fees
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Spot(SpotAsset::Edge),
                max_mine_inventory: 50_000 * MINE,
                max_base_inventory: 50_000 * MINE,
                min_quote_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::SpotConfigureLadder {
                asset: SpotAsset::Edge,
                anchor_price: PRICE_ONE,
                order_size_base: 100 * MINE,
                levels_per_side: 4,
                refresh_ms: 3_000,
                fee_bps: 100,
                seed_mine: 2_000 * MINE,
            }),
        ],
    );

    // Alice posts tight two-sided depth (within 25 bp of mid); Bob posts ONE-SIDED ask only.
    let (s2, _) = step(
        &s1,
        1_000,
        vec![
            tx(
                &s1,
                ALICE,
                TxBody::SpotSetQuote {
                    asset: SpotAsset::Edge,
                    bid_mine: 1_000 * MINE,
                    bid_price: PRICE_ONE - PRICE_ONE / 1_000, // -10 bp
                    ask_tokens: 1_000 * MINE,
                    ask_price: PRICE_ONE + PRICE_ONE / 1_000, // +10 bp
                },
            ),
            tx(
                &s1,
                BOB,
                TxBody::SpotSetQuote {
                    asset: SpotAsset::Edge,
                    bid_mine: 0,
                    bid_price: 0,
                    ask_tokens: 2_000 * MINE,
                    ask_price: PRICE_ONE + PRICE_ONE / 1_000,
                },
            ),
        ],
    );

    // Advance 61s so depth sampling runs; Carol crosses BOTH Bob's ask (volume!) and Alice's ask.
    let (s3, _) = step(
        &s2,
        61_000,
        vec![tx(
            &s2,
            CAROL,
            TxBody::SpotTakeQuote {
                asset: SpotAsset::Edge,
                maker: BOB,
                side: SpotSide::SellMine,
                amount: 1_000 * MINE,
                min_out: 1,
            },
        )],
    );
    assert!(s3.maker_scores[&ALICE].depth_score_sum > 0);
    assert_eq!(
        s3.maker_scores[&BOB].depth_score_sum, 0,
        "one-sided quote must score zero depth"
    );
    assert!(s3.maker_scores[&BOB].maker_volume > 0);
    let rebate_pool = s3.quoting_vault.maker_rebate_pool;
    assert!(rebate_pool > 0);

    let alice_before = s3.accounts[&ALICE].mine;
    let bob_before = s3.accounts[&BOB].mine;

    // Cross into next epoch -> rebate distributes strictly to two-sided depth maker Alice, 0 to Bob.
    let epoch_ms = s3.params.epoch_ms;
    let (s4, fx4) = step(&s3, epoch_ms, vec![]);
    assert!(fx4.iter().any(|e| matches!(
        e,
        Effect::MakerRebatesDistributed {
            makers_paid: 1,
            ..
        }
    )));
    assert_eq!(s4.accounts[&ALICE].mine - alice_before, rebate_pool);
    assert_eq!(
        s4.accounts[&BOB].mine, bob_before,
        "zero MINE rebate for pure volume without two-sided depth"
    );
    assert_eq!(FEE_BURN_BPS, 0);
    assert_eq!(s4.supply.burned, 0, "D-495: zero burn");
    assert_eq!(
        s4.revenue.mine_today, 0,
        "FR24-003: unified fee router writes zero legacy revenue.mine_today"
    );
    assert!(
        s4.ve_pools
            .get(&mine_kernel::types::StakeToken::Mine)
            .is_some_and(|p| p.stream_reservoir > 0 || p.pending_fees > 0 || p.settled_fees > 0),
        "D-495: remaining net fees route onto ve_pools[Mine]"
    );
}

#[test]
fn ndf_vwap_settles_on_eligible_spot_prints_excludes_vault_and_contracted_and_drops_thin_days() {
    let mut s0 = base_state();
    s0.params.forward.daily_clamp_bps = 0;
    give_edge(&mut s0, ALICE, 3_000_000 * MINE);
    give_edge(&mut s0, CONTRACTED_MM, 50_000 * MINE);

    let floor_vol = 2_000 * MINE;
    let (s1, _) = step(
        &s0,
        1_000,
        vec![
            Item::Chain(ChainInput::VaultConfigure {
                vault_fee_bps: 2_000,
                maker_rebate_bps: 5_000,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Spot(SpotAsset::Edge),
                max_mine_inventory: 50_000 * MINE,
                max_base_inventory: 50_000 * MINE,
                min_quote_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Ndf,
                max_mine_inventory: 50_000 * MINE,
                max_base_inventory: 0,
                min_quote_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::VaultSetContractedMaker {
                account: CONTRACTED_MM,
                contracted: true,
            }),
            Item::Chain(ChainInput::NdfConfigureGuard {
                use_spot_vwap: true,
                daily_volume_floor_mine: floor_vol,
                oi_cap_bps: 5_000, // OI capped at 50% of trailing eligible spot volume
                trailing_window_days: 30,
            }),
            Item::Chain(ChainInput::SpotConfigureLadder {
                asset: SpotAsset::Edge,
                anchor_price: PRICE_ONE,
                order_size_base: 500 * MINE,
                levels_per_side: 4,
                refresh_ms: 3_000,
                fee_bps: 25,
                seed_mine: 5_000 * MINE,
            }),
        ],
    );

    // Day 0: ONLY contracted maker prints happen -> excluded from VWAP; day drops below volume floor!
    let (s2, _) = step(
        &s1,
        1_000,
        vec![tx(
            &s1,
            CONTRACTED_MM,
            TxBody::SpotSetQuote {
                asset: SpotAsset::Edge,
                bid_mine: 5_000 * MINE,
                bid_price: PRICE_ONE - 1_000_000,
                ask_tokens: 5_000 * MINE,
                ask_price: PRICE_ONE + 1_000_000,
            },
        )],
    );
    let (s3, _) = step(
        &s2,
        1_000,
        vec![tx(
            &s2,
            BOB,
            TxBody::SpotTakeQuote {
                asset: SpotAsset::Edge,
                maker: CONTRACTED_MM,
                side: SpotSide::SellMine,
                amount: 3_000 * MINE,
                min_out: 1,
            },
        )],
    );
    assert_eq!(
        s3.ndf_guard.day_eligible_mine, 0,
        "contracted maker print must be excluded from eligible VWAP"
    );
    assert!(s3.ndf_guard.day_excluded_mine > 0);

    // Choose the side whose gross payout is <= 2x margin so we isolate the NDF OI cap.
    let safe_side = if s3.forward.pool_buy <= s3.forward.pool_sell {
        Side::Buy
    } else {
        Side::Sell
    };

    // With 0 trailing eligible spot volume, opening NDF exposure is refused by the OI cap.
    let (_, fx_oicap) = step(
        &s3,
        1_000,
        vec![tx(
            &s3,
            BOB,
            TxBody::FwdOpen {
                side: safe_side,
                mine: 500 * MINE,
                least: 1,
            },
        )],
    );
    assert!(fx_oicap.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::FwdLimit,
            ..
        }
    )));

    // Roll forward one NDF day: Day 0 is DROPPED because eligible volume < floor.
    let day_ms = s3.params.forward.day_ms;
    let (s4, fx4) = step(&s3, day_ms, vec![]);
    assert!(fx4
        .iter()
        .any(|e| matches!(e, Effect::FwdDayDropped { .. })));
    assert!(s4.forward.prices.is_empty(), "dropped day must not enter NDF prices");
    assert_eq!(s4.ndf_guard.dropped_days, 1);

    // Day 1: Organic non-vault, non-contracted print between Alice and Bob above volume floor.
    // Use price = 1_500_000_000 * 1_000_000 (= 0.0015 * 10^18 -> 1.5e9 = 0.0015 USDC/MINE in 1e12 scale).
    // 2,500,000 tokens * 0.0015 MINE/token = 3,750 MINE of ask depth (above floor_vol = 2,000 MINE).
    let spot_px = 1_500_000_000u128 * 1_000_000;
    let (s5b, _) = step(
        &s4,
        1_000,
        vec![tx(
            &s4,
            ALICE,
            TxBody::SpotSetQuote {
                asset: SpotAsset::Edge,
                bid_mine: 5_000 * MINE,
                bid_price: spot_px - 1_000,
                ask_tokens: 2_500_000 * MINE,
                ask_price: spot_px,
            },
        )],
    );
    let (s6, _) = step(
        &s5b,
        1_000,
        vec![tx(
            &s5b,
            BOB,
            TxBody::SpotTakeQuote {
                asset: SpotAsset::Edge,
                maker: ALICE,
                side: SpotSide::SellMine,
                amount: 3_000 * MINE,
                min_out: 1,
            },
        )],
    );
    assert!(s6.ndf_guard.day_eligible_mine >= floor_vol);

    // Roll forward one NDF day: Day 1 enters `f.prices` at the exact eligible SPOT VWAP!
    let (s7, fx7) = step(&s6, day_ms, vec![]);
    assert!(fx7.iter().any(|e| matches!(e, Effect::FwdDay { .. })));
    assert_eq!(s7.forward.prices.len(), 1);
    assert_eq!(s7.forward.prices[0], 1_500_000_000);

    // Now that trailing eligible spot volume exists (~3,000 MINE -> ~1,500 MINE OI cap), an
    // oversize NDF open (2,000 MINE) is still refused by the OI cap, while a bounded NDF open
    // (500 MINE on `safe_side`) succeeds and routes its fee via the D-495 zero-burn waterfall!
    let (_, fx_oversize) = step(
        &s7,
        1_000,
        vec![tx(
            &s7,
            BOB,
            TxBody::FwdOpen {
                side: safe_side,
                mine: 2_000 * MINE,
                least: 1,
            },
        )],
    );
    assert!(fx_oversize.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::FwdLimit,
            ..
        }
    )));

    let (s8, fx8) = step(
        &s7,
        1_000,
        vec![tx(
            &s7,
            BOB,
            TxBody::FwdOpen {
                side: safe_side,
                mine: 500 * MINE,
                least: 1,
            },
        )],
    );
    assert!(
        fx8.iter()
            .any(|e| matches!(e, Effect::FwdTraded { account: Some(a), .. } if *a == BOB)),
        "expected bounded FwdOpen to succeed; effects={fx8:?}"
    );
    assert!(fx8.iter().any(|e| matches!(
        e,
        Effect::FeeSplitRouted {
            product: FeeProduct::Ndf,
            ..
        }
    )));
    assert_eq!(s8.supply.burned, 0);
}

#[test]
fn odds_v1_order_book_matches_and_resolves_atomically_from_chain_state() {
    let s0 = base_state();

    // Activate vault and open house-round market (id=1), table market (id=2), season tie market
    // (id=3), and deadline-void market (id=4).
    let (s1, _) = step(
        &s0,
        1_000,
        vec![
            Item::Chain(ChainInput::VaultConfigure {
                vault_fee_bps: 2_000,
                maker_rebate_bps: 5_000,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Odds(1),
                max_mine_inventory: 2_000 * MINE,
                max_base_inventory: 2_000 * MINE,
                min_quote_mine: 500 * MINE,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Odds(2),
                max_mine_inventory: 2_000 * MINE,
                max_base_inventory: 2_000 * MINE,
                min_quote_mine: 500 * MINE,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Odds(3),
                max_mine_inventory: 2_000 * MINE,
                max_base_inventory: 2_000 * MINE,
                min_quote_mine: 500 * MINE,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Odds(4),
                max_mine_inventory: 2_000 * MINE,
                max_base_inventory: 2_000 * MINE,
                min_quote_mine: 500 * MINE,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 1,
                source: OddsSource::HouseRound {
                    round: 0,
                    game: GameId(104), // Span / Blackjack
                    predicate: HousePredicate::FinishesAhead,
                    excluded: vec![CAROL],
                },
                trade_until_height: 100,
                resolve_by_height: 120,
                taker_fee_bps: 100,
                vault_seed_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 2,
                source: OddsSource::TableMatch {
                    table: TableId(0),
                    seat_index: 0,
                    excluded: Vec::new(),
                },
                trade_until_height: 100,
                resolve_by_height: 120,
                taker_fee_bps: 100,
                vault_seed_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 3,
                source: OddsSource::SeasonCheckpoint {
                    season_id: 7,
                    checkpoint_height: s0.height + 5,
                    is_final: false,
                },
                trade_until_height: s0.height + 4,
                resolve_by_height: s0.height + 5,
                taker_fee_bps: 100,
                vault_seed_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 4,
                source: OddsSource::HouseRound {
                    round: 999,
                    game: GameId(100),
                    predicate: HousePredicate::UnderHalfStake,
                    excluded: Vec::new(),
                },
                trade_until_height: s0.height + 3,
                resolve_by_height: s0.height + 4,
                taker_fee_bps: 100,
                vault_seed_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::OddsUpdateSeason {
                season_id: 7,
                team_a_score: 5,
                team_b_score: 5, // Tie pays No per ODDS-GENESIS-SLATE.md
                finalized: false,
            }),
        ],
    );

    // Self-dealing exclusion: Carol is excluded from market 1.
    let (_, fx_excl) = step(
        &s1,
        1_000,
        vec![tx(
            &s1,
            CAROL,
            TxBody::OddsPlaceOrder {
                market_id: 1,
                side: OddsSide::Buy,
                outcome: OddsOutcome::Yes,
                price_bps: 6_000,
                shares: 10 * MINE,
            },
        )],
    );
    assert!(fx_excl.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NotAllowed,
            ..
        }
    )));

    // Alice rests Buy Yes @ 60% on market 1, Bob rests Buy No @ 40% -> complementary mint match!
    let (s2, fx2) = step(
        &s1,
        1_000,
        vec![
            tx(
                &s1,
                ALICE,
                TxBody::OddsPlaceOrder {
                    market_id: 1,
                    side: OddsSide::Buy,
                    outcome: OddsOutcome::Yes,
                    price_bps: 6_000,
                    shares: 100 * MINE,
                },
            ),
            tx(
                &s1,
                BOB,
                TxBody::OddsPlaceOrder {
                    market_id: 1,
                    side: OddsSide::Buy,
                    outcome: OddsOutcome::No,
                    price_bps: 5_500,
                    shares: 100 * MINE,
                },
            ),
            // Carol bets on house game 104 (Span) so we can settle it atomically!
            tx(
                &s1,
                CAROL,
                TxBody::HouseBet {
                    round: s1.house.next_round,
                    game: GameId(104),
                    stake: 10 * MINE,
                    most_stake: 10 * MINE,
                    max_profit: 10 * MINE,
                    cost: MINE / 10,
                    cost_frac: 0,
                    shared: None,
                    returns: Vec::new(),
                    long: false,
                    feed: 0,
                    hand: None,
                },
            ),
        ],
    );
    assert!(fx2.iter().any(|e| matches!(
        e,
        Effect::OddsOrderPlaced {
            market_id: 1,
            filled_shares,
            ..
        } if *filled_shares == 100 * MINE
    )));
    assert_eq!(s2.odds_positions[&(1, ALICE)].yes_shares, 100 * MINE);

    // Settle Carol's house round with returned = 18 MINE (> 10 MINE stake) -> market 1 resolves Yes
    // ATOMICALLY in the exact same block/transaction!
    let round_id = *s2.house_rounds.keys().next().expect("open house round");
    let (s3, fx3) = step(
        &s2,
        1_000,
        vec![Item::Table(TableInput::HouseSettle {
            round: round_id,
            returned: 18 * MINE,
            jackpot: None,
        })],
    );
    assert_eq!(s3.odds_markets[&1].resolution, Some(OddsResolution::Yes));
    assert!(fx3.iter().any(|e| matches!(
        e,
        Effect::OddsResolved {
            market_id: 1,
            resolution: OddsResolution::Yes,
            ..
        }
    )));

    // Placing an order after resolution is refused OddsClosed.
    let (_, fx_closed) = step(
        &s3,
        1_000,
        vec![tx(
            &s3,
            ALICE,
            TxBody::OddsPlaceOrder {
                market_id: 1,
                side: OddsSide::Buy,
                outcome: OddsOutcome::Yes,
                price_bps: 5_000,
                shares: MINE,
            },
        )],
    );
    assert!(fx_closed.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::OddsClosed,
            ..
        }
    )));

    // Alice claims her 100 MINE payout on market 1.
    let alice_before = s3.accounts[&ALICE].mine;
    let (s4, _) = step(
        &s3,
        1_000,
        vec![tx(&s3, ALICE, TxBody::OddsClaim { market_id: 1 })],
    );
    assert_eq!(s4.accounts[&ALICE].mine - alice_before, 100 * MINE);

    // Advance 2 blocks to trigger Void on market 4 (deadline passed) and No on market 3 (season tie).
    let (s5, _) = step(&s4, 1_000, vec![]);
    assert_eq!(s5.odds_markets[&4].resolution, Some(OddsResolution::Void));
    let (s6, _) = step(&s5, 1_000, vec![]);
    assert_eq!(s6.odds_markets[&3].resolution, Some(OddsResolution::No));
    assert_eq!(s6.supply.burned, 0, "D-495: zero MINE burned across ODDS");
    assert_eq!(s6.revenue.mine_today, 0);
    let _ = (Asset::Mine, Lobby { tier: 0, room: 0 }, ProductId(1));
}

#[test]
fn fr24_003_fee_router_unified_zero_legacy_reserve_and_mine_today_across_all_sources() {
    use mine_kernel::art::{
        open_genesis_pool, ArtAdmin, ArtReleaseSpec, CURVE_LINEAR, DEFAULT_BURN_FEE_BPS,
        DEFAULT_MINT_FEE_BPS, DEFAULT_SECONDARY_FEE_BPS,
    };
    use mine_kernel::types::StakeToken;
    use mine_kernel::EMBER;

    let mut s = base_state();
    assert!(s.params.fee_router_enabled);
    give_edge(&mut s, ALICE, 5_000 * MINE);
    let artist = CONTRACTED_MM;
    open_genesis_pool(&mut s, artist).expect("open ART pool");

    // 1. Vault + SPOT ladder (Edge) + ODDS market + ART Release 1 + Ember pool.
    let (s1, _) = step(
        &s,
        1_000,
        vec![
            Item::Chain(ChainInput::VaultConfigure {
                vault_fee_bps: 2_000,
                maker_rebate_bps: 5_000,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Spot(SpotAsset::Edge),
                max_mine_inventory: 50_000 * MINE,
                max_base_inventory: 50_000 * MINE,
                min_quote_mine: 100 * MINE,
            }),
            Item::Chain(ChainInput::VaultRegisterMarket {
                market: QuotedMarket::Odds(1),
                max_mine_inventory: 5_000 * MINE,
                max_base_inventory: 5_000 * MINE,
                min_quote_mine: 100 * MINE,
            }),
            Item::Chain(ChainInput::SpotConfigureLadder {
                asset: SpotAsset::Edge,
                anchor_price: PRICE_ONE,
                order_size_base: 100 * MINE,
                levels_per_side: 4,
                refresh_ms: HIP2_MIN_REFRESH_MS,
                fee_bps: 100,
                seed_mine: 5_000 * MINE,
            }),
            Item::Chain(ChainInput::OddsOpenMarket {
                id: 1,
                source: OddsSource::SeasonCheckpoint {
                    season_id: 9,
                    checkpoint_height: s.height + 50,
                    is_final: true,
                },
                trade_until_height: s.height + 40,
                resolve_by_height: s.height + 50,
                taker_fee_bps: 100,
                vault_seed_mine: 1_000 * MINE,
            }),
            Item::Chain(ChainInput::ArtAdmin {
                call: ArtAdmin::AdmitRelease {
                    spec: Box::new(ArtReleaseSpec {
                        release_id: 1,
                        artist,
                        code_hash: [0xAB; 32],
                        curve_kind: CURVE_LINEAR,
                        p0: 100 * MINE,
                        p_cap: 1_120 * MINE,
                        param_a: 0,
                        param_b: 0,
                        max_active: 16,
                        max_mints: 32,
                        mint_fee_bps: DEFAULT_MINT_FEE_BPS,
                        burn_fee_bps: DEFAULT_BURN_FEE_BPS,
                        artist_mint_bps: 0,
                        artist_burn_bps: 0,
                        secondary_fee_bps: DEFAULT_SECONDARY_FEE_BPS,
                        artist_secondary_bps: 0,
                        open_height: 0,
                        reveal_delay_blocks: 1,
                    }),
                },
            }),
        ],
    );
    assert_eq!(s1.revenue.mine_today, 0);

    // 2. SPOT trade -> FeeRouted(Edge) + FeeSplitRouted(Spot(Edge)), revenue.mine_today == 0.
    let (s2, fx_spot) = step(
        &s1,
        1_000,
        vec![tx(
            &s1,
            ALICE,
            TxBody::SpotLadderTrade {
                asset: SpotAsset::Edge,
                side: SpotSide::SellToken,
                amount: 100 * MINE,
                min_out: 1,
            },
        )],
    );
    assert_eq!(s2.revenue.mine_today, 0);
    let spot_split = fx_spot
        .iter()
        .find_map(|e| match e {
            Effect::FeeSplitRouted {
                product: FeeProduct::Spot(SpotAsset::Edge),
                product_stakers,
                mine_stakers,
                ..
            } => Some(*product_stakers + *mine_stakers),
            _ => None,
        })
        .expect("SPOT FeeSplitRouted");
    assert!(fx_spot.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Edge,
            product_share,
            mine_share,
        } if *product_share + *mine_share == spot_split
    )));

    // 3. ODDS complementary match -> FeeRouted(Odds), revenue.mine_today == 0.
    let (s3, fx_odds) = step(
        &s2,
        1_000,
        vec![
            tx(
                &s2,
                ALICE,
                TxBody::OddsPlaceOrder {
                    market_id: 1,
                    side: OddsSide::Buy,
                    outcome: OddsOutcome::Yes,
                    price_bps: 6_000,
                    shares: 100 * MINE,
                },
            ),
            tx(
                &s2,
                BOB,
                TxBody::OddsPlaceOrder {
                    market_id: 1,
                    side: OddsSide::Buy,
                    outcome: OddsOutcome::No,
                    price_bps: 4_000,
                    shares: 100 * MINE,
                },
            ),
        ],
    );
    assert_eq!(s3.revenue.mine_today, 0);
    let odds_split = fx_odds
        .iter()
        .find_map(|e| match e {
            Effect::FeeSplitRouted {
                product: FeeProduct::Odds,
                product_stakers,
                mine_stakers,
                ..
            } => Some(*product_stakers + *mine_stakers),
            _ => None,
        })
        .expect("ODDS FeeSplitRouted");
    assert!(fx_odds.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Odds,
            product_share,
            mine_share,
        } if *product_share + *mine_share == odds_split
    )));

    // 4. Ember pool Swap -> FeeRouted(Mine), revenue.mine_today == 0.
    {
        let mut p_swap = Params::settled(keys(), 1_000_000);
        p_swap.keys.treasury = TREASURY;
        p_swap.forward.maker_mine = 0;
        p_swap.forward.bank_mine = 0;
        p_swap.forward.reward_mine = 0;
        p_swap.pool_embers = 100_000 * EMBER;
        let mut s_swap = State::genesis(p_swap).expect("ember genesis");
        s_swap.rule[RuleAccount::Investors.index()] -= 10_000 * MINE;
        s_swap.accounts.insert(
            ALICE,
            mine_kernel::Account {
                mine: 10_000 * MINE,
                ..mine_kernel::Account::default()
            },
        );
        let (s_swap_after, fx_swap) = step(
            &s_swap,
            1_000,
            vec![tx(
                &s_swap,
                ALICE,
                TxBody::Swap {
                    sell: Asset::Mine,
                    amount: 1_000 * MINE,
                    min_out: 1,
                },
            )],
        );
        assert_eq!(s_swap_after.revenue.mine_today, 0);
        let swap_fee_mine = fx_swap
            .iter()
            .find_map(|e| match e {
                Effect::BatchCleared { fee_mine, .. } => Some(*fee_mine),
                _ => None,
            })
            .expect("BatchCleared");
        assert!(swap_fee_mine > 0);
        assert!(fx_swap.iter().any(|e| matches!(
            e,
            Effect::FeeRouted {
                product: StakeToken::Mine,
                product_share: 0,
                mine_share,
            } if *mine_share == swap_fee_mine
        )));
    }

    // 5. ART mint -> reveal -> list -> buy (secondary) -> FeeRouted(Art), revenue.mine_today == 0.
    let (s5, _) = step(
        &s3,
        1_000,
        vec![tx(
            &s3,
            ALICE,
            TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 200 * MINE,
            },
        )],
    );
    let (s6, _) = step(&s5, 1_000, vec![]); // auto-reveal
    let (s7, _) = step(
        &s6,
        1_000,
        vec![tx(
            &s6,
            ALICE,
            TxBody::ArtList {
                release: 1,
                serial: 1,
                ask: 400 * MINE,
            },
        )],
    );
    let (s8, fx_art) = step(
        &s7,
        1_000,
        vec![tx(
            &s7,
            BOB,
            TxBody::ArtBuy {
                release: 1,
                serial: 1,
                max_price: 400 * MINE,
            },
        )],
    );
    assert_eq!(s8.revenue.mine_today, 0);
    let art_secondary_fee = fx_art
        .iter()
        .find_map(|e| match e {
            Effect::ArtSold { total_fee, .. } => Some(*total_fee),
            _ => None,
        })
        .expect("ArtSold");
    assert!(fx_art.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Art,
            product_share,
            mine_share,
        } if *product_share + *mine_share == art_secondary_fee
    )));

    // 6. Cross epoch with zero two-sided depth makers -> unallocated maker rebate pool routes via
    //    FeeRouted(Perp), revenue.mine_today remains 0.
    let epoch_ms = s8.params.epoch_ms;
    let (s9, fx_rebate) = step(&s8, epoch_ms, vec![]);
    assert_eq!(s9.revenue.mine_today, 0);
    assert_eq!(s9.revenue.mine_closed, 0);
    let unallocated = fx_rebate
        .iter()
        .find_map(|e| match e {
            Effect::MakerRebatesDistributed {
                unallocated_to_stakers,
                ..
            } => Some(*unallocated_to_stakers),
            _ => None,
        })
        .expect("MakerRebatesDistributed");
    assert!(unallocated > 0);
    assert!(fx_rebate.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Perp,
            product_share,
            mine_share,
        } if *product_share + *mine_share == unallocated
    )));
    mine_kernel::invariants::check_state(&s9).expect("global & ve-staking invariants hold");
}
