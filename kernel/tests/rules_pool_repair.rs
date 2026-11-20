//! The ASTRA E2E pool/table repairs (lane `kernel-pool-repair`), one defect a test:
//!
//! - F1: an obligation's issuance terms and eligibility delay bind at accept — a manifest
//!   amendment never moves what an accepted obligation earns or when its units join the supply.
//! - F2: rational-rate issuance carries its remainder exactly on the holder account, so
//!   partitioned and combined activity over the same account issue identically for every
//!   denominator, with fractional bases, across closes and across rate respellings.
//! - F3: a losing settlement's forfeited escrow lands in backing and drains the FIFO queue in
//!   the same transition — `queue_debt > 0` never stands beside `backing > 0`.
//! - F4: a fee payable is covered by money actually removed from backing; an unfunded payable
//!   refuses the whole settlement atomically.
//! - F5: an ordinary settle on a non-refundable table refuses without mutation, and `SettlePot`'s
//!   dust agrees with `PotPaid` and the per-seat rake ledger for every permitted split.

mod common;

use common::*;
use mine_kernel::biz::{self, *};
use mine_kernel::num::part;
use mine_kernel::{
    Amount, Authority, BusinessId, ChainInput, Effect, Item, ProductId, Refusal, TableId,
    TableInput, TxBody, MINE,
};

const B: BusinessId = BusinessId(7);
const B2: BusinessId = BusinessId(8);
const P: ProductId = ProductId(0);

const GATES: GatesEvidence = GatesEvidence {
    solvency: [1; 32],
    product_risk: [2; 32],
    authority: [3; 32],
};

