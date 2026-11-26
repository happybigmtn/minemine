//! Drop-token spot market rules (`docs/build/TRADE-SPOT-MARKETS.md`, `chain/kernel/src/spot.rs`):
//! EDGE/MINE, RAKE/MINE, MYTH/MINE batch-cleared AMM, resting limit orders, dormant pool
//! inventory, per-trade studio_cut_bps = 0, MINE-denominated holder fee routing, and conservation invariants S1–S7.

mod common;

use mine_kernel::biz::{
    AcceptTerms, AssetKind, Cadence, CustodyEntry, CustodyMap, DistributionRule, EmergencyRights,
    GatesEvidence, IssuanceBasis, IssuanceRule, IssuanceTiming, Lifecycle, OwnershipAsset,
    PoolAdmin, PoolAuthority, PoolCall, PoolManifest, PoolState, ProductRegistry, Rate,
    RegistryRule, RevenueSource, RiskPolicy, ShareRule,
};
use mine_kernel::house::{edge_of, CASINO_FIRST};
use mine_kernel::invariants::{check_state, total_mine, Breach};
use mine_kernel::keys::{PLAY, TRADE};
use mine_kernel::num::{cmp_products, part};
use mine_kernel::spot::{escrowed_tokens, quote_swap, split_mine_fee, MAX_FEE_BPS};
use mine_kernel::testkit::{id, keys};
use mine_kernel::{
    apply_in_place, apply_tracked, Account, AccountId, Amount, Authority, BlockInputs, BusinessId,
    ChainInput, Effect, GameId, Item, KeyGrant, Params, ProductId, Refusal, SpotAsset, SpotSide,
    State, TableInput, Tx, TxBody, MINE,
};

const DAY_MS: u64 = 24 * 3_600_000;

fn block_at(height: u64, time_ms: u64, items: Vec<Item>) -> BlockInputs {
    BlockInputs {
        height,
        time_ms,
        beacon: None,
        seed: [0; 32],
        items,
    }
}

fn run(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let input = block_at(s.height + 1, time_ms, items);
    apply_in_place(s, &input)
}

fn tx(s: &State, signer: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn tx_n(signer: AccountId, nonce: u64, body: TxBody) -> Item {
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn with_funded_params(mut params: Params, accts: &[(AccountId, Amount)]) -> State {
    params.tables_open_at = 0;
    // Spot AMM mechanics tests explicitly open EDGE/RAKE/MYTH spot pools and verify exact 100%
    // fee routing; V2 genesis receipt non-transferability and 50% fee burn are tested in
    // `rules_economy_v2.rs`.
    params.receipts_non_transferable = false;
    params.fee_burn_bps = 0;
    params.fee_router_enabled = false;
    params.drop_graduation_enabled = false;
    params.investors_mine += params.spot_genesis_total_mine();
    params.spot_genesis_pool_mine = 0;
    params.house_edge_lock_days = 0;
    params.house_max_edge_mint_bps = 0;
    params.house_solvent_streak_days = 0;
    params.fee_mint_lock_days = 0;
    params.fee_mint_twap_bps = 0;
    params.daily_fee_mint_cap_per_account = 0;
    params.house.lp_target = 0;
    params.house.k_min = 700_000 * MINE;
    params.ve_stream_epochs = 0;
    params.ve_warmup_epochs = 0;
    params.ve_min_weight = 0;
    params.lp_fee_share_bps = 0;
    params.lp_reward_warmup_epochs = 0;
    let mut s = State::genesis(params).unwrap();
    let team_idx = mine_kernel::RuleAccount::Team.index();
    for &(who, amount) in accts {
        s.rule[team_idx] -= amount;
        s.accounts.insert(
            who,
            Account {
                mine: amount,
                ..Account::default()
            },
        );
    }
    // One empty block latches `s.opened.tables_day = 1` so house bets are open.
    let t = s.time_ms;
    let _ = run(&mut s, t, vec![]);
    s
}

fn with_funded(accts: &[(AccountId, Amount)]) -> State {
    with_funded_params(Params::settled(keys(), common::GENESIS_MS), accts)
}

/// Funds an account with `eligible` EDGE by settling a house book and rolling 2 days.
fn seed_eligible_edge(s: &mut State, who: AccountId, cost_units: Amount) {
    let game = GameId(CASINO_FIRST);
    let round = s.house.next_round;
    let stake = cost_units * 2;
    let t0 = s.time_ms;
    let bet = tx(
        s,
        who,
        TxBody::HouseBet {
            round,
            game,
            stake,
            most_stake: stake,
            max_profit: stake,
            cost: cost_units,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: vec![],
            feed: 0,
            hand: None,
        },
    );
    let fx = run(
        s,
        t0,
        vec![
            Item::Chain(ChainInput::HouseGame { game, on: true }),
            bet,
            Item::Table(TableInput::HouseSettle {
                round,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "seed_eligible_edge failed: {fx:?}"
    );
    // Roll day by day so day d closes, then day d+1 closes (activating day d pending EDGE).
    let _ = run(s, t0 + DAY_MS, vec![]);
    let _ = run(s, t0 + 2 * DAY_MS, vec![]);
    assert!(
        edge_of(s, &who).eligible >= cost_units,
        "expected >= {cost_units}, got {:?}",
        edge_of(s, &who)
    );
}

/// Creates, qualifies, funds, and activates a business pool (e.g. RAKE = 2, MYTH = 3).
fn setup_biz_pool(
    s: &mut State,
    business: BusinessId,
    funder: AccountId,
    transferable: bool,
    initial_holder: Option<(AccountId, Amount)>,
) {
    let product = ProductId(1);
    let manifest = PoolManifest {
        business_id: business,
        policy_version: 1,
        keep_versions: 2,
        revenue_sources: vec![
            RevenueSource::ObligationNet { product },
            RevenueSource::ObligationFees { product },
            RevenueSource::Grant,
        ],
        custody_accounts: CustodyMap {
            entries: vec![CustodyEntry {
                compartment: mine_kernel::biz::CompartmentId::Vault,
                asset: mine_kernel::Asset::Mine,
                owner: None,
            }],
        },
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            transferable,
        },
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::ExpectedCost,
            rate: Rate { num: 1, den: 1 },
            curve: None,
        },
        eligibility_rule: mine_kernel::biz::EligibilityRule {
            delay_closes: 1,
            staking_required: false,
        },
        distribution_rule: DistributionRule {
            floor: 0,
            share: ShareRule::Flat(Rate { num: 1, den: 1 }),
            cadence: Cadence::Manual,
            min_sharing: 1,
        },
        risk_policy: RiskPolicy {
            obligation_bps: 5_000,
            long_obligation_bps: 500,
            window_bps: 10_000,
            open_bps: 10_000,
            window_ms: 3_600_000,
            min_capacity: 100 * MINE,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::AuthorityOnly,
            products: vec![product],
        },
        lifecycle: Lifecycle {
            state: PoolState::Proposed,
            proposed_ms: 0,
            qualified_ms: 0,
            activated_ms: 0,
        },
        authority: PoolAuthority {
            admin: Authority::AccountKey,
            funder,
            notice_epochs: 1,
            emergency: EmergencyRights {
                may_pause_obligations: true,
                may_wind_down: false,
            },
        },
    };

    let t = s.time_ms;
    let fund_tx = tx(
        s,
        funder,
        TxBody::PoolFund {
            business,
            amount: 5_000 * MINE,
        },
    );
    let fx = run(
        s,
        t,
        vec![
            Item::Chain(ChainInput::PoolAdmin {
                business,
                call: Box::new(PoolAdmin::Propose { manifest }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business,
                call: Box::new(PoolAdmin::Qualify {
                    gates: GatesEvidence {
                        solvency: [1; 32],
                        product_risk: [2; 32],
                        authority: [3; 32],
                    },
                }),
            }),
            fund_tx,
            Item::Chain(ChainInput::PoolAdmin {
                business,
                call: Box::new(PoolAdmin::Activate),
            }),
        ],
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "biz setup failed: {fx:?}"
    );

    if let Some((holder, units)) = initial_holder {
        let fx = run(
            s,
            t,
            vec![
                Item::Table(TableInput::Pool {
                    business,
                    call: PoolCall::Accept {
                        account: holder,
                        product,
                        terms: AcceptTerms {
                            locked: units * 2,
                            worst: units,
                            basis: units,
                            basis_frac: 0,
                            long: false,
                        },
                    },
                }),
                Item::Table(TableInput::Pool {
                    business,
                    call: PoolCall::SettleActivity {
                        obligation: 0,
                        returned: 0,
                        fees: vec![],
                        rake: None,
                    },
                }),
                Item::Chain(ChainInput::PoolAdmin {
                    business,
                    call: Box::new(PoolAdmin::Close { period: 0 }),
                }),
                Item::Chain(ChainInput::PoolAdmin {
                    business,
                    call: Box::new(PoolAdmin::Close { period: 1 }),
                }),
            ],
        );
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
            "biz issuance failed: {fx:?}"
        );
        assert_eq!(s.biz_pools.get(&business).unwrap().supply, units);
    }
}

#[test]
fn spot_pool_creation_gates_and_duplicates() {
    let funder = id(1);
    let mut s = with_funded(&[(funder, 20_000 * MINE)]);
    let rake_locked = BusinessId(2);
    let myth_open = BusinessId(3);
    setup_biz_pool(&mut s, rake_locked, funder, false, None);
    setup_biz_pool(&mut s, myth_open, funder, true, None);

    let t = s.time_ms;
    let fx = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: MAX_FEE_BPS + 1,
                holder_fee_bps: 10,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 31,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(BusinessId(99)),
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(rake_locked),
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(myth_open),
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
        ],
    );

    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::BadParam
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 1,
        why: Refusal::BadParam
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 2,
        why: Refusal::NoSuchPool
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 3,
        why: Refusal::NotAllowed
    }));
    assert!(fx.contains(&Effect::SpotPoolCreated {
        asset: SpotAsset::Edge,
        fee_bps: 30,
        holder_fee_bps: 30,
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 5,
        why: Refusal::SpotPoolExists
    }));
    assert!(fx.contains(&Effect::SpotPoolCreated {
        asset: SpotAsset::Biz(myth_open),
        fee_bps: 30,
        holder_fee_bps: 20,
    }));
    check_state(&s).unwrap();
}

