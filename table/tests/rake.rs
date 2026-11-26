//! RAKE's first consumer, end to end at the kernel boundary (`docs/build/RAKE.md` §5.5, §7):
//! poker's `settle` record → `apportion` attribution → `PoolCall::SettleActivity` reports whose
//! sums the pool verifies exactly. The product computes the vector; the pool only ever sees
//! `charged`, its own fee legs and each seat's `attributed` share.

mod common;

use common::*;
use mine_kernel::biz::{
    self, AssetKind, AttributionFormat, Cadence, ClaimStyle, CompartmentId, CustodyEntry,
    CustodyMap, DistributionRule, EligibilityRule, EmergencyRights, FeeLeg, GatesEvidence,
    IssuanceBasis, IssuanceRule, IssuanceTiming, Lifecycle, OwnershipAsset, PoolAdmin,
    PoolAuthority, PoolCall, PoolManifest, PoolState, ProductEntry, ProductRegistry, Rate,
    RegistryRule, RevenueSource, RiskPolicy, ShareRule,
};
use mine_kernel::{
    AccountId, Amount, Asset, Authority, BusinessId, ChainInput, Item, ProductId, TableInput, Tx,
    TxBody,
};
use mine_poker::rules::settle as settle_hand;
use mine_table::apportion;

/// Custom test business id (outside Day-0 genesis SPOT pools 1..=6); poker-hu's product slot.
const BIZ: BusinessId = BusinessId(102);
const POKE: ProductId = ProductId(13);

/// The manifest a test admits: every schedule value is the fixture's own — K1–K8 stay `[OPEN]`.
fn manifest(funder: AccountId) -> PoolManifest {
    PoolManifest {
        business_id: BIZ,
        policy_version: 1,
        keep_versions: 0,
        revenue_sources: vec![
            RevenueSource::ObligationFees { product: POKE },
            RevenueSource::Grant,
        ],
        custody_accounts: CustodyMap {
            entries: vec![
                CustodyEntry {
                    compartment: CompartmentId::Vault,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Payable,
                    asset: Asset::Mine,
                    owner: Some(funder),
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
            share: ShareRule::Flat(Rate { num: 1, den: 2 }),
            cadence: Cadence::Manual,
            min_sharing: 1,
        },
        risk_policy: RiskPolicy {
            obligation_bps: 10_000,
            long_obligation_bps: 10_000,
            window_bps: 10_000,
            open_bps: 10_000,
            window_ms: 60_000,
            min_capacity: 1,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::Allowlist(vec![POKE]),
            products: vec![],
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
            notice_epochs: 0,
            emergency: EmergencyRights {
                may_pause_obligations: true,
                may_wind_down: true,
            },
        },
    }
}

fn admin(call: PoolAdmin) -> Item {
    Item::Chain(ChainInput::PoolAdmin {
        business: BIZ,
        call: Box::new(call),
    })
}

fn pool(call: PoolCall) -> Item {
    Item::Table(TableInput::Pool {
        business: BIZ,
        call,
    })
}

fn accept(account: AccountId, locked: Amount) -> Item {
    pool(PoolCall::Accept {
        account,
        product: POKE,
        terms: biz::AcceptTerms {
            locked,
            worst: 0,
            basis: 0,
            basis_frac: 0,
            long: false,
        },
    })
}

fn vault(amount: Amount) -> FeeLeg {
    FeeLeg {
        payee: None,
        amount,
    }
}

/// Propose → qualify → fund → admit poker-hu (`PotWeighted`) → activate.
fn up(sim: &mut Sim) {
    sim.items(vec![
        admin(PoolAdmin::Propose {
            manifest: manifest(user(9)),
        }),
        admin(PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        }),
        Item::Tx(Tx {
            signer: user(9),
            nonce: sim.nonce(&user(9)),
            body: TxBody::PoolFund {
                business: BIZ,
                amount: 1_000_000,
            },
        }),
        admin(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: POKE,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [7; 32],
                attribution: AttributionFormat::PotWeighted,
            },
        }),
        admin(PoolAdmin::Activate),
    ]);
    assert_eq!(
        sim.kernel
            .biz_pools
            .get(&BIZ)
            .unwrap()
            .manifest
            .lifecycle
            .state,
        PoolState::Active
    );
}

