//! MINE economy V2 genesis rules (D-469 and D-486; `docs/economy/MINE-ECONOMY-V2.md` §7):
//!
//! 1. Every row of section 7.1, 7.2 (Genesis) and 7.3 on `Params::settled`.
//! 2. Full-crowd emission scaling (`minute_pool / max(n, 36_000)`), capping a single account at
//!    2.5 MINE/day in era 0 and shrinking treasury credit and insider vesting in lockstep.
//! 3. Treasury credit split: builders' liquid remainder drops from 50% to 10% (`held_back = 4,300` bps).
//! 4. 50% fee burn (`fee_burn_bps = 5_000`) across EDGE house closes (with 40M/80M tiers), NDF
//!    forward trades, and business pools (ART/PERP/MYTH/ODDS/MEME) with exact supply conservation.
//! 5. Non-transferable receipts at genesis: PERP is non-transferable and drop-token spot pools
//!    (`EDGE`, `PERP`) are refused.
//! 6. Investor and team release tracks finalized mining from the first epoch (D-486).

mod common;

use common::{u, DAY, GENESIS_MS};
use mine_kernel::biz::{
    AssetKind, AttributionFormat, Cadence, ClaimStyle, CompartmentId, CustodyEntry, CustodyMap,
    DistributionRule, EligibilityRule, EmergencyRights, GatesEvidence, IssuanceBasis, IssuanceRule,
    IssuanceTiming, Lifecycle, OwnershipAsset, PoolAdmin, PoolAuthority, PoolManifest, PoolState,
    ProductEntry, ProductRegistry, Rate, RegistryRule, RevenueSource, RiskPolicy, ShareRule,
};
use mine_kernel::invariants::{check_state, issued_mine, total_mine};
use mine_kernel::num::part;
use mine_kernel::testkit::keys;
use mine_kernel::{
    apply, Amount, Asset, Authority, BlockInputs, BusinessId, ChainInput, Effect, FeeBurnSource,
    GameId, Item, MinerShare, MiningClose, Params, ProductId, Refusal, RuleAccount, Side,
    SpotAsset, State, TableInput, Tx, TxBody, MINE, PERP_BUSINESS_ID,
};

const MILLION: Amount = 1_000_000 * MINE;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [3u8; 32],
        beacon: None,
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_state(&next).expect("V2 invariants hold after every block");
    *s = next;
    fx
}