/// A manifest whose issuance rule and eligibility delay the test chooses; the rest is the
/// small honest shape `rules_biz` uses.
fn manifest(
    b: BusinessId,
    funder: mine_kernel::AccountId,
    rule: IssuanceRule,
    delay: u64,
) -> PoolManifest {
    PoolManifest {
        business_id: b,
        policy_version: 1,
        keep_versions: 0,
        revenue_sources: vec![
            RevenueSource::ObligationFees { product: P },
            RevenueSource::ObligationNet { product: P },
            RevenueSource::Grant,
        ],
        custody_accounts: CustodyMap::default(),
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            transferable: false,
        },
        issuance_rule: rule,
        eligibility_rule: EligibilityRule {
            delay_closes: delay,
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
            window_ms: MINUTE,
            min_capacity: 1,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::AuthorityOnly,
            products: vec![P],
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

/// The `rules_biz` shape: units at par on the settled-loss basis, one close of eligibility.
fn rule() -> IssuanceRule {
    IssuanceRule {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::ExpectedCost,
        rate: Rate { num: 1, den: 1 },
        curve: None,
    }
}

fn admin(b: BusinessId, call: PoolAdmin) -> Item {
    Item::Chain(ChainInput::PoolAdmin {
        business: b,
        call: Box::new(call),
    })
}

fn pool(b: BusinessId, call: PoolCall) -> Item {
    Item::Table(TableInput::Pool { business: b, call })
}

fn accept(
    b: BusinessId,
    account: mine_kernel::AccountId,
    locked: Amount,
    worst: Amount,
    basis: Amount,
) -> Item {
    accept_frac(b, account, locked, worst, basis, 0)
}

fn accept_frac(
    b: BusinessId,
    account: mine_kernel::AccountId,
    locked: Amount,
    worst: Amount,
    basis: Amount,
    basis_frac: u128,
) -> Item {
    pool(
        b,
        PoolCall::Accept {
            account,
            product: P,
            terms: biz::AcceptTerms {
                locked,
                worst,
                basis,
                basis_frac,
                long: false,
            },
        },
    )
}

fn settle_ob(b: BusinessId, obligation: u64, returned: Amount) -> Item {
    pool(
        b,
        PoolCall::SettleActivity {
            obligation,
            returned,
            fees: vec![],
            rake: None,
        },
    )
}

fn settle_fees(b: BusinessId, obligation: u64, returned: Amount, fees: Vec<FeeLeg>) -> Item {
    pool(
        b,
        PoolCall::SettleActivity {
            obligation,
            returned,
            fees,
            rake: None,
        },
    )
}

fn close(b: BusinessId, period: u64) -> Item {
    admin(b, PoolAdmin::Close { period })
}

fn ledger(c: &Chain, b: BusinessId) -> &PoolLedger {
    c.s.biz_pools.get(&b).expect("the pool exists")
}

fn holder(c: &Chain, b: BusinessId, who: mine_kernel::AccountId) -> HolderAccount {
    biz::account_of(&c.s, b, who)
}

/// Proposes, qualifies, funds and activates `b` under `rule`/`delay`; the funder mines first.
fn up(
    c: &mut Chain,
    b: BusinessId,
    funder: mine_kernel::AccountId,
    fund: Amount,
    rule: IssuanceRule,
    delay: u64,
) {
    let need: Vec<(mine_kernel::AccountId, u32)> = [u(1), u(2), u(3), u(4), u(5)]
        .into_iter()
        .filter(|w| c.mine_of(*w) == 0)
        .map(|w| (w, 1))
        .collect();
    if !need.is_empty() {
        c.fund(&need);
    }
    if fund > 0 {
        let mut mined = c.mine_of(funder);
        while mined < fund {
            c.fund(&[(funder, 60)]);
            mined = c.mine_of(funder);
        }
    }
    c.ok(vec![admin(
        b,
        PoolAdmin::Propose {
            manifest: manifest(b, funder, rule, delay),
        },
    )]);
    c.ok(vec![admin(b, PoolAdmin::Qualify { gates: GATES })]);
    if fund > 0 {
        c.run(
            funder,
            TxBody::PoolFund {
                business: b,
                amount: fund,
            },
        );
    }
    c.ok(vec![admin(b, PoolAdmin::Activate)]);
    assert_eq!(ledger(c, b).manifest.lifecycle.state, PoolState::Active);
}

/// Lands a manifest amendment scheduled for the current epoch.
fn amend(c: &mut Chain, b: BusinessId, m: PoolManifest) {
    c.ok(vec![admin(
        b,
        PoolAdmin::Amend {
            manifest: m,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
}

// ---- F1: the obligation's terms bind at accept ----

#[test]
fn fee_permission_binds_when_the_obligation_is_accepted() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE, rule(), 1);
    c.ok(vec![accept(B, u(1), MINE, 0, 0)]);
    let mut changed = ledger(&c, B).manifest.clone();
    changed.policy_version += 1;
    changed
        .revenue_sources
        .retain(|source| *source != RevenueSource::ObligationFees { product: P });
    amend(&mut c, B, changed);
    c.ok(vec![accept(B, u(2), MINE, 0, 0)]);
    let payee = PayeeRef {
        kind: 0,
        id: u(5).0,
    };
    let fees = vec![FeeLeg {
        payee: Some(payee),
        amount: MINE,
    }];
    c.refuse_item(settle_fees(B, 1, 0, fees.clone()), Refusal::NotAllowed);
    assert!(c.s.biz_obligations.contains_key(&(B, 1)));
    assert!(!c.s.biz_payables.contains_key(&(B, payee)));
    c.ok(vec![settle_fees(B, 0, 0, fees)]);
    assert_eq!(c.s.biz_payables.get(&(B, payee)), Some(&MINE));
    assert!(c.s.biz_obligations.contains_key(&(B, 1)));
    assert!(!c.s.biz_obligations.contains_key(&(B, 0)));
}

#[test]
fn adding_a_fee_source_does_not_authorize_older_obligations() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE, rule(), 1);
    let source = RevenueSource::ObligationFees { product: P };
    let mut without_fees = ledger(&c, B).manifest.clone();
    without_fees.policy_version += 1;
    without_fees.revenue_sources.retain(|s| *s != source);
    amend(&mut c, B, without_fees);
    c.ok(vec![accept(B, u(1), MINE, 0, 0)]);

    let mut with_fees = ledger(&c, B).manifest.clone();
    with_fees.policy_version += 1;
    with_fees.revenue_sources.push(source);
    amend(&mut c, B, with_fees);
    c.ok(vec![accept(B, u(2), MINE, 0, 0)]);
    let payee = PayeeRef {
        kind: 0,
        id: u(5).0,
    };
    let fees = vec![FeeLeg {
        payee: Some(payee),
        amount: MINE,
    }];
    c.refuse_item(settle_fees(B, 0, 0, fees.clone()), Refusal::NotAllowed);
    assert!(c.s.biz_obligations.contains_key(&(B, 0)));
    assert!(!c.s.biz_payables.contains_key(&(B, payee)));
    c.ok(vec![settle_fees(B, 1, 0, fees)]);
    assert_eq!(c.s.biz_payables.get(&(B, payee)), Some(&MINE));
    assert!(!c.s.biz_obligations.contains_key(&(B, 1)));
    assert!(c.s.biz_obligations.contains_key(&(B, 0)));
}

#[test]
fn obligation_terms_bind_at_accept() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE, rule(), 1);
    c.ok(vec![accept(B, u(1), MINE, 0, 100)]);
    // Amend everything the settlement path used to read live: rate, timing, basis and the
    // eligibility delay — once before a close and once after it.
    let mut m2 = manifest(
        B,
        u(9),
        IssuanceRule {
            timing: IssuanceTiming::AtAccept,
            basis: IssuanceBasis::SettledLoss,
            rate: Rate { num: 1, den: 1000 },
            curve: None,
        },
        5,
    );
    m2.policy_version = 2;
    amend(&mut c, B, m2);
    assert_eq!(ledger(&c, B).manifest.issuance_rule.rate.den, 1000);
    c.ok(vec![close(B, 0)]);
    let mut m3 = manifest(
        B,
        u(9),
        IssuanceRule {
            timing: IssuanceTiming::AtPeriodClose,
            basis: IssuanceBasis::AttributedRevenue,
            rate: Rate { num: 1, den: 9999 },
            curve: None,
        },
        9,
    );
    m3.policy_version = 3;
    amend(&mut c, B, m3);
    // The settle reads the frozen terms: rate 1/1 on the frozen basis 100, `AtSettle`, delay 1.
    c.ok(vec![settle_ob(B, 0, MINE)]);
    let p = ledger(&c, B);
    assert_eq!(
        p.issued, 100,
        "the amended rate/basis/timing moved an accepted obligation"
    );
    // Issued while period 1 was open under the frozen one-close delay: activation close is 2,
    // not the amended delay's.
    assert_eq!(c.s.biz_pending.get(&(B, 2)), Some(&100));
    assert_eq!(c.s.biz_pending.get(&(B, 10)), None);
    // And the frozen delay, not the amended one, decides when the units join the supply.
    c.ok(vec![close(B, 1)]);
    assert_eq!(ledger(&c, B).supply, 0);
    c.ok(vec![close(B, 2)]);
    assert_eq!(ledger(&c, B).supply, 100);
    assert_eq!(holder(&c, B, u(1)).eligible, 100);
}