#[test]
fn spot_lp_slippage_and_removal_bounds() {
    let lp = id(1);
    let mut s = with_funded(&[(lp, 10_000 * MINE)]);
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let issued_before = s.house.issued;
    let t = s.time_ms;

    let _ = run(
        &mut s,
        t,
        vec![Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::Edge,
            fee_bps: 30,
            holder_fee_bps: 30,
        })],
    );

    let bad_add = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: u128::MAX,
        },
    );
    let fx = run(&mut s, t, vec![bad_add]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::SpotSlippage
    }));

    let good_add = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let fx = run(&mut s, t, vec![good_add]);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let shares = *s.spot_lp.get(&(SpotAsset::Edge, lp)).unwrap();
    assert!(shares > 0);
    assert_eq!(s.house.issued, issued_before);

    let bad_rem = tx(
        &s,
        lp,
        TxBody::SpotRemoveLiquidity {
            asset: SpotAsset::Edge,
            lp_shares: shares / 2,
            min_mine: 1_000 * MINE,
            min_token: 0,
        },
    );
    let fx = run(&mut s, t, vec![bad_rem]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::SpotSlippage
    }));

    let good_rem = tx(
        &s,
        lp,
        TxBody::SpotRemoveLiquidity {
            asset: SpotAsset::Edge,
            lp_shares: shares,
            min_mine: 1_000 * MINE - 10_000,
            min_token: 100 * MINE - 10_000,
        },
    );
    let fx = run(&mut s, t, vec![good_rem]);
    let pool = s.spot_pools.get(&SpotAsset::Edge).unwrap();
    assert_eq!(pool.lp_supply, mine_kernel::spot::MINIMUM_LIQUIDITY);
    assert!((1..10_000).contains(&pool.mine_reserve));
    assert!((1..10_000).contains(&pool.token_reserve));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::SpotLiquidityRemoved {
            asset: SpotAsset::Edge,
            account,
            mine,
            tokens,
            lp_burned,
        } if *account == lp
            && *lp_burned == shares
            && *mine >= 1_000 * MINE - 10_000
            && *tokens >= 100 * MINE - 10_000
    )));
    assert_eq!(s.house.issued, issued_before);
    assert_eq!(edge_of(&s, &lp).eligible, 200 * MINE - pool.token_reserve);
    check_state(&s).unwrap();
}

#[test]
fn edge_spot_swap_batch_netting_and_holder_fees() {
    let lp = id(1);
    let buyer = id(2);
    let seller = id(3);
    let mut s = with_funded(&[
        (lp, 10_000 * MINE),
        (buyer, 5_000 * MINE),
        (seller, 5_000 * MINE),
    ]);
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    seed_eligible_edge(&mut s, seller, 100 * MINE);
    let supply_mine_before = total_mine(&s);
    let t = s.time_ms;

    let add_lp = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            add_lp,
        ],
    );
    let pool_before = *s.spot_pools.get(&SpotAsset::Edge).unwrap();
    let house_cash_before = s.house.cash;

    let tx_buy = tx(
        &s,
        buyer,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 200 * MINE,
            min_out: 1,
        },
    );
    let tx_sell = tx(
        &s,
        seller,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellToken,
            amount: 10 * MINE,
            min_out: 1,
        },
    );
    let fx = run(&mut s, t, vec![tx_buy, tx_sell]);

    let cleared = fx.iter().find_map(|e| match *e {
        Effect::SpotBatchCleared {
            asset: SpotAsset::Edge,
            fee_holders,
            fee_lp,
            cleared,
            unmet,
            token_out,
            mine_out,
            ..
        } => Some((fee_holders, fee_lp, cleared, unmet, token_out, mine_out)),
        _ => None,
    });
    let (fee_holders, fee_lp, n_cleared, n_unmet, tok_out, mine_out) =
        cleared.expect("batch cleared effect");
    assert_eq!(n_cleared, 2);
    assert_eq!(n_unmet, 0);
    assert_eq!(fee_lp, 0);
    assert!(fee_holders > 0);
    assert!(tok_out > 0 && mine_out > 0);

    assert_eq!(s.house.cash - house_cash_before, fee_holders);
    assert_eq!(
        s.spot_pools.get(&SpotAsset::Edge).unwrap().fees_to_holders,
        fee_holders
    );

    let pool_after = *s.spot_pools.get(&SpotAsset::Edge).unwrap();
    assert_ne!(
        cmp_products(
            pool_after.mine_reserve,
            pool_after.token_reserve,
            pool_before.mine_reserve,
            pool_before.token_reserve,
        ),
        core::cmp::Ordering::Less
    );

    assert_eq!(total_mine(&s), supply_mine_before);
    assert_eq!(edge_of(&s, &buyer).eligible, tok_out);
    check_state(&s).unwrap();
}

