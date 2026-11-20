//! Drop-token spot market rules (`docs/build/TRADE-SPOT-MARKETS.md`, `chain/kernel/src/spot.rs`):
//! EDGE/MINE, RAKE/MINE, MYTH/MINE batch-cleared AMM, resting limit orders, dormant pool
//! inventory, 0% studio / MINE-denominated holder fee routing, and conservation invariants S1–S7.

mod common;

use mine_kernel::biz::{
    AcceptTerms, AssetKind, Cadence, CustodyEntry, CustodyMap, DistributionRule, EmergencyRights,
    GatesEvidence, IssuanceBasis, IssuanceRule, IssuanceTiming, Lifecycle, OwnershipAsset,
    PoolAdmin, PoolAuthority, PoolCall, PoolManifest, PoolState, ProductRegistry, Rate,
    RegistryRule, RevenueSource, RiskPolicy, ShareRule,
};
use mine_kernel::house::{edge_of, CASINO_FIRST};
use mine_kernel::invariants::{check_state, total_mine};
use mine_kernel::keys::{PLAY, TRADE};
use mine_kernel::num::cmp_products;
use mine_kernel::spot::{quote_swap, MAX_FEE_BPS};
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
            min_mine: 1_000 * MINE,
            min_token: 100 * MINE,
        },
    );
    let fx = run(&mut s, t, vec![good_rem]);
    assert!(fx.contains(&Effect::SpotLiquidityRemoved {
        asset: SpotAsset::Edge,
        account: lp,
        mine: 1_000 * MINE,
        tokens: 100 * MINE,
        lp_burned: shares,
    }));
    assert_eq!(s.house.issued, issued_before);
    assert_eq!(edge_of(&s, &lp).eligible, 200 * MINE);
    check_state(&s).unwrap();
}

#[test]
fn edge_spot_swap_batch_netting_and_holder_fees_zero_studio() {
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
    params.house.allocation = params.house.tier3_from;
    let mut s = with_funded_params(params, &[(alice, 20_000 * MINE), (bob, 5_000 * MINE)]);
    seed_eligible_edge(&mut s, alice, 100 * MINE);

    let t = s.time_ms;
    let add_lp = tx(
        &s,
        alice,
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: 500 * MINE,
            token_amount: 50 * MINE,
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
    assert_eq!(s.house.supply, 50 * MINE);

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
        check_state(&s).unwrap();
    }
}