#[test]
fn obligation_terms_bind_for_at_accept_timing() {
    // The mirror: an obligation accepted under `AtAccept` minted at accept even though the
    // manifest amends timing away before it settles — settling it mints nothing again.
    let mut c = Chain::settled();
    let at_accept = IssuanceRule {
        timing: IssuanceTiming::AtAccept,
        basis: IssuanceBasis::ExpectedCost,
        rate: Rate { num: 1, den: 2 },
        curve: None,
    };
    up(&mut c, B, u(9), 1_000 * MINE, at_accept, 1);
    c.ok(vec![accept(B, u(1), MINE, 0, 10)]);
    // Basis 10 at rate 1/2 minted 5 units at accept.
    assert_eq!(ledger(&c, B).issued, 5);
    let mut m2 = manifest(B, u(9), rule(), 1);
    m2.policy_version = 2;
    amend(&mut c, B, m2);
    // A second accept under the amended terms is `AtSettle`: nothing mints now.
    c.ok(vec![accept(B, u(1), MINE, 0, 10)]);
    assert_eq!(ledger(&c, B).issued, 5);
    // Settling the first (AtAccept-frozen) obligation does not mint again; settling the
    // second does, at the amended 1/1 rate on basis 10.
    c.ok(vec![settle_ob(B, 0, MINE)]);
    assert_eq!(ledger(&c, B).issued, 5);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    assert_eq!(ledger(&c, B).issued, 15);
}

#[test]
fn curve_issuance_uses_accumulated_basis_before_pricing() {
    let mut c = Chain::settled();
    let curve = IssuanceCurve {
        r: 2 * SCALE,
        f: 1,
        s: 1,
    };
    let terms = IssuanceRule {
        basis: IssuanceBasis::CumulativeCurve,
        curve: Some(curve),
        ..rule()
    };
    up(&mut c, B, u(9), 1_000 * MINE, terms, 1);
    up(&mut c, B2, u(8), 1_000 * MINE, terms, 1);
    for id in 0..4 {
        c.ok(vec![
            accept_frac(B, u(1), MINE, 0, 0, SCALE / 2),
            settle_ob(B, id, MINE),
        ]);
    }
    c.ok(vec![accept(B2, u(1), MINE, 0, 2), settle_ob(B2, 0, MINE)]);
    for pool in [B, B2] {
        assert_eq!(ledger(&c, pool).issued, 3);
        let a = holder(&c, pool, u(1));
        assert_eq!((a.cum_basis, a.frac), (2, 0));
    }
}

// ---- F2: exact cumulative issuance for arbitrary rational rates ----