#[test]
fn dormant_pool_inventory_never_leaks_or_allows_retroactive_claims() {
    let alice = id(1);
    let bob = id(2);
    // Start with house allocation already above tier3_from so 100% of daily earnings go to EDGE holders.
    let mut params = Params::settled(keys(), common::GENESIS_MS);
    params.fee_router_enabled = false;
    params.house.allocation = params.house.tier3_from;
    let mut s = with_funded_params(params, &[(alice, 20_000 * MINE), (bob, 5_000 * MINE)]);
    seed_eligible_edge(&mut s, alice, 200 * MINE);

    let t = s.time_ms;
    let add_lp = tx(
        &s,
        alice,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 500 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            add_lp,
        ],
    );
    assert_eq!(s.house.supply, 100 * MINE);

    let game = GameId(CASINO_FIRST);
    let r = s.house.next_round;
    let bet = tx(
        &s,
        alice,
        TxBody::HouseBet {
            round: r,
            game,
            stake: 200 * MINE,
            most_stake: 200 * MINE,
            max_profit: 200 * MINE,
            cost: 0,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: vec![],
            feed: 0,
            hand: None,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            bet,
            Item::Table(TableInput::HouseSettle {
                round: r,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    let _ = run(&mut s, t + DAY_MS, vec![]);

    // Alice owns 100% of active `house.supply` (50 EDGE); zero leaked to the 50 dormant pool EDGE.
    assert_eq!(edge_of(&s, &alice).accrued, 200 * MINE);

    // Bob buys EDGE AFTER the close: checkpoint is set to current index, so accrued == 0.
    let t2 = s.time_ms;
    let bob_swap = tx(
        &s,
        bob,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 1,
        },
    );
    let _ = run(&mut s, t2, vec![bob_swap]);
    let bob_edge = edge_of(&s, &bob);
    assert!(bob_edge.eligible > 0);
    assert_eq!(bob_edge.accrued, 0);

    let alice_mine_before = s.accounts.get(&alice).unwrap().mine;
    let claim_tx = tx(&s, alice, TxBody::HouseClaim);
    let _ = run(&mut s, t2, vec![claim_tx]);
    assert_eq!(
        s.accounts.get(&alice).unwrap().mine - alice_mine_before,
        200 * MINE
    );
    check_state(&s).unwrap();
}

#[test]
fn pending_units_and_bound_faucet_mine_are_refused() {
    let lp = id(1);
    let pending_user = id(2);
    let bound_user = id(3);
    let mut s = with_funded(&[
        (lp, 10_000 * MINE),
        (pending_user, 1_000 * MINE),
        (bound_user, 0),
    ]);
    let team_idx = mine_kernel::RuleAccount::Team.index();
    s.rule[team_idx] -= 100 * MINE;
    s.accounts.get_mut(&bound_user).unwrap().bound = 100 * MINE;

    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let t = s.time_ms;
    let add_lp = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            add_lp,
        ],
    );

    let game = GameId(CASINO_FIRST);
    let r = s.house.next_round;
    let bet = tx(
        &s,
        pending_user,
        TxBody::HouseBet {
            round: r,
            game,
            stake: 40 * MINE,
            most_stake: 40 * MINE,
            max_profit: 40 * MINE,
            cost: 20 * MINE,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: vec![],
            feed: 0,
            hand: None,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            bet,
            Item::Table(TableInput::HouseSettle {
                round: r,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    assert_eq!(edge_of(&s, &pending_user).eligible, 0);
    assert!(!edge_of(&s, &pending_user).pending.is_empty());

    let t_pending = tx(
        &s,
        pending_user,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellToken,
            amount: 10 * MINE,
            min_out: 1,
        },
    );
    let t_bound = tx(
        &s,
        bound_user,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 10 * MINE,
            min_out: 1,
        },
    );
    let fx = run(&mut s, t, vec![t_pending, t_bound]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::Insufficient
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 1,
        why: Refusal::Insufficient
    }));
    check_state(&s).unwrap();
}

#[test]
fn spot_limit_orders_trigger_cancel_and_slippage_refund() {
    let lp = id(1);
    let maker = id(2);
    let taker = id(3);
    let mut s = with_funded(&[
        (lp, 10_000 * MINE),
        (maker, 5_000 * MINE),
        (taker, 5_000 * MINE),
    ]);
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let t = s.time_ms;

    let add_lp = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            add_lp,
        ],
    );

    let taker_before = s.accounts.get(&taker).unwrap().mine;
    let bad_swap = tx(
        &s,
        taker,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 99 * MINE,
        },
    );
    let fx = run(&mut s, t, vec![bad_swap]);
    assert_eq!(s.accounts.get(&taker).unwrap().mine, taker_before);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::SpotBatchCleared {
            cleared: 0,
            unmet: 1,
            ..
        }
    )));

    let maker_before = s.accounts.get(&maker).unwrap().mine;
    let set_lim = tx(
        &s,
        maker,
        TxBody::SpotSetLimit {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 20 * MINE,
        },
    );
    let _ = run(&mut s, t, vec![set_lim]);
    assert!(s.spot_limits.contains_key(&(SpotAsset::Edge, maker)));

    let cancel_lim = tx(
        &s,
        maker,
        TxBody::SpotCancelLimit {
            asset: SpotAsset::Edge,
        },
    );
    let _ = run(&mut s, t, vec![cancel_lim]);
    assert!(!s.spot_limits.contains_key(&(SpotAsset::Edge, maker)));
    assert_eq!(s.accounts.get(&maker).unwrap().mine, maker_before);

    let (expected_out, _, _) = quote_swap(
        s.spot_pools.get(&SpotAsset::Edge).unwrap(),
        SpotSide::SellMine,
        50 * MINE,
    )
    .unwrap();
    let market_lim = tx(
        &s,
        maker,
        TxBody::SpotSetLimit {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 50 * MINE,
            min_out: expected_out,
        },
    );
    let _ = run(&mut s, t, vec![market_lim]);
    assert!(!s.spot_limits.contains_key(&(SpotAsset::Edge, maker)));
    assert_eq!(edge_of(&s, &maker).eligible, expected_out);
    check_state(&s).unwrap();
}