/// The §5.5 mapping on a real hand: the button folds preflop, the big blind takes the pot.
/// `charged` is the product schedule's fixture (K5 stays open); `attributed` is
/// `apportion(charged, weights)`; `returned` is `gross − apportion(charged, pot_shares)`.
#[test]
fn poker_hand_settles_into_exact_attribution() {
    let mut sim = Sim::new(10, |_| {});
    up(&mut sim);
    let s = settle_hand(
        [600, 600],
        [9_400, 9_400],
        [false, true],
        [None, Some(1)],
        1,
    );
    assert_eq!(s.pot, 1_200);
    assert_eq!(s.weights, [600, 600]);
    assert_eq!(s.gross, [9_400, 10_600]);

    let charged: Amount = 60; // the product's ruled schedule on the raked pot — a fixture
    let attributed = apportion(charged, &[s.weights[0], s.weights[1]]);
    assert_eq!(attributed, vec![30, 30]);
    let rake_cost = apportion(charged, &[s.pot_shares[0], s.pot_shares[1]]);
    assert_eq!(rake_cost, vec![0, 60]);
    let returned = [s.gross[0] - rake_cost[0], s.gross[1] - rake_cost[1]];

    // Each seat's buy-in escrows as an obligation at seating; the hand's terminal settlement
    // then presents one `SettleActivity` per seat, all inside match 1.
    sim.items(vec![accept(user(1), 12_000), accept(user(2), 12_000)]);
    let settle = |obligation: u64, seat: usize| {
        pool(PoolCall::SettleActivity {
            obligation,
            returned: returned[seat],
            fees: vec![vault(attributed[seat])],
            rake: Some(biz::RakeReport {
                match_id: 1,
                attributed: attributed[seat],
                charged,
            }),
        })
    };
    let effects = sim.items(vec![settle(0, 0), settle(1, 1)]);
    assert_eq!(
        effects
            .iter()
            .filter(|e| matches!(e, mine_kernel::Effect::PoolAttributed { .. }))
            .count(),
        2
    );

    // The pool's verify: Σ attributed == charged == Σ fees, per match, emitted via D-505 events.
    let recorded: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            mine_kernel::Effect::MatchRakeRecorded {
                business,
                product,
                match_id,
                account,
                attributed,
                charged,
                ..
            } => Some((*business, *product, *match_id, *account, *attributed, *charged)),
            _ => None,
        })
        .collect();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded.iter().map(|r| r.4).sum::<u128>(), 60);
    for (i, r) in recorded.iter().enumerate() {
        assert_eq!(r.0, BIZ);
        assert_eq!(r.1, POKE);
        assert_eq!(r.2, 1);
        assert_eq!(r.3, [user(1), user(2)][i]);
        assert_eq!(r.4, attributed[i]);
        assert_eq!(r.5, charged);
    }
    // `AttributedRevenue` at rate 1:1 issued each seat its share — 30 units apiece.
    assert_eq!(sim.kernel.biz_pools.get(&BIZ).unwrap().issued, 60);
    assert_eq!(biz::account_of(&sim.kernel, BIZ, user(1)).cum_basis, 30);
    assert_eq!(biz::account_of(&sim.kernel, BIZ, user(2)).cum_basis, 30);

    // Replayed `TableInput::Pool` items cannot settle or issue twice: the obligation leaf is
    // the dedup key and the second presentation refuses.
    let issued = sim.kernel.biz_pools.get(&BIZ).unwrap().issued;
    let replayed = sim.items(vec![settle(0, 0), settle(1, 1)]);
    assert!(replayed
        .iter()
        .all(|e| matches!(e, mine_kernel::Effect::Refused { .. })));
    assert_eq!(sim.kernel.biz_pools.get(&BIZ).unwrap().issued, issued);
}