#[test]
fn curve_partition_survives_a_close_and_a_delay_amendment() {
    let mut c = Chain::settled();
    let curve = IssuanceCurve {
        r: 2 * SCALE,
        f: 1,
        s: 1,
    };
    let terms = IssuanceRule {
        basis: IssuanceBasis::CumulativeCurve,
        curve: Some(curve),
        ..rule()
    };
    for (pool, funder) in [(B, u(9)), (B2, u(8))] {
        up(&mut c, pool, funder, 1_000 * MINE, terms, 1);
        c.ok(vec![accept_frac(pool, u(1), MINE, 0, 0, SCALE / 2)]);
    }
    // B's old obligation settles before the close; B2 holds it until after the new one.
    c.ok(vec![settle_ob(B, 0, MINE)]);
    assert_eq!(holder(&c, B, u(1)).frac, SCALE / 2);
    for (pool, funder) in [(B, u(9)), (B2, u(8))] {
        c.ok(vec![close(pool, 0)]);
        let mut next = manifest(pool, funder, terms, 2);
        next.policy_version = 2;
        amend(&mut c, pool, next);
    }
    c.ok(vec![
        accept_frac(B, u(1), MINE, 0, 0, SCALE / 2),
        accept(B, u(1), MINE, 0, 1),
        accept_frac(B2, u(1), MINE, 0, 1, SCALE / 2),
    ]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    assert_eq!(ledger(&c, B).issued, 2, "two half inputs reach the knee");
    c.ok(vec![
        settle_ob(B, 2, MINE),
        settle_ob(B2, 1, MINE),
        settle_ob(B2, 0, MINE),
    ]);
    for pool in [B, B2] {
        assert_eq!(
            ledger(&c, pool).issued,
            3,
            "same cumulative input above the knee"
        );
        let holder = holder(&c, pool, u(1));
        assert_eq!((holder.cum_basis, holder.frac), (2, 0));
    }
}

#[test]
fn curve_price_amendment_cannot_straddle_open_obligations() {
    let mut c = Chain::settled();
    let terms = |r| IssuanceRule {
        basis: IssuanceBasis::CumulativeCurve,
        curve: Some(IssuanceCurve { r, f: 1, s: 1 }),
        ..rule()
    };
    for (pool, funder) in [(B, u(9)), (B2, u(8))] {
        up(&mut c, pool, funder, 1_000 * MINE, terms(2 * SCALE), 1);
        c.ok(vec![accept_frac(pool, u(1), MINE, 0, 0, SCALE / 2)]);
        // Amending curve pricing while an obligation is open is refused cleanly.
        let mut next = manifest(pool, funder, terms(4 * SCALE), 1);
        next.policy_version = 2;
        c.refuse_item(
            admin(
                pool,
                PoolAdmin::Amend {
                    manifest: next.clone(),
                    epoch: c.s.epoch,
                },
            ),
            Refusal::PoolAdmission,
        );
        // Also refused when transitioning off CumulativeCurve with open obligations.
        let mut off_curve = manifest(pool, funder, rule(), 1);
        off_curve.policy_version = 2;
        c.refuse_item(
            admin(
                pool,
                PoolAdmin::Amend {
                    manifest: off_curve,
                    epoch: c.s.epoch,
                },
            ),
            Refusal::PoolAdmission,
        );
        // Settle the open obligation first, then schedule the curve price change for a future epoch.
        c.ok(vec![settle_ob(pool, 0, MINE)]);
        let amend_epoch = c.s.epoch + 1;
        c.ok(vec![admin(
            pool,
            PoolAdmin::Amend {
                manifest: next,
                epoch: amend_epoch,
            },
        )]);
        // New obligations cannot straddle a pending curve change before its epoch arrives.
        c.refuse_item(
            accept_frac(pool, u(1), MINE, 0, 0, SCALE / 2),
            Refusal::PoolAdmission,
        );
        // Advance into the amendment epoch so `due` activates the new curve.
        c.after(c.s.params.epoch_ms, vec![]);
        // Once the new curve is live, accept both fractional and whole obligations.
        c.ok(vec![
            accept_frac(pool, u(1), MINE, 0, 0, SCALE / 2),
            accept(pool, u(1), MINE, 0, 1),
        ]);
    }
    // Reversing settlement order after the curve change yields identical ownership.
    for (pool, order) in [(B, [1, 2]), (B2, [2, 1])] {
        for id in order {
            c.ok(vec![settle_ob(pool, id, MINE)]);
        }
        let account = holder(&c, pool, u(1));
        assert_eq!((account.cum_basis, account.frac), (2, 0));
    }
    assert_eq!(ledger(&c, B).issued, ledger(&c, B2).issued);
    assert_eq!(ledger(&c, B).issued, 6);
}

/// Two pools with the same honest shape but caller-chosen rates; `u(1)`'s obligations on each
/// must issue identically however the basis partitions.
fn two_rate_pools(c: &mut Chain, rate_a: Rate, rate_b: Rate) {
    up(
        c,
        B,
        u(9),
        1_000 * MINE,
        IssuanceRule {
            rate: rate_a,
            ..rule()
        },
        1,
    );
    up(
        c,
        B2,
        u(8),
        1_000 * MINE,
        IssuanceRule {
            rate: rate_b,
            ..rule()
        },
        1,
    );
}

#[test]
fn partitioned_and_combined_issue_identically() {
    let mut c = Chain::settled();
    // B: two obligations of basis 1 at rate 1/2, a close between their settles.
    // B2: one obligation of basis 2 at the same rate.
    two_rate_pools(&mut c, Rate { num: 1, den: 2 }, Rate { num: 1, den: 2 });
    c.ok(vec![
        accept(B, u(1), MINE, 0, 1),
        accept(B, u(1), MINE, 0, 1),
        accept(B2, u(1), MINE, 0, 2),
    ]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    c.ok(vec![settle_ob(B, 1, MINE), settle_ob(B2, 0, MINE)]);
    assert_eq!(ledger(&c, B).issued, 1);
    assert_eq!(ledger(&c, B2).issued, 1);
    // The carried remainder is the same stream state on both sides; the pending buckets may
    // sit under different closes because the settles happened in different periods.
    let a = holder(&c, B, u(1));
    let b = holder(&c, B2, u(1));
    assert_eq!(a.issue_rem, b.issue_rem);
    let pending_units = |h: &HolderAccount| h.pending.iter().map(|(_, u)| *u).sum::<u128>();
    assert_eq!(pending_units(&a), pending_units(&b));
}

#[test]
fn non_decimal_denominators_issue_identically() {
    let mut c = Chain::settled();
    // Rate 1/7 — a denominator no fixed decimal scale represents — over three partitions and
    // one combined basis of 3, with closes interleaved.
    two_rate_pools(&mut c, Rate { num: 1, den: 7 }, Rate { num: 1, den: 7 });
    c.ok(vec![
        accept(B, u(1), MINE, 0, 1),
        accept(B, u(1), MINE, 0, 1),
        accept(B, u(1), MINE, 0, 1),
        accept(B2, u(1), MINE, 0, 3),
    ]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    c.ok(vec![close(B, 1)]);
    c.ok(vec![settle_ob(B, 2, MINE), settle_ob(B2, 0, MINE)]);
    // floor(3/7) = 0 on both — but the remainder must be identical, so a fourth unit tips both.
    assert_eq!(ledger(&c, B).issued, 0);
    assert_eq!(ledger(&c, B2).issued, 0);
    assert_eq!(
        holder(&c, B, u(1)).issue_rem,
        holder(&c, B2, u(1)).issue_rem
    );
    c.ok(vec![
        accept(B, u(1), MINE, 0, 4),
        accept(B2, u(1), MINE, 0, 4),
    ]);
    c.ok(vec![settle_ob(B, 3, MINE), settle_ob(B2, 1, MINE)]);
    // floor(7/7) = 1 on both.
    assert_eq!(ledger(&c, B).issued, 1);
    assert_eq!(ledger(&c, B2).issued, 1);
    assert_eq!(
        holder(&c, B, u(1)).issue_rem,
        holder(&c, B2, u(1)).issue_rem
    );
    let pending_units = |h: &HolderAccount| h.pending.iter().map(|(_, u)| *u).sum::<u128>();
    assert_eq!(
        pending_units(&holder(&c, B, u(1))),
        pending_units(&holder(&c, B2, u(1)))
    );
}

#[test]
fn fractional_basis_and_respelling_keep_one_stream() {
    let mut c = Chain::settled();
    // B issues two half-unit bases (basis_frac = SCALE/2 each) under rate 2/4 — then the
    // manifest respells the same rate 1/2 before a third half unit. B2 issues the combined
    // basis 1.5 at 1/2 directly: floor(1.5/2) = 0, remainder 0.75 on both.
    up(
        &mut c,
        B,
        u(9),
        1_000 * MINE,
        IssuanceRule {
            rate: Rate { num: 2, den: 4 },
            ..rule()
        },
        1,
    );
    up(
        &mut c,
        B2,
        u(8),
        1_000 * MINE,
        IssuanceRule {
            rate: Rate { num: 1, den: 2 },
            ..rule()
        },
        1,
    );
    let half = biz::SCALE / 2;
    c.ok(vec![
        accept_frac(B, u(1), MINE, 0, 0, half),
        accept_frac(B2, u(1), MINE, 0, 0, 3 * half),
    ]);
    c.ok(vec![settle_ob(B, 0, MINE), settle_ob(B2, 0, MINE)]);
    // Amend B's rate spelling 2/4 -> 1/2 (the same reduced rate) before the second half lands.
    let mut m2 = manifest(
        B,
        u(9),
        IssuanceRule {
            rate: Rate { num: 1, den: 2 },
            ..rule()
        },
        1,
    );
    m2.policy_version = 2;
    amend(&mut c, B, m2);
    c.ok(vec![accept_frac(B, u(1), MINE, 0, 0, half)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    c.ok(vec![accept_frac(B, u(1), MINE, 0, 0, half)]);
    c.ok(vec![settle_ob(B, 2, MINE)]);
    assert_eq!(ledger(&c, B).issued, 0);
    assert_eq!(ledger(&c, B2).issued, 0);
    // Three half-bases plus the respelling are the same 1.5-unit stream as B2's one combined
    // basis: identical remainder state, and a further unit tips both identically.
    let a = holder(&c, B, u(1));
    let b = holder(&c, B2, u(1));
    assert_eq!(a.issue_rem, b.issue_rem);
    let pending_units = |h: &HolderAccount| h.pending.iter().map(|(_, u)| *u).sum::<u128>();
    assert_eq!(pending_units(&a), pending_units(&b));
    c.ok(vec![
        accept(B, u(1), MINE, 0, 1),
        accept(B2, u(1), MINE, 0, 1),
    ]);
    c.ok(vec![settle_ob(B, 3, MINE), settle_ob(B2, 1, MINE)]);
    // floor(2.5/2) = 1 on both.
    assert_eq!(ledger(&c, B).issued, 1);
    assert_eq!(ledger(&c, B2).issued, 1);
}

// ---- F3: forfeited escrow drains the queue in the same settle ----

/// Stands the pool's backing empty the way `rules_biz`'s fifo test does.
fn drain(c: &mut Chain, b: BusinessId, amount: Amount) {
    let p = c.s.biz_pools.get_mut(&b).unwrap();
    p.backing -= amount;
    p.allocation -= amount;
    c.s.accounts
        .get_mut(&treasury())
        .expect("the treasury")
        .mine += amount;
}

#[test]
fn losing_settle_pays_the_fifo_queue() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 100 * MINE, rule(), 1);
    c.ok(vec![
        accept(B, u(1), 10 * MINE, 40 * MINE, 0),
        accept(B, u(2), 10 * MINE, 40 * MINE, 0),
    ]);
    drain(&mut c, B, 100 * MINE);
    // The first win finds no backing and queues.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    assert_eq!(ledger(&c, B).queue_debt, 40 * MINE);
    assert_eq!(ledger(&c, B).backing, 0);
    // The second loses 6 of its 10 escrow: the forfeited margin lands in backing and the FIFO
    // head is paid in the same transition — C6 holds with no close or fund in between.
    let effects = c.ok(vec![settle_ob(B, 1, 4 * MINE)]);
    let paid: Vec<(mine_kernel::AccountId, Amount)> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::PoolQueuePaid {
                account, amount, ..
            } => Some((*account, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(paid, vec![(u(1), 6 * MINE)]);
    let p = ledger(&c, B);
    assert_eq!(p.queue_debt, 34 * MINE);
    assert_eq!(p.backing, 0, "backing beside unpaid debt is the C6 breach");
}

#[test]
fn settle_queue_with_fees_and_multiple_settlements() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE, rule(), 1);
    c.ok(vec![
        accept(B, u(1), 10 * MINE, 40 * MINE, 0),
        accept(B, u(2), 10 * MINE, 40 * MINE, 0),
        accept(B, u(3), 10 * MINE, 40 * MINE, 0),
        accept(B, u(4), 10 * MINE, 40 * MINE, 0),
    ]);
    drain(&mut c, B, 1_000 * MINE);
    // A win queues 40 of u(1)'s profit.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    assert_eq!(ledger(&c, B).queue_debt, 40 * MINE);
    // A mixed-fee loss lands margin + vault fee in backing and drains what it can: margin 6
    // funds the legs' escrow part (1 + 3), leaving 2 revenue plus the vault's own 1 — 3 paid.
    let payee = PayeeRef {
        kind: 0,
        id: u(5).0,
    };
    let fees = vec![
        FeeLeg {
            payee: None,
            amount: MINE,
        },
        FeeLeg {
            payee: Some(payee),
            amount: 3 * MINE,
        },
    ];
    let effects = c.ok(vec![settle_fees(B, 1, 4 * MINE, fees)]);
    let queue_paid: Amount = effects
        .iter()
        .filter_map(|e| match e {
            Effect::PoolQueuePaid { amount, .. } => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(queue_paid, 3 * MINE);
    let p = ledger(&c, B);
    assert_eq!(p.queue_debt, 37 * MINE);
    assert_eq!(p.backing, 0);
    // The payable ledger holds exactly the leg's amount.
    assert_eq!(c.s.biz_payables.get(&(B, payee)), Some(&(3 * MINE)));
    // Two settlements in one block: the first queues a new debt head, the second's forfeited
    // escrow lands and the drain pays it FIFO in the same block.
    let effects = c.ok(vec![settle_ob(B, 2, 50 * MINE), settle_ob(B, 3, 4 * MINE)]);
    let p = ledger(&c, B);
    // Debt was 37; the win added 40 (u(3)); the loss's margin 6 drained 6 of it: 37 + 40 - 6.
    assert_eq!(p.queue_debt, 71 * MINE);
    assert_eq!(p.backing, 0);
    let queue_paid: Amount = effects
        .iter()
        .filter_map(|e| match e {
            Effect::PoolQueuePaid { amount, .. } => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(queue_paid, 6 * MINE);
}

// ---- F4: fee payables are covered by money actually removed ----

#[test]
fn unfunded_fee_payable_refuses_atomically() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 100 * MINE, rule(), 1);
    // `returned` takes the whole stake back, so the margin is empty and the whole 40 fee leg
    // is pool-funded — it must fit the backing the settle leaves.
    c.ok(vec![accept(B, u(1), 10 * MINE, 40 * MINE, 0)]);
    drain(&mut c, B, 100 * MINE);
    let payee = PayeeRef {
        kind: 0,
        id: u(5).0,
    };
    let fees = vec![FeeLeg {
        payee: Some(payee),
        amount: 40 * MINE,
    }];
    c.refuse_item(
        settle_fees(B, 0, 10 * MINE, fees.clone()),
        Refusal::PoolNotFunded,
    );
    // The refusal mutated nothing: the obligation and its escrow stand.
    assert!(c.s.biz_obligations.contains_key(&(B, 0)));
    assert_eq!(ledger(&c, B).escrow_open, 10 * MINE);
    // Exactly the fee's size of backing covers it: backing draws to zero, the payable stands,
    // and no win exists to draw further (`returned` was all stake).
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 40 * MINE,
        },
    );
    c.ok(vec![settle_fees(B, 0, 10 * MINE, fees)]);
    let p = ledger(&c, B);
    assert_eq!(p.backing, 0);
    assert_eq!(p.payables_unpaid, 40 * MINE);
    assert_eq!(c.s.biz_payables.get(&(B, payee)), Some(&(40 * MINE)));
}

#[test]
fn escrow_funded_fees_need_no_backing() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 100 * MINE, rule(), 1);
    c.ok(vec![accept(B, u(1), 10 * MINE, 0, 0)]);
    drain(&mut c, B, 100 * MINE);
    let payee = PayeeRef {
        kind: 0,
        id: u(5).0,
    };
    // Margin 6 funds the whole 4 leg from escrow: no backing required, and the forfeited
    // remainder still drains the (empty) queue harmlessly.
    c.ok(vec![settle_fees(
        B,
        0,
        4 * MINE,
        vec![FeeLeg {
            payee: Some(payee),
            amount: 4 * MINE,
        }],
    )]);
    let p = ledger(&c, B);
    assert_eq!(
        p.backing,
        2 * MINE,
        "only the unfee'd margin remainder is revenue"
    );
    assert_eq!(c.s.biz_payables.get(&(B, payee)), Some(&(4 * MINE)));
}

// ---- F5: the non-refundable table boundary and pot dust ----

fn tables() -> Chain {
    let mut c = Chain::settled();
    c.open_tables();
    let players: Vec<(mine_kernel::AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    c
}

fn open_poker(table: u64, seats: &[mine_kernel::AccountId]) -> Item {
    Item::Table(TableInput::Open {
        table: TableId(table),
        game: mine_kernel::GameId(13),
        lobby: LOWEST,
        seats: seats.to_vec(),
        refundable: false,
    })
}

fn settle_table(table: u64, split: Vec<Amount>) -> Item {
    Item::Table(TableInput::Settle {
        table: TableId(table),
        split,
    })
}

fn settle_pot(table: u64, pot: Amount, split: Vec<Amount>, rake_by_seat: Vec<Amount>) -> Item {
    Item::Table(TableInput::SettlePot {
        table: TableId(table),
        pot,
        split,
        rake_by_seat,
    })
}

#[test]
fn ordinary_settle_refuses_a_nonrefundable_table() {
    let mut c = tables();
    c.run(u(1), enter(LOWEST));
    c.run(u(2), enter(LOWEST));
    c.ok(vec![open_poker(0, &[u(1), u(2)])]);
    let pool = c.s.tables[&TableId(0)].pool;
    // The pool is two buy-ins; the division an ordinary settle would pay is refused whole.
    let payable = pool
        - part(pool, c.s.params.rake_burn_bps)
        - part(pool, c.s.params.rake_places_bps)
        - part(pool, c.s.params.rake_stakers_bps);
    c.refuse_item(settle_table(0, vec![payable, 0]), Refusal::NotAllowed);
    assert!(c.s.tables.contains_key(&TableId(0)));
    // `SettlePot` is the way out, and its dust agrees with `PotPaid`.
    let rake = mine_kernel::rules::rake_of(
        pool,
        c.s.params.rake_burn_bps,
        c.s.params.rake_places_bps,
        c.s.params.rake_stakers_bps,
    );
    let taken = rake.burned + rake.places + rake.stakers;
    // A split one unit under pays dust 1: `PotPaid.burned` carries it, the seat ledger does not.
    let effects = c.ok(vec![settle_pot(
        0,
        pool,
        vec![payable - 1, 0],
        vec![taken, 0],
    )]);
    let paid = the(&effects, |e| match e {
        Effect::PotPaid {
            paid,
            burned,
            places,
            stakers,
            pot,
            ..
        } => Some((*paid, *burned, *places, *stakers, *pot)),
        _ => None,
    });
    assert_eq!(paid.4, pool);
    assert_eq!(
        paid.0 + paid.1 + paid.2 + paid.3,
        pool,
        "the division conserves the pool"
    );
    assert_eq!(paid.1, rake.burned + 1, "the dust burns with the rake burn");
    assert!(!c.s.tables.contains_key(&TableId(0)));
}

#[test]
fn settle_pot_dust_and_ledger_agree_for_every_split() {
    let mut c = tables();
    c.run(u(1), enter(LOWEST));
    c.run(u(2), enter(LOWEST));
    c.run(u(3), enter(LOWEST));
    c.run(u(4), enter(LOWEST));
    c.ok(vec![open_poker(0, &[u(1), u(2), u(3), u(4)])]);
    let pool = c.s.tables[&TableId(0)].pool;
    let p = &c.s.params;
    // The rake is on the pot, which may be less than the pool: a short pot charges a short rake.
    let pot = pool / 2;
    let rake =
        mine_kernel::rules::rake_of(pot, p.rake_burn_bps, p.rake_places_bps, p.rake_stakers_bps);
    let taken = rake.burned + rake.places + rake.stakers;
    let payable = pool - taken;
    // Even split less a bounded dust: every unit of the pool is accounted for, the seat ledger
    // names exactly the rake on the pot, and the invariant's own reading agrees (the block's
    // `check_block` ran inside `ok`).
    let each = payable / 4;
    let effects = c.ok(vec![settle_pot(
        0,
        pot,
        vec![each, each, each, payable - 3 * each],
        vec![taken / 4, taken / 4, taken / 4, taken - 3 * (taken / 4)],
    )]);
    let paid = the(&effects, |e| match e {
        Effect::PotPaid {
            paid,
            burned,
            places,
            stakers,
            rake_by_seat,
            ..
        } => Some((*paid, *burned, *places, *stakers, rake_by_seat.clone())),
        _ => None,
    });
    assert_eq!(paid.0 + paid.1 + paid.2 + paid.3, pool);
    let ledger_sum: Amount = paid.4.iter().sum();
    assert_eq!(
        ledger_sum, taken,
        "the seat ledger is the rake on the pot, dust excluded"
    );
    // A ledger that does not sum to the rake — or a dust past the per-seat bound — refuses.
    for seat in 1..=4 {
        c.run(u(seat), enter(LOWEST));
    }
    c.ok(vec![open_poker(1, &[u(1), u(2), u(3), u(4)])]);
    let pool1 = c.s.tables[&TableId(1)].pool;
    c.refuse_item(
        settle_pot(1, pool1, vec![pool1 / 4; 4], vec![1, 0, 0, 0]),
        Refusal::SplitDoesNotAddUp,
    );
    assert!(c.s.tables.contains_key(&TableId(1)));
}