#[test]
fn rake_and_myth_biz_pools_trade_spot_and_route_mine_fees_to_holders() {
    let funder = id(1);
    let lp = id(2);
    let trader = id(3);
    let mut s = with_funded(&[
        (funder, 50_000 * MINE),
        (lp, 20_000 * MINE),
        (trader, 10_000 * MINE),
    ]);
    let rake = BusinessId(2);
    let myth = BusinessId(3);
    setup_biz_pool(&mut s, rake, funder, true, Some((lp, 500 * MINE)));
    setup_biz_pool(&mut s, myth, funder, true, Some((lp, 500 * MINE)));

    let t = s.time_ms;
    let lp_nonce = s.accounts.get(&lp).unwrap().nonce;
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(rake),
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(myth),
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            tx_n(
                lp,
                lp_nonce,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(rake),
                    mine_amount: 1_000 * MINE,
                    token_amount: 200 * MINE,
                    min_lp: 1,
                },
            ),
            tx_n(
                lp,
                lp_nonce + 1,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(myth),
                    mine_amount: 1_000 * MINE,
                    token_amount: 200 * MINE,
                    min_lp: 1,
                },
            ),
        ],
    );

    let rake_backing_before = s.biz_pools.get(&rake).unwrap().backing;
    let myth_backing_before = s.biz_pools.get(&myth).unwrap().backing;

    let tr_nonce = s.accounts.get(&trader).unwrap().nonce;
    let fx1 = run(
        &mut s,
        t,
        vec![
            tx_n(
                trader,
                tr_nonce,
                TxBody::SpotSwap {
                    asset: SpotAsset::Biz(rake),
                    side: SpotSide::SellMine,
                    amount: 500 * MINE,
                    min_out: 1,
                },
            ),
            tx_n(
                trader,
                tr_nonce + 1,
                TxBody::SpotSwap {
                    asset: SpotAsset::Biz(myth),
                    side: SpotSide::SellMine,
                    amount: 500 * MINE,
                    min_out: 1,
                },
            ),
        ],
    );
    let mut rake_fees = 0u128;
    let mut myth_fees = 0u128;
    for e in &fx1 {
        if let Effect::SpotBatchCleared {
            asset,
            fee_holders,
            fee_lp,
            ..
        } = *e
        {
            if asset == SpotAsset::Biz(rake) {
                rake_fees += fee_holders;
                assert!(fee_lp > 0);
            } else if asset == SpotAsset::Biz(myth) {
                myth_fees += fee_holders;
                assert_eq!(fee_lp, 0);
            }
        }
    }
    assert!(rake_fees > 0 && myth_fees > 0);

    let trader_rake = s.biz_accounts.get(&(rake, trader)).unwrap().eligible;
    let trader_myth = s.biz_accounts.get(&(myth, trader)).unwrap().eligible;
    let tr_nonce2 = s.accounts.get(&trader).unwrap().nonce;
    let fx2 = run(
        &mut s,
        t,
        vec![
            tx_n(
                trader,
                tr_nonce2,
                TxBody::SpotSwap {
                    asset: SpotAsset::Biz(rake),
                    side: SpotSide::SellToken,
                    amount: trader_rake / 2,
                    min_out: 1,
                },
            ),
            tx_n(
                trader,
                tr_nonce2 + 1,
                TxBody::SpotSwap {
                    asset: SpotAsset::Biz(myth),
                    side: SpotSide::SellToken,
                    amount: trader_myth / 2,
                    min_out: 1,
                },
            ),
        ],
    );
    for e in &fx2 {
        if let Effect::SpotBatchCleared {
            asset, fee_holders, ..
        } = *e
        {
            if asset == SpotAsset::Biz(rake) {
                rake_fees += fee_holders;
            } else if asset == SpotAsset::Biz(myth) {
                myth_fees += fee_holders;
            }
        }
    }

    assert_eq!(
        s.biz_pools.get(&rake).unwrap().backing - rake_backing_before,
        rake_fees
    );
    assert_eq!(
        s.biz_pools.get(&myth).unwrap().backing - myth_backing_before,
        myth_fees
    );

    let lp_n = s.accounts.get(&lp).unwrap().nonce;
    let tr_n = s.accounts.get(&trader).unwrap().nonce;
    let fx3 = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::PoolAdmin {
                business: rake,
                call: Box::new(PoolAdmin::Close { period: 2 }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business: myth,
                call: Box::new(PoolAdmin::Close { period: 2 }),
            }),
            tx_n(lp, lp_n, TxBody::PoolClaim { business: rake }),
            tx_n(lp, lp_n + 1, TxBody::PoolClaim { business: myth }),
            tx_n(trader, tr_n, TxBody::PoolClaim { business: rake }),
            tx_n(trader, tr_n + 1, TxBody::PoolClaim { business: myth }),
        ],
    );
    assert!(!fx3.iter().any(|e| matches!(e, Effect::Refused { .. })));
    check_state(&s).unwrap();
}

#[test]
fn spot_session_key_trade_scope_and_apply_tracked_consistency() {
    let lp = id(1);
    let user = id(2);
    let play_key = id(20);
    let trade_key = id(21);
    let mut s = with_funded(&[(lp, 10_000 * MINE), (user, 5_000 * MINE)]);
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let t = s.time_ms;
    let exp = s.height + 1000;
    let lp_add = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let u_n = s.accounts.get(&user).unwrap().nonce;
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            lp_add,
            tx_n(
                user,
                u_n,
                TxBody::Authorise {
                    by: Authority::AccountKey,
                    grant: KeyGrant {
                        key: play_key,
                        scope: PLAY,
                        limit: 500 * MINE,
                        tips: 0,
                        expires: exp,
                    },
                },
            ),
            tx_n(
                user,
                u_n + 1,
                TxBody::Authorise {
                    by: Authority::AccountKey,
                    grant: KeyGrant {
                        key: trade_key,
                        scope: TRADE,
                        limit: 100 * MINE,
                        tips: 0,
                        expires: exp,
                    },
                },
            ),
        ],
    );

    let block = block_at(
        s.height + 1,
        t,
        vec![
            Item::Session {
                key: play_key,
                tx: Tx {
                    signer: user,
                    nonce: 0,
                    body: TxBody::SpotSwap {
                        asset: SpotAsset::Edge,
                        side: SpotSide::SellMine,
                        amount: 50 * MINE,
                        min_out: 1,
                    },
                },
            },
            Item::Session {
                key: trade_key,
                tx: Tx {
                    signer: user,
                    nonce: 0,
                    body: TxBody::SpotSwap {
                        asset: SpotAsset::Edge,
                        side: SpotSide::SellMine,
                        amount: 60 * MINE,
                        min_out: 1,
                    },
                },
            },
            Item::Session {
                key: trade_key,
                tx: Tx {
                    signer: user,
                    nonce: 1,
                    body: TxBody::SpotSwap {
                        asset: SpotAsset::Edge,
                        side: SpotSide::SellMine,
                        amount: 60 * MINE,
                        min_out: 1,
                    },
                },
            },
        ],
    );
    let (fx, changed) = apply_tracked(&mut s, &block);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::OutOfScope
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 2,
        why: Refusal::OverLimit
    }));
    assert!(changed.contains(&mine_kernel::Key::SpotPool(SpotAsset::Edge)));
    assert!(changed.contains(&mine_kernel::Key::HouseEdge(user)));
    assert!(edge_of(&s, &user).eligible > 0);
    check_state(&s).unwrap();
}