/// D-224 K5 poker rake end-to-end into RAKE: empty payee set (100% Vault), 2% capped at 5 BB,
/// "no flop, no drop" (0 rake pre-flop), 1:1 RAKE minted on settled rake only.
#[test]
fn poker_k5_no_flop_no_drop_and_5bb_cap_into_rake() {
    let mut sim = Sim::new(10, |_| {});
    // Launch RAKE manifest: empty payee set (100% Vault), non-transferable, flat 100%.
    let mut m = manifest(user(9));
    m.custody_accounts
        .entries
        .retain(|e| e.compartment != CompartmentId::Payable);
    m.ownership_asset.transferable = false;
    m.distribution_rule.share = ShareRule::Flat(Rate { num: 1, den: 1 });
    sim.items(vec![
        admin(PoolAdmin::Propose { manifest: m }),
        admin(PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        }),
        Item::Tx(Tx {
            signer: user(9),
            nonce: sim.nonce(&user(9)),
            body: TxBody::PoolFund {
                business: BIZ,
                amount: 1_000_000,
            },
        }),
        admin(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: POKE,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [7; 32],
                attribution: AttributionFormat::PotWeighted,
            },
        }),
        admin(PoolAdmin::Activate),
    ]);

    let bb: Amount = 100;
    // Hand 1: pre-flop fold ("no flop, no drop") => 0 rake, 0 RAKE minted.
    let preflop = settle_hand(
        [600, 600],
        [9_400, 9_400],
        [false, true],
        [None, Some(1)],
        1,
    );
    let charged_pre = mine_poker::rules::rake_k5(preflop.pot, bb, false);
    assert_eq!(charged_pre, 0);
    sim.items(vec![accept(user(1), 10_000), accept(user(2), 10_000)]);
    sim.items(vec![
        pool(PoolCall::SettleActivity {
            obligation: 0,
            returned: preflop.gross[0],
            fees: vec![],
            rake: Some(biz::RakeReport {
                match_id: 1,
                attributed: 0,
                charged: 0,
            }),
        }),
        pool(PoolCall::SettleActivity {
            obligation: 1,
            returned: preflop.gross[1],
            fees: vec![],
            rake: Some(biz::RakeReport {
                match_id: 1,
                attributed: 0,
                charged: 0,
            }),
        }),
    ]);
    assert_eq!(sim.kernel.biz_pools.get(&BIZ).unwrap().issued, 0);

    // Hand 2: post-flop deep all-in pot (40,000 chips = 400 BB) => 2% = 800, capped at 5 BB = 500.
    let deep = settle_hand(
        [20_000, 20_000],
        [0, 0],
        [true, true],
        [Some(10), Some(5)],
        1,
    );
    let charged_deep = mine_poker::rules::rake_k5(deep.pot, bb, true);
    assert_eq!(charged_deep, 500, "2% of 40,000 capped at 5 BB = 500");
    let attr = apportion(charged_deep, &[deep.weights[0], deep.weights[1]]);
    assert_eq!(attr, vec![250, 250]);
    let cost = apportion(charged_deep, &[deep.pot_shares[0], deep.pot_shares[1]]);
    sim.items(vec![
        pool(PoolCall::Accept {
            account: user(1),
            product: POKE,
            terms: biz::AcceptTerms {
                locked: 20_000,
                worst: 20_000,
                basis: 0,
                basis_frac: 0,
                long: false,
            },
        }),
        pool(PoolCall::Accept {
            account: user(2),
            product: POKE,
            terms: biz::AcceptTerms {
                locked: 20_000,
                worst: 20_000,
                basis: 0,
                basis_frac: 0,
                long: false,
            },
        }),
    ]);
    // Fee-bearing loser settles first (escrow margin covers vault(500)), then winner completes
    // the match's exact 250/250 PotWeighted attribution.
    sim.items(vec![
        pool(PoolCall::SettleActivity {
            obligation: 3,
            returned: deep.gross[1] - cost[1],
            fees: vec![vault(charged_deep)],
            rake: Some(biz::RakeReport {
                match_id: 2,
                attributed: attr[1],
                charged: charged_deep,
            }),
        }),
        pool(PoolCall::SettleActivity {
            obligation: 2,
            returned: deep.gross[0] - cost[0],
            fees: vec![],
            rake: Some(biz::RakeReport {
                match_id: 2,
                attributed: attr[0],
                charged: charged_deep,
            }),
        }),
    ]);
    assert_eq!(sim.kernel.biz_pools.get(&BIZ).unwrap().issued, 500);
    assert_eq!(biz::account_of(&sim.kernel, BIZ, user(1)).cum_basis, 250);
    assert_eq!(biz::account_of(&sim.kernel, BIZ, user(2)).cum_basis, 250);
    assert_eq!(sim.kernel.biz_pools.get(&BIZ).unwrap().payables_unpaid, 0);
}