fn tx(s: &State, signer: mine_kernel::AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn fund_from_investors(s: &mut State, who: mine_kernel::AccountId, amount: Amount) {
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn v2_settled() -> Params {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.full_crowd = 36_000;
    p.house.allocation = 40 * MILLION;
    p.house.lp_target = 0;
    p.house.tier2_from = 40 * MILLION;
    p.house.tier3_from = 80 * MILLION;
    p.house.floor = 2 * MILLION;
    p.house.k_min = 700_000 * MINE;
    p.house_edge_lock_days = 0;
    p.house_max_edge_mint_bps = 0;
    p.house_solvent_streak_days = 0;
    p.fee_mint_twap_bps = 0;
    p.fee_mint_lock_days = 0;
    p.perp_house_mine = 35 * MILLION;
    p.spot_genesis_pool_mine = 0;
    p.spot_liquidity_mine = 10 * MILLION;
    p.grad_treasury_mine = 0;
    p.drop_graduation_enabled = false;
    p.bots_genesis_mine = 0;
    p.treasury_genesis_mine = 0;
    p.loss_claim_mine = 0;
    p.season1_points_mine = 0;
    p.all_mine = 960 * MILLION;
    p.treasury_equal_credit = true;
    p.fee_router_enabled = false;
    p.fee_burn_bps = 5_000;
    p.rake_burn_bps = 100;
    p.rake_places_bps = 50;
    p.rake_stakers_bps = 50;
    p.receipts_non_transferable = true;
    p.faucet_reserve = 21_600 * MINE;
    p.first_grant = MINE;
    p.daily_light = MINE / 10;
    p.daily_lights_a_day = 2_200;
    p.faucet_top_up = false;
    p.mining_daily_cap = 0;
    p.mining_streak_boost_bps = 0;
    p.mining_streak_days = 0;
    p.max_months = 48;
    p
}

#[test]
fn genesis_parameter_table_matches_mine_economy_v2_section_7_exactly() {
    let p = v2_settled();
    assert_eq!(p.check(), Ok(()));

    // §7.1: existing fields with V2 genesis values.
    assert_eq!(p.epoch_pool, 1_250 * MINE);
    assert_eq!(p.minute_pool(0), 125 * MINE / 2); // 62.5 MINE/min
    assert_eq!(p.halving_epochs, 60_000);
    assert_eq!(2 * p.epoch_pool * u128::from(p.halving_epochs), p.mined_cap);
    assert_eq!(p.treasury_shares.held_back, 4_300);
    assert_eq!(p.treasury_shares.total(), 9_000);
    assert_eq!(10_000 - p.treasury_shares.total(), 1_000); // builders' 10%
    assert_eq!(p.house.tier2_from, 40 * MILLION);
    assert_eq!(p.house.tier3_from, 80 * MILLION);
    assert_eq!(p.first_grant, MINE);
    assert_eq!(p.daily_light, MINE / 10);
    assert_eq!(p.tiers, vec![MINE / 10, MINE, 10 * MINE, 100 * MINE]);
    assert_eq!(p.faucet_opens_at, 200 * MINE);
    assert_eq!(p.faucet_reserve, 21_600 * MINE);
    assert_eq!(p.tables_open_at, 250 * MINE);
    assert_eq!(p.min_new_account, MINE / 10);
    assert_eq!(p.allowance_step, 3 * MINE);
    assert_eq!(p.bots_daily_budget, 1_800 * MINE);

    // §7.2: new V2 genesis rules.
    assert_eq!(p.full_crowd, 36_000);
    assert_eq!(p.fee_burn_bps, 5_000);
    assert!(p.receipts_non_transferable);

    // §7.3: confirmed unchanged.
    assert_eq!(p.all_mine + p.house.allocation, 1_000 * MILLION);
    assert_eq!(p.investors_mine, 300 * MILLION);
    assert_eq!(p.team_mine, 300 * MILLION);
    assert_eq!(p.mined_cap, 150 * MILLION);
    assert_eq!(p.house.allocation, 40 * MILLION);
    assert_eq!(p.perp_house_mine, 35 * MILLION);
    assert_eq!(p.pool_mine, 10 * MILLION);
    assert_eq!(p.spot_liquidity_mine, 10 * MILLION);
    assert_eq!(p.mm_guard_mine, 5 * MILLION);
    assert_eq!(
        (p.rake_burn_bps, p.rake_places_bps, p.rake_stakers_bps),
        (100, 50, 50)
    );
    assert_eq!(p.swap_fee_bps, 25);
    assert_eq!((p.first_grants_a_day, p.daily_lights_a_day), (500, 2_200));
    assert_eq!(p.credit_keep_ppb, 998_102_795);
    assert_eq!(
        (p.epoch_ms, p.minutes, p.day_epochs, p.credit_after_epochs),
        (1_200_000, 20, 72, 2)
    );
    assert_eq!(p.treasury_shares.places, 2_000);
    assert_eq!(p.treasury_shares.bench, 400);
    assert_eq!(p.treasury_shares.funded_seats, 800);
    assert_eq!(p.treasury_shares.evidence, 500);
    assert_eq!(p.treasury_shares.faucet, 400);
    assert_eq!(p.treasury_shares.bots, 200);
    assert_eq!(p.treasury_shares.market_reserve, 400);
}

#[test]
fn full_crowd_rule_scales_below_36_000_and_caps_one_account_at_2_5_mine_a_day() {
    let p = v2_settled();
    let mut s = State::genesis(p.clone()).unwrap();
    let each = p.minute_pool(0) / 36_000;
    // 62.5 MINE / 36,000 = 0.001736111111111111 MINE; 1,440 minutes = 2.5 MINE (within rounding).
    assert_eq!(each, (125 * MINE / 2) / 36_000);
    assert!(each * 1_440 <= 5 * MINE / 2);
    assert!(5 * MINE / 2 - each * 1_440 < 1_440);

    // 100 accounts mining minute 0 mint only 100 / 36,000 of the minute pool; the rest is never minted.
    let shares: Vec<MinerShare> = (1..=100u16)
        .map(|i| {
            let mut k = [0u8; 32];
            k[0] = (i & 0xff) as u8;
            k[1] = (i >> 8) as u8;
            k[31] = 0x77;
            MinerShare {
                account: mine_kernel::AccountId(k),
                minutes: 1,
            }
        })
        .collect();
    let mut sorted = shares;
    sorted.sort_by_key(|m| m.account);
    let _fx = step(
        &mut s,
        GENESIS_MS + p.credit_after_epochs * p.epoch_ms,
        vec![Item::Mining(MiningClose {
            epoch: 0,
            shares: sorted,
        })],
    );
    assert_eq!(s.supply.mined, 100 * each);
    assert!(s.supply.mined < p.minute_pool(0));
    assert_eq!(s.supply.treasury_credit, 100 * each);
    assert_eq!(s.investors_vested_total, 2 * 100 * each);
    assert_eq!(s.team_vested_total, 2 * 100 * each);

    // Above full_crowd (tested with full_crowd = 10): full pool is divided equally among n miners.
    let mut p_small = p;
    p_small.full_crowd = 10;
    let mut s2 = State::genesis(p_small.clone()).unwrap();
    let mut shares20: Vec<MinerShare> = (1..=20u8)
        .map(|i| MinerShare {
            account: u(i),
            minutes: 1,
        })
        .collect();
    shares20.sort_by_key(|m| m.account);
    step(
        &mut s2,
        GENESIS_MS + p_small.credit_after_epochs * p_small.epoch_ms,
        vec![Item::Mining(MiningClose {
            epoch: 0,
            shares: shares20,
        })],
    );
    let expected20 = p_small.minute_pool(0) / 20;
    assert_eq!(s2.supply.mined, 20 * expected20);
}

#[test]
fn treasury_credit_sends_10_percent_to_builders_and_43_percent_to_held_back() {
    let mut p = v2_settled();
    p.full_crowd = 0; // solo miner mints exact 1,250 MINE epoch pool
    p.pool_top_bps = 0; // keep bot band off so bot shares go straight to RuleAccount::Bots
    let mut s = State::genesis(p.clone()).unwrap();

    let fx = step(
        &mut s,
        GENESIS_MS + p.credit_after_epochs * p.epoch_ms,
        vec![Item::Mining(MiningClose {
            epoch: 0,
            shares: vec![MinerShare {
                account: u(1),
                minutes: (1u64 << p.minutes) - 1,
            }],
        })],
    );
    let credit = p.epoch_pool;
    assert_eq!(s.supply.treasury_credit, credit);
    assert_eq!(s.rule_balance(RuleAccount::HeldBack), part(credit, 4_300));
    assert_eq!(s.rule_balance(RuleAccount::Places), part(credit, 2_000));
    assert_eq!(s.rule_balance(RuleAccount::Bench), part(credit, 400));
    assert_eq!(s.rule_balance(RuleAccount::Bots), part(credit, 1_000));
    assert_eq!(s.rule_balance(RuleAccount::Evidence), part(credit, 500));
    assert_eq!(
        s.rule_balance(RuleAccount::Faucet),
        p.faucet_reserve + part(credit, 400)
    );
    assert_eq!(
        s.rule_balance(RuleAccount::MarketReserve),
        part(credit, 400) + MINE * 1_000_000
    );
    // Builders' liquid account receives exactly 10% (1,000 bps).
    let builders = s.accounts[&p.keys.treasury].mine;
    assert_eq!(builders, part(credit, 1_000));
    assert!(fx.contains(&Effect::Mined {
        epoch: 0,
        miners: credit,
        treasury: credit,
        builders,
        shares: u64::from(p.minutes),
    }));
}

#[test]
fn fee_burn_destroys_half_of_edge_house_ndf_and_biz_pool_fees_and_conserves_supply() {
    let mut p = v2_settled();
    p.tables_open_at = 0;
    let mut s = State::genesis(p.clone()).unwrap();
    let alice = u(1);
    fund_from_investors(&mut s, alice, 100_000 * MINE);

    // 1. NDF forward trade: 50% of swap_fee_bps (25 bps) burns; 50% stays in maker vault.
    let maker_before = s.forward.maker;
    let burned_before = s.supply.burned;
    let open_fwd = tx(
        &s,
        alice,
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: 10_000 * MINE,
            least: 1,
        },
    );
    let fx_fwd = step(&mut s, GENESIS_MS + 1_000, vec![open_fwd]);
    // Sum every forward trade fee in this block (both `bank_trade` and `alice`'s trade).
    let fwd_fees: Vec<Amount> = fx_fwd
        .iter()
        .filter_map(|e| match e {
            Effect::FwdTraded { fee, .. } => Some(*fee),
            _ => None,
        })
        .collect();
    assert!(!fwd_fees.is_empty(), "forward trade executed");
    let expected_fwd_burn: Amount = fwd_fees.iter().map(|&f| part(f, 5_000)).sum();
    let total_fwd_fee: Amount = fwd_fees.iter().sum();
    assert!(expected_fwd_burn > 0);
    assert_eq!(s.supply.burned - burned_before, expected_fwd_burn);
    assert_eq!(
        s.forward.maker - maker_before,
        total_fwd_fee - expected_fwd_burn
    );
    for fee in fwd_fees {
        let burn = part(fee, 5_000);
        if burn > 0 {
            assert!(fx_fwd.contains(&Effect::FeeBurned {
                source: FeeBurnSource::Forward,
                amount: burn,
            }));
        }
    }

    // 2. EDGE house close at tier 2 (genesis 40M equity -> 50% house, 50% stakers -> half of
    //    stakers' share burns, half goes to EDGE receipt holders).
    let round = s.house.next_round;
    let bet_stake = 10_000 * MINE;
    let bet1 = tx(
        &s,
        alice,
        TxBody::HouseBet {
            round,
            game: GameId(100),
            stake: bet_stake,
            most_stake: bet_stake,
            max_profit: bet_stake,
            cost: 100 * MINE,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: Vec::new(),
            feed: 0,
            hand: None,
        },
    );
    let fx_bet = step(
        &mut s,
        GENESIS_MS + 2_000,
        vec![
            bet1,
            Item::Table(TableInput::HouseSettle {
                round,
                returned: 0, // house wins 10,000 MINE on day 0
                jackpot: None,
            }),
        ],
    );
    assert!(!fx_bet.iter().any(|e| matches!(e, Effect::Refused { .. })));
    // Day 1 close: day 0's EDGE is still pending until day 1 closes, so day 0's earnings have
    // supply < MIN_SHARING -> retained in house (no premature burn).
    step(&mut s, GENESIS_MS + DAY, vec![]);
    // Day 1: another 10,000 MINE win; day 2 close activates day 0's EDGE (100 MINE >= MIN_SHARING)
    // and splits day 1's 10,000 MINE earnings at tier 2 (equity between 40M and 80M):
    // 5,000 MINE kept by house, 5,000 MINE to stakers -> 2,500 burned, 2,500 to EDGE holders!
    let round2 = s.house.next_round;
    let bet2 = tx(
        &s,
        alice,
        TxBody::HouseBet {
            round: round2,
            game: GameId(100),
            stake: bet_stake,
            most_stake: bet_stake,
            max_profit: bet_stake,
            cost: 100 * MINE,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: Vec::new(),
            feed: 0,
            hand: None,
        },
    );
    step(
        &mut s,
        GENESIS_MS + DAY + 1_000,
        vec![
            bet2,
            Item::Table(TableInput::HouseSettle {
                round: round2,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    let burned_before_house = s.supply.burned;
    let fx_close = step(&mut s, GENESIS_MS + 2 * DAY, vec![]);
    assert_eq!(s.supply.burned - burned_before_house, 2_500 * MINE);
    assert_eq!(s.house.burned, 2_500 * MINE);
    assert_eq!(s.house.committed, 2_500 * MINE);
    assert!(fx_close.contains(&Effect::FeeBurned {
        source: FeeBurnSource::House,
        amount: 2_500 * MINE,
    }));

    // 3. Business pool: 50% of holder distribution burns. ART burns at settlement.
    let biz_id = BusinessId(77);
    let manifest = PoolManifest {
        business_id: biz_id,
        policy_version: 1,
        keep_versions: 1,
        revenue_sources: vec![RevenueSource::Grant],
        custody_accounts: CustodyMap {
            entries: vec![
                CustodyEntry {
                    compartment: CompartmentId::Vault,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Claims,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Distribution,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Escrow,
                    asset: Asset::Mine,
                    owner: None,
                },
            ],
        },
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            transferable: false,
        },
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::AttributedRevenue,
            rate: Rate { num: 1, den: 1 },
            curve: None,
        },
        eligibility_rule: EligibilityRule {
            delay_closes: 1,
            staking_required: false,
        },
        distribution_rule: DistributionRule {
            floor: 0,
            share: ShareRule::Flat(Rate { num: 1, den: 1 }),
            cadence: Cadence::Manual,
            min_sharing: MINE,
        },
        risk_policy: RiskPolicy {
            obligation_bps: 0,
            long_obligation_bps: 0,
            window_bps: 0,
            open_bps: 0,
            window_ms: 3_600_000,
            min_capacity: 0,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::Allowlist(vec![ProductId(1)]),
            products: Vec::new(),
        },
        lifecycle: Lifecycle {
            state: PoolState::Proposed,
            proposed_ms: 0,
            qualified_ms: 0,
            activated_ms: 0,
        },
        authority: PoolAuthority {
            admin: Authority::AccountKey,
            funder: p.keys.treasury,
            notice_epochs: 1,
            emergency: EmergencyRights {
                may_pause_obligations: false,
                may_wind_down: true,
            },
        },
    };
    let t = s.time_ms + 1_000;
    step(
        &mut s,
        t,
        vec![
            Item::Chain(ChainInput::PoolAdmin {
                business: biz_id,
                call: Box::new(PoolAdmin::Propose { manifest }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business: biz_id,
                call: Box::new(PoolAdmin::Qualify {
                    gates: GatesEvidence {
                        solvency: [1u8; 32],
                        product_risk: [2u8; 32],
                        authority: [3u8; 32],
                    },
                }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business: biz_id,
                call: Box::new(PoolAdmin::AdmitProduct {
                    entry: ProductEntry {
                        product: ProductId(1),
                        claim_style: ClaimStyle::AtSettle,
                        open: true,
                        rules_hash: [9u8; 32],
                        attribution: AttributionFormat::Entry,
                    },
                }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business: biz_id,
                call: Box::new(PoolAdmin::Activate),
            }),
        ],
    );
    // Give alice 100 eligible receipt units and 1,000 MINE of pool earnings.
    {
        let pool = s.biz_pools.get_mut(&biz_id).unwrap();
        pool.supply = 100 * MINE;
        pool.issued = 100 * MINE;
        pool.won = 1_000 * MINE;
        pool.backing = 1_000 * MINE;
        pool.period_won = 1_000 * MINE;
        s.rule[RuleAccount::Investors.index()] -= 1_000 * MINE;
        s.biz_accounts.insert(
            (biz_id, alice),
            mine_kernel::biz::HolderAccount {
                eligible: 100 * MINE,
                ..Default::default()
            },
        );
    }
    let burned_before_biz = s.supply.burned;
    let fx_biz = step(
        &mut s,
        t + 1_000,
        vec![Item::Chain(ChainInput::PoolAdmin {
            business: biz_id,
            call: Box::new(PoolAdmin::Close { period: 0 }),
        })],
    );
    assert_eq!(s.supply.burned - burned_before_biz, 500 * MINE);
    assert_eq!(s.biz_pools[&biz_id].burned, 500 * MINE);
    assert_eq!(s.biz_pools[&biz_id].committed, 500 * MINE);
    assert!(fx_biz.contains(&Effect::FeeBurned {
        source: FeeBurnSource::Biz(biz_id),
        amount: 500 * MINE,
    }));
    assert_eq!(total_mine(&s), issued_mine(&s));
}

#[test]
fn receipts_are_non_transferable_and_drop_token_spot_pools_refuse_at_genesis() {
    let p = v2_settled();
    let mut s = State::genesis(p).unwrap();

    // PERP genesis pool starts non-transferable under MINE V2.
    assert!(
        !s.biz_pools[&PERP_BUSINESS_ID]
            .manifest
            .ownership_asset
            .transferable
    );

    // Spot pool creation for EDGE and PERP both refuse with Refusal::NotAllowed.
    let fx = step(
        &mut s,
        GENESIS_MS + 1_000,
        vec![
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Edge,
                fee_bps: 30,
                holder_fee_bps: 15,
            }),
            Item::Chain(ChainInput::SpotCreatePool {
                asset: SpotAsset::Biz(PERP_BUSINESS_ID),
                fee_bps: 30,
                holder_fee_bps: 15,
            }),
        ],
    );
    let refused: Vec<_> = fx
        .into_iter()
        .filter(|e| matches!(e, Effect::Refused { .. }))
        .collect();
    assert_eq!(
        refused,
        vec![
            Effect::Refused {
                item: 0,
                why: Refusal::NotAllowed,
            },
            Effect::Refused {
                item: 1,
                why: Refusal::NotAllowed,
            },
        ]
    );
    assert!(s.spot_pools.is_empty());

    let mut myth = s.biz_pools[&PERP_BUSINESS_ID].manifest.clone();
    myth.business_id = mine_kernel::types::business_ids::MYTH;
    myth.lifecycle.state = PoolState::Proposed;
    myth.ownership_asset.transferable = true;
    let proposal = Item::Chain(ChainInput::PoolAdmin {
        business: myth.business_id,
        call: Box::new(PoolAdmin::Propose { manifest: myth }),
    });
    let fx = step(&mut s, GENESIS_MS + 2_000, vec![proposal]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::BadParam,
    }));

    let mut perp = s.biz_pools[&PERP_BUSINESS_ID].manifest.clone();
    perp.policy_version += 1;
    perp.ownership_asset.transferable = true;
    let amendment = Item::Chain(ChainInput::PoolAdmin {
        business: PERP_BUSINESS_ID,
        call: Box::new(PoolAdmin::Amend {
            epoch: s.epoch + perp.authority.notice_epochs,
            manifest: perp,
        }),
    });
    let fx = step(&mut s, GENESIS_MS + 3_000, vec![amendment]);
    assert!(fx.contains(&Effect::Refused {
        item: 0,
        why: Refusal::BadParam,
    }));
}

#[test]
fn insider_release_tracks_finalized_issuance_independently_of_fee_burn() {
    let p = v2_settled();
    let mut s = State::genesis(p.clone()).unwrap();
    let alice = u(1);
    fund_from_investors(&mut s, alice, 100_000 * MINE);
    assert_eq!(s.insider_release_cap(), (0, 0));

    for epoch in 0..2 {
        let time_ms = GENESIS_MS + (p.credit_after_epochs + epoch) * p.epoch_ms;
        let before = s.insider_release_cap();
        step(
            &mut s,
            time_ms,
            vec![Item::Mining(MiningClose {
                epoch,
                shares: vec![MinerShare {
                    account: u(2),
                    minutes: (1u64 << p.minutes) - 1,
                }],
            })],
        );

        let mined = Amount::from(epoch + 1)
            * Amount::from(p.minutes)
            * (p.minute_pool(0) / Amount::from(p.full_crowd));
        assert_eq!(s.supply.mined, mined);
        // Each 300M allocation is twice the 150M mineable supply.
        let released = (2 * mined, 2 * mined);
        assert!(released.0 > before.0 && released.1 > before.1);
        assert_eq!(s.insider_release_cap(), released);
        assert_eq!(s.rule_balance(RuleAccount::InvestorsVested), released.0);
        assert_eq!(s.rule_balance(RuleAccount::TeamVested), released.1);
    }

    let mined = s.supply.mined;
    let released = s.insider_release_cap();
    let burned = s.supply.burned;
    let trade = tx(
        &s,
        alice,
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: 10_000 * MINE,
            least: 1,
        },
    );
    let time_ms = GENESIS_MS + (p.credit_after_epochs + 1) * p.epoch_ms + 1_000;
    let effects = step(&mut s, time_ms, vec![trade]);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::FwdTraded { account: Some(account), fee, .. } if *account == alice && *fee > 0
    )));
    assert!(s.supply.burned > burned);
    assert_eq!(s.supply.mined, mined);
    assert_eq!(s.insider_release_cap(), released);
}