#[test]
fn spot_random_sequence_preserves_all_invariants() {
    let actors = [id(1), id(2), id(3), id(4)];
    let mut s = with_funded(&[
        (actors[0], 50_000 * MINE),
        (actors[1], 50_000 * MINE),
        (actors[2], 50_000 * MINE),
        (actors[3], 50_000 * MINE),
    ]);
    let rake = BusinessId(2);
    seed_eligible_edge(&mut s, actors[0], 400 * MINE);
    seed_eligible_edge(&mut s, actors[1], 200 * MINE);
    setup_biz_pool(&mut s, rake, actors[0], true, Some((actors[0], 500 * MINE)));

    let t = s.time_ms;
    let n0 = s.accounts.get(&actors[0]).unwrap().nonce;
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(rake),
                fee_bps: 25,
                holder_fee_bps: 25,
            }),
            tx_n(
                actors[0],
                n0,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Edge,
                    mine_amount: 2_000 * MINE,
                    token_amount: 200 * MINE,
                    min_lp: 1,
                },
            ),
            tx_n(
                actors[0],
                n0 + 1,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(rake),
                    mine_amount: 2_000 * MINE,
                    token_amount: 200 * MINE,
                    min_lp: 1,
                },
            ),
        ],
    );

    let initial_mine = total_mine(&s);
    let mut rng: u64 = 0x5eed_cafe_1234_5678;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    for step in 0..120u64 {
        let now = s.time_ms + if step % 20 == 19 { DAY_MS } else { 1_000 };
        let mut items = Vec::new();
        let mut nonces: [u64; 4] = [
            s.accounts.get(&actors[0]).unwrap().nonce,
            s.accounts.get(&actors[1]).unwrap().nonce,
            s.accounts.get(&actors[2]).unwrap().nonce,
            s.accounts.get(&actors[3]).unwrap().nonce,
        ];
        for _ in 0..3 {
            let idx = (next() % 4) as usize;
            let who = actors[idx];
            let asset = if next() % 2 == 0 {
                SpotAsset::Edge
            } else {
                SpotAsset::Biz(rake)
            };
            let op = next() % 6;
            let amt = ((next() % 40) + 1) as u128 * MINE;
            let body = match op {
                0 => TxBody::SpotSwap {
                    asset,
                    side: SpotSide::SellMine,
                    amount: amt,
                    min_out: 1,
                },
                1 => TxBody::SpotSwap {
                    asset,
                    side: SpotSide::SellToken,
                    amount: amt / 4 + 1,
                    min_out: 1,
                },
                2 => TxBody::SpotSetLimit {
                    asset,
                    side: if next() % 2 == 0 {
                        SpotSide::SellMine
                    } else {
                        SpotSide::SellToken
                    },
                    amount: amt / 2 + 1,
                    min_out: 1,
                },
                3 => TxBody::SpotCancelLimit { asset },
                4 => TxBody::SpotAddLiquidity {
                    asset,
                    mine_amount: amt,
                    token_amount: amt / 5 + 1,
                    min_lp: 1,
                },
                _ => {
                    let held = s.spot_lp.get(&(asset, who)).copied().unwrap_or(0);
                    TxBody::SpotRemoveLiquidity {
                        asset,
                        lp_shares: (held / 5).max(1),
                        min_mine: 0,
                        min_token: 0,
                    }
                }
            };
            items.push(tx_n(who, nonces[idx], body));
            nonces[idx] += 1;
        }
        if step % 20 == 19 {
            let period = s.biz_pools.get(&rake).unwrap().closed;
            items.push(Item::Chain(ChainInput::PoolAdmin {
                business: rake,
                call: Box::new(PoolAdmin::Close { period }),
            }));
        }
        let _ = run(&mut s, now, items);
        assert_eq!(total_mine(&s), initial_mine);
        let sum_edge_eligible: Amount = s
            .house_edge
            .keys()
            .map(|who| edge_of(&s, who).eligible)
            .sum();
        assert_eq!(sum_edge_eligible, s.house.supply);
        assert_eq!(
            sum_edge_eligible + escrowed_tokens(&s, SpotAsset::Edge),
            s.house.issued
        );
        check_state(&s).unwrap();
    }
}

#[test]
fn spot_delivers_actual_underlying_token_both_directions_with_exact_conservation() {
    let lp = id(1);
    let buyer = id(2);
    let funder = id(3);
    // Start above tier3_from so 100% of daily house earnings flow to eligible EDGE holders.
    let mut params = Params::settled(keys(), common::GENESIS_MS);
    params.fee_router_enabled = false;
    params.house.allocation = params.house.tier3_from;
    let mut s = with_funded_params(
        params,
        &[
            (lp, 30_000 * MINE),
            (buyer, 20_000 * MINE),
            (funder, 40_000 * MINE),
        ],
    );
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let rake = BusinessId(2);
    let myth = BusinessId(3);
    setup_biz_pool(&mut s, rake, funder, true, Some((lp, 400 * MINE)));
    setup_biz_pool(&mut s, myth, funder, true, Some((lp, 400 * MINE)));

    let mine_total = total_mine(&s);
    let edge_issued = s.house.issued;
    let rake_issued = s.biz_pools.get(&rake).unwrap().issued;
    let myth_issued = s.biz_pools.get(&myth).unwrap().issued;

    let t = s.time_ms;
    let lp_n = s.accounts.get(&lp).unwrap().nonce;
    let _ = run(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(rake),
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(myth),
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
            tx_n(
                lp,
                lp_n,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Edge,
                    mine_amount: 1_000 * MINE,
                    token_amount: 100 * MINE,
                    min_lp: 1,
                },
            ),
            tx_n(
                lp,
                lp_n + 1,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(rake),
                    mine_amount: 1_000 * MINE,
                    token_amount: 200 * MINE,
                    min_lp: 1,
                },
            ),
            tx_n(
                lp,
                lp_n + 2,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(myth),
                    mine_amount: 1_000 * MINE,
                    token_amount: 200 * MINE,
                    min_lp: 1,
                },
            ),
        ],
    );
    check_state(&s).unwrap();

    // 1. BUY EDGE (SellMine): debits MINE from buyer, delivers real EDGE to buyer's house_edge.
    let buy_mine = 250 * MINE;
    let pool_before = *s.spot_pools.get(&SpotAsset::Edge).unwrap();
    let (q_edge_out, q_h_fee, q_lp_fee) =
        quote_swap(&pool_before, SpotSide::SellMine, buy_mine).unwrap();
    let buyer_mine_before = s.accounts.get(&buyer).unwrap().mine;
    let house_cash_before = s.house.cash;
    assert_eq!(edge_of(&s, &buyer).eligible, 0);

    let buy_edge_tx = tx(
        &s,
        buyer,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: buy_mine,
            min_out: q_edge_out,
        },
    );
    let _ = run(&mut s, t, vec![buy_edge_tx]);

    // Exact two-asset accounting on Buy.
    assert_eq!(
        s.accounts.get(&buyer).unwrap().mine,
        buyer_mine_before - buy_mine
    );
    assert_eq!(edge_of(&s, &buyer).eligible, q_edge_out);
    let pool_after_buy = *s.spot_pools.get(&SpotAsset::Edge).unwrap();
    assert_eq!(
        pool_after_buy.mine_reserve,
        pool_before.mine_reserve + (buy_mine - q_h_fee)
    );
    assert_eq!(
        pool_after_buy.token_reserve,
        pool_before.token_reserve - q_edge_out
    );
    assert_eq!(s.house.cash - house_cash_before, q_h_fee);
    assert_eq!(q_h_fee + q_lp_fee, part(buy_mine, 30));
    assert_eq!(
        s.house.supply + escrowed_tokens(&s, SpotAsset::Edge),
        edge_issued
    );
    assert_eq!(total_mine(&s), mine_total);

    // Proof of genuine token delivery: buyer's delivered EDGE earns real house revenue on the next close.
    let r = s.house.next_round;
    let bet = tx(
        &s,
        funder,
        TxBody::HouseBet {
            round: r,
            game: GameId(CASINO_FIRST),
            stake: 300 * MINE,
            most_stake: 300 * MINE,
            max_profit: 300 * MINE,
            cost: 0,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: vec![],
            feed: 0,
            hand: None,
        },
    );
    let _ = run(
        &mut s,
        t,
        vec![
            bet,
            Item::Table(TableInput::HouseSettle {
                round: r,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    let _ = run(&mut s, t + DAY_MS, vec![]);
    let buyer_accrued = edge_of(&s, &buyer).accrued;
    assert!(
        buyer_accrued > 0,
        "delivered EDGE must earn real distributions on subsequent closes"
    );
    let buyer_mine_pre_claim = s.accounts.get(&buyer).unwrap().mine;
    let claim_tx = tx(&s, buyer, TxBody::HouseClaim);
    let now = s.time_ms;
    let _ = run(&mut s, now, vec![claim_tx]);
    assert_eq!(
        s.accounts.get(&buyer).unwrap().mine - buyer_mine_pre_claim,
        buyer_accrued
    );

    // 2. SELL EDGE (SellToken): debits buyer's real EDGE, delivers ordinary MINE back.
    let sell_edge_amt = edge_of(&s, &buyer).eligible;
    let pool_pre_sell = *s.spot_pools.get(&SpotAsset::Edge).unwrap();
    let (q_mine_out, q_sell_h, q_sell_lp) =
        quote_swap(&pool_pre_sell, SpotSide::SellToken, sell_edge_amt).unwrap();
    let buyer_mine_pre_sell = s.accounts.get(&buyer).unwrap().mine;
    let house_cash_pre_sell = s.house.cash;

    let sell_edge_tx = tx(
        &s,
        buyer,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellToken,
            amount: sell_edge_amt,
            min_out: q_mine_out,
        },
    );
    let now = s.time_ms;
    let _ = run(&mut s, now, vec![sell_edge_tx]);

    assert_eq!(edge_of(&s, &buyer).eligible, 0);
    assert_eq!(
        s.accounts.get(&buyer).unwrap().mine,
        buyer_mine_pre_sell + q_mine_out
    );
    let pool_after_sell = *s.spot_pools.get(&SpotAsset::Edge).unwrap();
    assert_eq!(
        pool_after_sell.token_reserve,
        pool_pre_sell.token_reserve + sell_edge_amt
    );
    assert_eq!(
        pool_after_sell.mine_reserve,
        pool_pre_sell.mine_reserve - (q_mine_out + q_sell_h)
    );
    assert_eq!(s.house.cash - house_cash_pre_sell, q_sell_h);
    assert_eq!(
        q_sell_h + q_sell_lp,
        part(q_mine_out + q_sell_h + q_sell_lp, 30)
    );

    // After selling all EDGE, future closes accrue 0 to buyer.
    let t_next = s.time_ms;
    let r2 = s.house.next_round;
    let bet2 = tx(
        &s,
        funder,
        TxBody::HouseBet {
            round: r2,
            game: GameId(CASINO_FIRST),
            stake: 100 * MINE,
            most_stake: 100 * MINE,
            max_profit: 100 * MINE,
            cost: 0,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: vec![],
            feed: 0,
            hand: None,
        },
    );
    let _ = run(
        &mut s,
        t_next,
        vec![
            bet2,
            Item::Table(TableInput::HouseSettle {
                round: r2,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    let _ = run(&mut s, t_next + DAY_MS, vec![]);
    assert_eq!(edge_of(&s, &buyer).accrued, 0);

    // 3. BUY + SELL on RAKE and MYTH: exact token delivery and conservation of both assets.
    for (biz, issued) in [(rake, rake_issued), (myth, myth_issued)] {
        let asset = SpotAsset::Biz(biz);
        let pool_b = *s.spot_pools.get(&asset).unwrap();
        let buy_amt = 200 * MINE;
        let (exp_tok, exp_h, _) = quote_swap(&pool_b, SpotSide::SellMine, buy_amt).unwrap();
        let buy_tx = tx(
            &s,
            buyer,
            TxBody::SpotSwap {
                asset,
                side: SpotSide::SellMine,
                amount: buy_amt,
                min_out: exp_tok,
            },
        );
        let now = s.time_ms;
        let _ = run(&mut s, now, vec![buy_tx]);
        assert_eq!(s.biz_accounts.get(&(biz, buyer)).unwrap().eligible, exp_tok);
        assert_eq!(
            s.spot_pools.get(&asset).unwrap().token_reserve,
            pool_b.token_reserve - exp_tok
        );
        assert_eq!(
            s.spot_pools.get(&asset).unwrap().mine_reserve,
            pool_b.mine_reserve + (buy_amt - exp_h)
        );
        assert_eq!(
            s.biz_pools.get(&biz).unwrap().supply + escrowed_tokens(&s, asset),
            issued
        );

        let pool_s = *s.spot_pools.get(&asset).unwrap();
        let (exp_mine, exp_sh, _) = quote_swap(&pool_s, SpotSide::SellToken, exp_tok).unwrap();
        let mine_pre = s.accounts.get(&buyer).unwrap().mine;
        let sell_tx = tx(
            &s,
            buyer,
            TxBody::SpotSwap {
                asset,
                side: SpotSide::SellToken,
                amount: exp_tok,
                min_out: exp_mine,
            },
        );
        let now = s.time_ms;
        let _ = run(&mut s, now, vec![sell_tx]);
        assert_eq!(s.biz_accounts.get(&(biz, buyer)).unwrap().eligible, 0);
        assert_eq!(s.accounts.get(&buyer).unwrap().mine, mine_pre + exp_mine);
        assert_eq!(
            s.spot_pools.get(&asset).unwrap().token_reserve,
            pool_s.token_reserve + exp_tok
        );
        assert_eq!(
            s.spot_pools.get(&asset).unwrap().mine_reserve,
            pool_s.mine_reserve - (exp_mine + exp_sh)
        );
        assert_eq!(
            s.biz_pools.get(&biz).unwrap().supply + escrowed_tokens(&s, asset),
            issued
        );
    }

    let sum_edge: Amount = s
        .house_edge
        .keys()
        .map(|who| edge_of(&s, who).eligible)
        .sum();
    assert_eq!(sum_edge, s.house.supply);
    assert_eq!(sum_edge + escrowed_tokens(&s, SpotAsset::Edge), edge_issued);
    assert_eq!(total_mine(&s), mine_total);
    check_state(&s).unwrap();
}

#[test]
fn spot_rejects_mine_only_shortcuts_and_requires_two_asset_reserves() {
    let lp = id(1);
    let mine_rich_no_edge = id(2);
    let mut s = with_funded(&[(lp, 20_000 * MINE), (mine_rich_no_edge, 50_000 * MINE)]);
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let t = s.time_ms;

    let _ = run(
        &mut s,
        t,
        vec![Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::Edge,
            fee_bps: 30,
            holder_fee_bps: 20,
        })],
    );

    // Unseeded pool cannot accept swaps (no synthetic MINE-only quoting).
    let swap_unseeded = tx(
        &s,
        mine_rich_no_edge,
        TxBody::SpotSwap {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: 100 * MINE,
            min_out: 1,
        },
    );
    let fx = run(&mut s, t, vec![swap_unseeded]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::PoolNotActive
    }));

    // Single-sided MINE-only or token-only LP seeding is refused.
    let n_lp = s.accounts.get(&lp).unwrap().nonce;
    let fx = run(
        &mut s,
        t,
        vec![
            tx_n(
                lp,
                n_lp,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Edge,
                    mine_amount: 1_000 * MINE,
                    token_amount: 0,
                    min_lp: 1,
                },
            ),
            tx_n(
                lp,
                n_lp + 1,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Edge,
                    mine_amount: 0,
                    token_amount: 50 * MINE,
                    min_lp: 1,
                },
            ),
        ],
    );
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::ZeroAmount
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 1,
        why: Refusal::ZeroAmount
    }));

    // Trying to seed without holding the underlying token fails atomically and preserves MINE.
    let rich_mine_before = s.accounts.get(&mine_rich_no_edge).unwrap().mine;
    let bad_seed = tx(
        &s,
        mine_rich_no_edge,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let fx = run(&mut s, t, vec![bad_seed]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::Insufficient
    }));
    assert_eq!(
        s.accounts.get(&mine_rich_no_edge).unwrap().mine,
        rich_mine_before
    );

    // Seed legitimately with both assets.
    let good_seed = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1_000 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let _ = run(&mut s, t, vec![good_seed]);

    // A MINE-rich trader holding 0 EDGE cannot sell EDGE (no cash-settled short / MINE-only shortcut).
    let n_rich = s.accounts.get(&mine_rich_no_edge).unwrap().nonce;
    let fx = run(
        &mut s,
        t,
        vec![
            tx_n(
                mine_rich_no_edge,
                n_rich,
                TxBody::SpotSwap {
                    asset: SpotAsset::Edge,
                    side: SpotSide::SellToken,
                    amount: MINE,
                    min_out: 1,
                },
            ),
            tx_n(
                mine_rich_no_edge,
                n_rich + 1,
                TxBody::SpotSetLimit {
                    asset: SpotAsset::Edge,
                    side: SpotSide::SellToken,
                    amount: MINE,
                    min_out: 1,
                },
            ),
        ],
    );
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::Insufficient
    }));
    assert!(fx.contains(&Effect::Refused {
        item: 1,
        why: Refusal::Insufficient
    }));
    assert_eq!(
        s.accounts.get(&mine_rich_no_edge).unwrap().mine,
        rich_mine_before
    );
    check_state(&s).unwrap();

    // Kernel invariant check_state rejects any corrupted MINE-only pool (token_reserve == 0 with lp_supply > 0).
    let mut bad_state = s.clone();
    bad_state
        .spot_pools
        .get_mut(&SpotAsset::Edge)
        .unwrap()
        .token_reserve = 0;
    assert!(matches!(
        check_state(&bad_state),
        Err(Breach::House(_)) | Err(Breach::Spot(_))
    ));
    // Even if house.issued were adjusted, check_spot independently rejects single-asset reserves.
    let removed = s.spot_pools.get(&SpotAsset::Edge).unwrap().token_reserve;
    bad_state.house.issued -= removed;
    assert!(matches!(check_state(&bad_state), Err(Breach::Spot(_))));
}

#[test]
fn spot_fee_routing_exact_split_holders_lps() {
    let lp = id(1);
    let trader = id(2);
    let funder = id(3);
    let mut s = with_funded(&[
        (lp, 40_000 * MINE),
        (trader, 30_000 * MINE),
        (funder, 40_000 * MINE),
    ]);
    seed_eligible_edge(&mut s, lp, 200 * MINE);
    let rake = BusinessId(2);
    let myth = BusinessId(3);
    setup_biz_pool(&mut s, rake, funder, true, Some((lp, 400 * MINE)));
    setup_biz_pool(&mut s, myth, funder, true, Some((lp, 400 * MINE)));

    // Snapshot every rule/studio/treasury account before any spot fees accrue.
    let rule_before = s.rule;
    let t = s.time_ms;
    let lp_n = s.accounts.get(&lp).unwrap().nonce;
    let _ = run(
        &mut s,
        t,
        vec![
            // EDGE: 30 bps total -> 20 bps holders, 10 bps LPs, per-trade studio_cut_bps = 0.
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 20,
            }),
            // RAKE: 30 bps total -> 30 bps holders, 0 bps LPs, per-trade studio_cut_bps = 0.
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(rake),
                fee_bps: 30,
                holder_fee_bps: 30,
            }),
            // MYTH: 30 bps total -> 0 bps holders, 30 bps LPs, per-trade studio_cut_bps = 0.
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(myth),
                fee_bps: 30,
                holder_fee_bps: 0,
            }),
            tx_n(
                lp,
                lp_n,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Edge,
                    mine_amount: 1_000 * MINE,
                    token_amount: 100 * MINE,
                    min_lp: 1,
                },
            ),
            tx_n(
                lp,
                lp_n + 1,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(rake),
                    mine_amount: 1_000 * MINE,
                    token_amount: 100 * MINE,
                    min_lp: 1,
                },
            ),
            tx_n(
                lp,
                lp_n + 2,
                TxBody::SpotAddLiquidity {
                    asset: SpotAsset::Biz(myth),
                    mine_amount: 1_000 * MINE,
                    token_amount: 100 * MINE,
                    min_lp: 1,
                },
            ),
        ],
    );

    // Verify split_mine_fee preserves exact total fee across odd wei amounts.
    for amt in [1u128, 333, 9_999, 10_001, 123_456_789_012_345_678] {
        let (h, l) = split_mine_fee(amt, 30, 20);
        assert_eq!(h + l, part(amt, 30));
    }

    let house_cash_0 = s.house.cash;
    let rake_back_0 = s.biz_pools.get(&rake).unwrap().backing;
    let myth_back_0 = s.biz_pools.get(&myth).unwrap().backing;

    // Odd amount to exercise exact wei splitting on both Buy and Sell.
    let buy_amt = 123 * MINE + 777;
    let tr_n = s.accounts.get(&trader).unwrap().nonce;
    let fx_buy = run(
        &mut s,
        t,
        vec![
            tx_n(
                trader,
                tr_n,
                TxBody::SpotSwap {
                    asset: SpotAsset::Edge,
                    side: SpotSide::SellMine,
                    amount: buy_amt,
                    min_out: 1,
                },
            ),
            tx_n(
                trader,
                tr_n + 1,
                TxBody::SpotSwap {
                    asset: SpotAsset::Biz(rake),
                    side: SpotSide::SellMine,
                    amount: buy_amt,
                    min_out: 1,
                },
            ),
            tx_n(
                trader,
                tr_n + 2,
                TxBody::SpotSwap {
                    asset: SpotAsset::Biz(myth),
                    side: SpotSide::SellMine,
                    amount: buy_amt,
                    min_out: 1,
                },
            ),
        ],
    );

    let (exp_edge_h, exp_edge_l) = split_mine_fee(buy_amt, 30, 20);
    let (exp_rake_h, exp_rake_l) = split_mine_fee(buy_amt, 30, 30);
    let (exp_myth_h, exp_myth_l) = split_mine_fee(buy_amt, 30, 0);
    assert_eq!(exp_rake_l, 0);
    assert_eq!(exp_myth_h, 0);

    for e in &fx_buy {
        if let Effect::SpotBatchCleared {
            asset,
            fee_holders,
            fee_lp,
            ..
        } = *e
        {
            match asset {
                SpotAsset::Edge => {
                    assert_eq!((fee_holders, fee_lp), (exp_edge_h, exp_edge_l));
                }
                SpotAsset::Biz(b) if b == rake => {
                    assert_eq!((fee_holders, fee_lp), (exp_rake_h, exp_rake_l));
                }
                SpotAsset::Biz(b) if b == myth => {
                    assert_eq!((fee_holders, fee_lp), (exp_myth_h, exp_myth_l));
                }
                _ => unreachable!(),
            }
        }
    }

    // Holder fee destinations received 100% of holder fees; MYTH (0% holder fee) received 0.
    assert_eq!(s.house.cash - house_cash_0, exp_edge_h);
    assert_eq!(
        s.biz_pools.get(&rake).unwrap().backing - rake_back_0,
        exp_rake_h
    );
    assert_eq!(s.biz_pools.get(&myth).unwrap().backing - myth_back_0, 0);

    // Trader sells every MYTH token back; LP on MYTH (100% LP fee) then withdraws and receives
    // strictly MORE MINE than originally deposited (1,000 MINE + both legs' LP fees + rounding).
    let trader_myth = s.biz_accounts.get(&(myth, trader)).unwrap().eligible;
    let sell_myth = tx(
        &s,
        trader,
        TxBody::SpotSwap {
            asset: SpotAsset::Biz(myth),
            side: SpotSide::SellToken,
            amount: trader_myth,
            min_out: 1,
        },
    );
    let _ = run(&mut s, t, vec![sell_myth]);

    let lp_myth_shares = *s.spot_lp.get(&(SpotAsset::Biz(myth), lp)).unwrap();
    let lp_mine_before = s.accounts.get(&lp).unwrap().mine;
    let lp_myth_before = s.biz_accounts.get(&(myth, lp)).unwrap().eligible;
    let rem_tx = tx(
        &s,
        lp,
        TxBody::SpotRemoveLiquidity {
            asset: SpotAsset::Biz(myth),
            lp_shares: lp_myth_shares,
            min_mine: 1_000 * MINE,
            min_token: 100 * MINE - 10_000,
        },
    );
    let _ = run(&mut s, t, vec![rem_tx]);

    // LP got back original ~100 MYTH (minus MINIMUM_LIQUIDITY dead-share dust) AND strictly more than 1,000 MINE from compounding LP fees.
    let returned_myth = s.biz_accounts.get(&(myth, lp)).unwrap().eligible - lp_myth_before;
    assert!(
        (100 * MINE - 10_000..100 * MINE).contains(&returned_myth),
        "expected ~100 MYTH minus dead-share dust, got {returned_myth}"
    );
    assert!(
        s.accounts.get(&lp).unwrap().mine - lp_mine_before > 1_000 * MINE,
        "LP must realize accumulated MINE-side swap fees on withdrawal"
    );

    // Studio / team / rule accounts took exactly 0.
    assert_eq!(s.rule, rule_before);
    check_state(&s).unwrap();
}

#[test]
fn aud10_minimum_liquidity_dead_shares_and_min_initial_seed() {
    let attacker = id(1);
    let lp = id(2);
    let mut s = with_funded(&[(attacker, 10_000 * MINE), (lp, 10_000 * MINE)]);
    seed_eligible_edge(&mut s, attacker, 500 * MINE);
    seed_eligible_edge(&mut s, lp, 500 * MINE);
    let t = s.time_ms;

    let _ = run(
        &mut s,
        t,
        vec![Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::Edge,
            fee_bps: 30,
            holder_fee_bps: 15,
        })],
    );

    // 1. Dust / extreme-ratio first seed (1 wei MINE, 100 EDGE) is refused.
    let dust_mine = tx(
        &s,
        attacker,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 1,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let fx = run(&mut s, t, vec![dust_mine]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::SpotSlippage
    }));
    assert_eq!(s.spot_pools[&SpotAsset::Edge].lp_supply, 0);

    // 2. Under-minimum token seed (100 MINE, 99 EDGE) is also refused.
    let small_tok = tx(
        &s,
        attacker,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 100 * MINE,
            token_amount: 99 * MINE,
            min_lp: 1,
        },
    );
    let fx = run(&mut s, t, vec![small_tok]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::SpotSlippage
    }));
    assert_eq!(s.spot_pools[&SpotAsset::Edge].lp_supply, 0);

    // 3. Valid initial seed permanently locks MINIMUM_LIQUIDITY (1,000) dead shares.
    let seed = tx(
        &s,
        lp,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 100 * MINE,
            token_amount: 100 * MINE,
            min_lp: 1,
        },
    );
    let fx = run(&mut s, t, vec![seed]);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let pool = s.spot_pools[&SpotAsset::Edge];
    let held = s.spot_lp[&(SpotAsset::Edge, lp)];
    assert_eq!(
        pool.lp_supply,
        held + mine_kernel::spot::MINIMUM_LIQUIDITY,
        "initial seed must permanently lock MINIMUM_LIQUIDITY dead shares"
    );
    check_state(&s).unwrap();

    // 4. Even after LP withdraws 100% of their shares, dead shares keep pool non-empty so it cannot be re-seeded.
    let exit = tx(
        &s,
        lp,
        TxBody::SpotRemoveLiquidity {
            asset: SpotAsset::Edge,
            lp_shares: held,
            min_mine: 1,
            min_token: 1,
        },
    );
    let fx = run(&mut s, t, vec![exit]);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let pool_after = s.spot_pools[&SpotAsset::Edge];
    assert_eq!(pool_after.lp_supply, mine_kernel::spot::MINIMUM_LIQUIDITY);
    assert!(pool_after.mine_reserve > 0 && pool_after.token_reserve > 0);
    assert!(!s.spot_lp.contains_key(&(SpotAsset::Edge, lp)));
    check_state(&s).unwrap();
}
