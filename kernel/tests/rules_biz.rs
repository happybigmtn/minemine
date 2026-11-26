//! The business-pool economy (`docs/build/BUSINESS-POOL.md`; `src/biz.rs`): the manifest and its
//! qualification gates, the five custody compartments and the C1 identity, obligations settled
//! exactly once under receipt binding, the FIFO debt queue, the lazy reward index with delayed
//! eligibility and the `min_sharing` gate, the lifecycle, and the authority's bounded powers —
//! one rule a test, as `rules_house.rs` does for the house.

mod common;

use common::*;
use mine_kernel::biz::{self, *};
use mine_kernel::house;
use mine_kernel::{
    Amount, Asset, Authority, BusinessId, ChainInput, Effect, GameId, Item, ProductId, Refusal,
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

/// A small honest manifest: half of every period's earnings to holders, units at par on the
/// obligation's frozen basis, eligibility one close out, closes by `PoolAdmin::Close` alone.
fn manifest(b: BusinessId, funder: mine_kernel::AccountId) -> PoolManifest {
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
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::ExpectedCost,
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
    pool(
        b,
        PoolCall::Accept {
            account,
            product: P,
            terms: biz::AcceptTerms {
                locked,
                worst,
                basis,
                basis_frac: 0,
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

fn close(b: BusinessId, period: u64) -> Item {
    admin(b, PoolAdmin::Close { period })
}

/// A receipt of `amount` on product P under policy version `version`, naming account u(1).
fn receipt(b: BusinessId, activity: u64, amount: Amount, version: u32) -> Receipt {
    Receipt {
        key: ReceiptKey {
            business: b,
            product: P,
            activity,
        },
        policy_version: version,
        account: Some(u(1)),
        height: 0,
        item: 0,
        amount,
        asset: Asset::Mine,
        kind: RevenueSource::ObligationNet { product: P },
    }
}

fn ledger(c: &Chain, b: BusinessId) -> &PoolLedger {
    c.s.biz_pools.get(&b).expect("the pool exists")
}

fn holder(c: &Chain, b: BusinessId, who: mine_kernel::AccountId) -> HolderAccount {
    biz::account_of(&c.s, b, who)
}

/// Proposes, qualifies, funds and activates a pool; the funder mines `fund` MINE first when
/// `fund` is nonzero. Returns when the pool is `Active`.
fn up(c: &mut Chain, b: BusinessId, funder: mine_kernel::AccountId, fund: Amount) {
    up_with(c, b, funder, fund, manifest(b, funder));
}

/// `up` with a manifest of the test's own.
fn up_with(
    c: &mut Chain,
    b: BusinessId,
    funder: mine_kernel::AccountId,
    fund: Amount,
    m: PoolManifest,
) {
    // The accounts tests escrow from need a balance: a minute each is 250 MINE.
    let need: Vec<(mine_kernel::AccountId, u32)> = [u(1), u(2), u(3), u(4)]
        .into_iter()
        .filter(|w| c.mine_of(*w) == 0)
        .map(|w| (w, 1))
        .collect();
    if !need.is_empty() {
        c.fund(&need);
    }
    if fund > 0 {
        // 60 minutes of an epoch is 15,000 MINE: enough headroom for the obligations of a test.
        let mut mined = c.mine_of(funder);
        while mined < fund {
            c.fund(&[(funder, 60)]);
            mined = c.mine_of(funder);
        }
    }
    c.ok(vec![admin(b, PoolAdmin::Propose { manifest: m })]);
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

#[test]
fn pool_conservation_after_every_item() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // Escrow in, exposure charged.
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 10 * MINE)]);
    // A win the backing pays, a receipt's revenue, a fund, a refund, closes and a claim — every
    // item lands under the invariant checks `Chain::apply` runs.
    c.ok(vec![accept(B, u(2), 10 * MINE, 400 * MINE, 10 * MINE)]);
    c.ok(vec![settle_ob(B, 1, 10 * MINE + 400 * MINE)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 42, 100 * MINE, 1),
        },
    )]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 100 * MINE,
        },
    );
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    // Closes and a claim.
    c.ok(vec![close(B, 0)]);
    c.ok(vec![close(B, 1)]);
    c.ok(vec![close(B, 2)]);
    if holder(&c, B, u(2)).accrued > 0 {
        c.run(u(2), TxBody::PoolClaim { business: B });
    }
    // The ledger's identity reads off the counters: `check_block` already proved it at every
    // block above; here it is written out once.
    let p = ledger(&c, B);
    assert_eq!(
        p.backing + p.claims_unpaid + p.committed + p.payables_unpaid + p.paid,
        p.allocation + p.won + p.payables_in
    );
    assert_eq!(p.escrow_open, 0);
    assert!(p.queue_debt == 0 || p.backing == 0);
    assert!(p.claimed <= p.committed);
}

#[test]
fn two_pools_do_not_share_money() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    up(&mut c, B2, u(8), 40_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 500 * MINE, 0)]);
    let effects = c.ok(vec![settle_ob(B, 0, 50 * MINE + 500 * MINE)]);
    // The win pays from pool B alone; pool B2 never felt it.
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::PoolSettled { business, .. } if *business == B)));
    assert_eq!(ledger(&c, B).paid, 500 * MINE);
    let q = ledger(&c, B2);
    assert_eq!(
        (q.won, q.paid, q.escrow_open, q.exposure_open),
        (0, 0, 0, 0)
    );
    assert_eq!(q.backing, 40_000 * MINE);
    assert_eq!(q.allocation, 40_000 * MINE);
}

#[test]
fn settle_is_terminal() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 0)]);
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    assert!(c.s.biz_obligations.get(&(B, 0)).is_none());
    c.refuse_item(settle_ob(B, 0, 50 * MINE), Refusal::ObligationSettled);
    c.refuse_item(
        pool(B, PoolCall::RefundObligation { obligation: 0 }),
        Refusal::ObligationSettled,
    );
}

#[test]
fn record_revenue_is_idempotent() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    let r = receipt(B, 77, 30 * MINE, 1);
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: r })]);
    assert_eq!(ledger(&c, B).won, 30 * MINE);
    // The identical presentation is a no-op: accepted, nothing booked twice, no effect.
    let effects = c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: r })]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::PoolRevenue { .. })),
        0
    );
    assert_eq!(ledger(&c, B).won, 30 * MINE);
}

#[test]
fn two_indexers_one_fill() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 9, 30 * MINE, 1),
        },
    )]);
    // A second indexer reports the same activity a different amount: refused, and the stored
    // receipt stands.
    let mut other = receipt(B, 9, 31 * MINE, 1);
    other.account = Some(u(2));
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: other }),
        Refusal::ConflictingReceipt,
    );
    assert_eq!(ledger(&c, B).won, 30 * MINE);
}

#[test]
fn restart_replays_identically() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 10 * MINE)]);
    let mut replay = c.clone();
    let inputs = mine_kernel::BlockInputs {
        height: c.s.height + 1,
        time_ms: c.s.time_ms + MINUTE,
        beacon: None,
        seed: [7; 32],
        items: vec![settle_ob(B, 0, 60 * MINE), close(B, 0)],
    };
    let one = c.apply(&inputs);
    let two = replay.apply(&inputs);
    assert_eq!(one, two);
    assert_eq!(c.s, replay.s);
}

#[test]
fn issuance_invariant_under_splitting() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // The same basis split across two obligations issues what one obligation would.
    c.ok(vec![accept(B, u(1), 30 * MINE, 0, 40 * MINE)]);
    c.ok(vec![accept(B, u(2), 20 * MINE, 0, 60 * MINE)]);
    c.ok(vec![settle_ob(B, 0, 30 * MINE)]);
    c.ok(vec![settle_ob(B, 1, 20 * MINE)]);
    let p = ledger(&c, B);
    assert_eq!(p.issued, 100 * MINE);
    assert_eq!(
        p.issued,
        p.supply
            + c.s
                .biz_pending
                .iter()
                .filter(|((bb, _), _)| *bb == B)
                .map(|(_, u)| *u)
                .sum::<u128>()
    );
}

#[test]
fn stale_policy_receipt_refused() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // Amend to policy version 2, effective at once (`keep_versions` stays 0).
    let mut m2 = manifest(B, u(9));
    m2.policy_version = 2;
    c.ok(vec![admin(
        B,
        PoolAdmin::Amend {
            manifest: m2,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]); // `due` lands the amendment at the block's top.
    assert_eq!(ledger(&c, B).manifest.policy_version, 2);
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 5, 10 * MINE, 1),
            },
        ),
        Refusal::StalePolicy,
    );
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 5, 10 * MINE, 2),
        },
    )]);
}

#[test]
fn remainder_conservation() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // One holder, three units; a share of 5 MINE cannot divide evenly: the carry takes the rest.
    c.ok(vec![accept(B, u(1), MINE, 0, 3)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 6, 10 * MINE, 1),
        },
    )]);
    let effects = c.ok(vec![close(B, 1)]);
    let closed = the(&effects, |e| match e {
        Effect::PoolClosed {
            shared,
            step,
            supply,
            ..
        } => Some((*shared, *step, *supply)),
        _ => None,
    });
    assert_eq!(closed.0, 5 * MINE);
    assert_eq!(closed.2, 3);
    assert_eq!(closed.1, (5 * MINE * house::SCALE) / 3);
    let p = ledger(&c, B);
    assert_eq!(p.carry, 5 * MINE * house::SCALE % 3);
    assert_eq!(p.committed, 5 * MINE);
    // The claim takes whole MINE only; the sub-unit part waits in `accrued_frac`, and C10 reads
    // the ledger's unclaimed committed exactly.
    c.run(u(1), TxBody::PoolClaim { business: B });
    let a = holder(&c, B, u(1));
    let p = ledger(&c, B);
    assert_eq!(
        (p.committed - p.claimed - a.accrued) * house::SCALE,
        a.accrued_frac + p.carry
    );
}

#[test]
fn remainder_conservation_across_supply_changes() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // A second holder joins between closes; every close's committed amount, index and carry
    // still account for each other across the supply change.
    c.ok(vec![accept(B, u(1), MINE, 0, 3)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 6, 7 * MINE, 1),
        },
    )]);
    c.ok(vec![close(B, 1)]);
    c.ok(vec![accept(B, u(2), MINE, 0, 1)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 7, 11 * MINE, 1),
        },
    )]);
    c.ok(vec![close(B, 2)]);
    c.ok(vec![close(B, 3)]);
    let p = ledger(&c, B);
    // C10 in full: every whole MINE the index committed is accrued, claimed, or still below
    // scale in the fracs and the carry.
    let (mut accrued, mut fracs) = (0u128, 0u128);
    for (bb, who) in c.s.biz_accounts.keys() {
        if *bb == B {
            let a = biz::account_of(&c.s, B, *who);
            accrued += a.accrued;
            fracs += a.accrued_frac;
        }
    }
    assert!(p.claimed <= p.committed);
    assert_eq!(p.committed, (7 * MINE + 11 * MINE) / 2);
    assert_eq!(
        (p.committed - p.claimed - accrued) * house::SCALE,
        fracs + p.carry
    );
}

#[test]
fn no_retroactive_distribution() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // u(1)'s units alone share the first close's earnings.
    c.ok(vec![accept(B, u(1), MINE, 0, 3)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    // u(2) issues while period 1 is open: pending for close 2's activation, it was not part of
    // close 1's supply.
    c.ok(vec![accept(B, u(2), MINE, 0, 3)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 6, 10 * MINE, 1),
        },
    )]);
    c.ok(vec![close(B, 1)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 7, 10 * MINE, 1),
        },
    )]);
    c.ok(vec![close(B, 2)]);
    // The first close committed 5 MINE over supply 3: u(1) accrues all of it. u(2)'s units were
    // pending then; only the second close's step (5 MINE over supply 6) is theirs.
    let step1 = c.s.biz_closes.get(&(B, 1)).unwrap() - c.s.biz_closes.get(&(B, 0)).unwrap();
    let step2 = c.s.biz_closes.get(&(B, 2)).unwrap() - c.s.biz_closes.get(&(B, 1)).unwrap();
    let one = holder(&c, B, u(1));
    let two = holder(&c, B, u(2));
    // The fractional parts of the two accruals carry into one another.
    assert_eq!(one.accrued, (3 * step1 + 3 * step2) / house::SCALE);
    assert_eq!(two.accrued, 3 * step2 / house::SCALE);
    assert!(two.accrued < one.accrued);
}

#[test]
fn eligibility_boundary() {
    let mut c = Chain::settled();
    let mut m = manifest(B, u(9));
    m.eligibility_rule.delay_closes = 2;
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![admin(B, PoolAdmin::Qualify { gates: GATES })]);
    c.fund(&[(u(1), 1), (u(9), 59)]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 1_000 * MINE,
        },
    );
    c.ok(vec![admin(B, PoolAdmin::Activate)]);
    c.ok(vec![accept(B, u(1), MINE, 0, 7)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    // Pending units of period 0 wait out `delay_closes` closes: not after close 0 or 1, joining
    // the supply at close 2.
    c.ok(vec![close(B, 0)]);
    assert_eq!(ledger(&c, B).supply, 0);
    c.ok(vec![close(B, 1)]);
    assert_eq!(ledger(&c, B).supply, 0);
    assert_eq!(holder(&c, B, u(1)).eligible, 0);
    c.ok(vec![close(B, 2)]);
    assert_eq!(ledger(&c, B).supply, 7);
    assert_eq!(holder(&c, B, u(1)).eligible, 7);
}

#[test]
fn min_sharing_gate() {
    let mut c = Chain::settled();
    let mut m = manifest(B, u(9));
    m.distribution_rule.min_sharing = 1_000;
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![admin(B, PoolAdmin::Qualify { gates: GATES })]);
    c.fund(&[(u(1), 1), (u(2), 1), (u(9), 58)]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 1_000 * MINE,
        },
    );
    c.ok(vec![admin(B, PoolAdmin::Activate)]);
    c.ok(vec![accept(B, u(1), MINE, 0, 10)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    // u(2) issues into period 1's bucket: it joins the supply at close 2, not close 1.
    c.ok(vec![accept(B, u(2), MINE, 0, 2_000)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    // Earnings land, but supply 10 is under `min_sharing`: the share stays in backing and the
    // index does not move.
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 6, 8 * MINE, 1),
        },
    )]);
    let effects = c.ok(vec![close(B, 1)]);
    let shared = the(&effects, |e| match e {
        Effect::PoolClosed { shared, .. } => Some(*shared),
        _ => None,
    });
    assert_eq!(shared, 0);
    assert_eq!(ledger(&c, B).index, 0);
    assert_eq!(ledger(&c, B).committed, 0);
    // Once eligible supply passes the gate the next close's earnings share normally.
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 7, 8 * MINE, 1),
        },
    )]);
    c.ok(vec![close(B, 2)]);
    assert!(ledger(&c, B).index > 0);
    assert_eq!(ledger(&c, B).committed, 4 * MINE);
}

#[test]
fn admission_gates_hold() {
    let mut c = Chain::settled();
    let mut m = manifest(B, u(9));
    m.risk_policy = RiskPolicy {
        obligation_bps: 5_000,
        long_obligation_bps: 5_000,
        window_bps: 1_000,
        open_bps: 1_000,
        window_ms: MINUTE,
        min_capacity: 100 * MINE,
    };
    // A manifest that fails its static checks never lands.
    let mut bad = m.clone();
    bad.issuance_rule.rate.den = 0;
    c.refuse_item(
        admin(B, PoolAdmin::Propose { manifest: bad }),
        Refusal::BadParam,
    );
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![admin(B, PoolAdmin::Qualify { gates: GATES })]);
    // K below `min_capacity`: the pool cannot activate at all.
    c.fund(&[(u(1), 1), (u(9), 59)]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 90 * MINE,
        },
    );
    c.refuse_item(admin(B, PoolAdmin::Activate), Refusal::PoolNotFunded);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 10 * MINE,
        },
    );
    c.ok(vec![admin(B, PoolAdmin::Activate)]);
    // K = 100 MINE. A1: one obligation's whole case over half of it refuses.
    c.refuse_item(accept(B, u(1), 60 * MINE, 0, 0), Refusal::PoolAdmission);
    // A2: the window's charge is 10 MINE of worst; a second 10 in the same window refuses.
    c.ok(vec![accept(B, u(1), 0, 10 * MINE, 0)]);
    c.refuse_item(accept(B, u(1), 0, 10 * MINE, 0), Refusal::PoolAdmission);
    // A3/A4: past the window, open exposure is still capped at 10.
    c.after(MINUTE, vec![]);
    c.refuse_item(accept(B, u(1), 0, 10 * MINE, 0), Refusal::PoolAdmission);
    c.ok(vec![settle_ob(B, 0, 0)]);
    c.ok(vec![accept(B, u(1), 0, 10 * MINE, 0)]);
}

#[test]
fn refusal_atomicity() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 0)]);
    // A settle that cannot add up refuses and leaves every leaf as it was — `refuse_item`
    // compares the whole state but the height.
    c.refuse_item(
        settle_ob(B, 0, 50 * MINE + 201 * MINE),
        Refusal::SplitDoesNotAddUp,
    );
    c.refuse_item(accept(B, u(1), 0, 2_000 * MINE, 0), Refusal::PoolAdmission);
    // A receipt naming a policy version ahead of the live one refuses the same way.
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 3, MINE, 2),
            },
        ),
        Refusal::StalePolicy,
    );
}

#[test]
fn fifo_debt_priority() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 100 * MINE);
    c.ok(vec![accept(B, u(1), 10 * MINE, 40 * MINE, 0)]);
    c.ok(vec![accept(B, u(2), 10 * MINE, 40 * MINE, 0)]);
    // Stand the pool empty between accept and settle — the test's own cut of the backing, as
    // `rules_house`'s `drain` stands the house: the counters move together.
    {
        let p = c.s.biz_pools.get_mut(&B).unwrap();
        p.backing -= 100 * MINE;
        p.allocation -= 100 * MINE;
        c.s.accounts
            .get_mut(&treasury())
            .expect("the treasury")
            .mine += 100 * MINE;
    }
    // Wins queue whole once backing is gone, oldest first.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    let effects = c.ok(vec![settle_ob(B, 1, 50 * MINE)]);
    let q = the(&effects, |e| match e {
        Effect::PoolSettled { queued, .. } => Some(*queued),
        _ => None,
    });
    assert_eq!(q, Some(1));
    assert_eq!(ledger(&c, B).queue_debt, 80 * MINE);
    // New money pays the head first, in full, then the next in part.
    c.fund(&[(u(9), 60)]);
    let effects = c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 70 * MINE,
        },
    );
    let paid: Vec<(mine_kernel::AccountId, Amount)> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::PoolQueuePaid {
                account, amount, ..
            } => Some((*account, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(paid, vec![(u(1), 40 * MINE), (u(2), 30 * MINE)]);
    assert_eq!(ledger(&c, B).queue_debt, 10 * MINE);
}

#[test]
fn pause_stops_only_admissions() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 10 * MINE)]);
    c.ok(vec![admin(B, PoolAdmin::SetAdmission { open: false })]);
    assert_eq!(
        ledger(&c, B).manifest.lifecycle.state,
        PoolState::AdmissionPaused
    );
    c.refuse_item(accept(B, u(1), MINE, MINE, 0), Refusal::PoolNotActive);
    // Settlements, closes and claims still run.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    c.ok(vec![close(B, 0)]);
    // A standalone receipt needs the active state (spec §6.2).
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 6, 10 * MINE, 1),
            },
        ),
        Refusal::PoolNotActive,
    );
    c.ok(vec![admin(B, PoolAdmin::SetAdmission { open: true })]);
    // Back active: obligations admit again, and the rest of the flow runs.
    c.ok(vec![accept(B, u(1), 50 * MINE, 0, 10 * MINE)]);
    c.ok(vec![settle_ob(B, 1, 0)]);
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 6, 10 * MINE, 1),
        },
    )]);
    c.ok(vec![close(B, 1)]);
    c.run(u(1), TxBody::PoolClaim { business: B });
    c.ok(vec![accept(B, u(1), MINE, MINE, 0)]);
}

#[test]
fn wind_down_retires() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 0)]);
    // The announced epoch is now and the rights allow it: winding down lands at once.
    c.ok(vec![admin(B, PoolAdmin::WindDown { epoch: c.s.epoch })]);
    assert_eq!(
        ledger(&c, B).manifest.lifecycle.state,
        PoolState::WindingDown
    );
    c.refuse_item(accept(B, u(1), MINE, MINE, 0), Refusal::PoolNotActive);
    // Open obligations still settle; the pool retires only when they are gone.
    c.refuse_item(admin(B, PoolAdmin::Retire), Refusal::PoolNotActive);
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    c.ok(vec![admin(B, PoolAdmin::Retire)]);
    assert_eq!(ledger(&c, B).manifest.lifecycle.state, PoolState::Retired);
    c.refuse_item(settle_ob(B, 0, 0), Refusal::PoolNotActive);
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 8, MINE, 1),
            },
        ),
        Refusal::PoolNotActive,
    );
}

#[test]
fn authority_cannot_rewrite() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 0)]);
    // The amendment lands at its epoch; the obligation's frozen terms do not follow it.
    let mut m2 = manifest(B, u(9));
    m2.policy_version = 2;
    m2.risk_policy.obligation_bps = 1_000;
    c.ok(vec![admin(
        B,
        PoolAdmin::Amend {
            manifest: m2,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
    assert_eq!(ledger(&c, B).manifest.policy_version, 2);
    let ob = c.s.biz_obligations.get(&(B, 0)).copied().unwrap();
    assert_eq!(ob.policy_version, 1);
    // Its frozen worst is still the old one's: 250 over the locked stake still adds up.
    c.ok(vec![settle_ob(B, 0, 50 * MINE + 200 * MINE)]);
}

#[test]
fn notice_bounds() {
    let mut c = Chain::settled();
    let mut m = manifest(B, u(9));
    m.authority.notice_epochs = 2;
    m.authority.emergency.may_wind_down = false;
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![admin(B, PoolAdmin::Qualify { gates: GATES })]);
    c.fund(&[(u(9), 60)]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 1_000 * MINE,
        },
    );
    c.ok(vec![admin(B, PoolAdmin::Activate)]);
    let mut m2 = manifest(B, u(9));
    m2.authority.notice_epochs = 2;
    m2.authority.emergency.may_wind_down = false;
    m2.policy_version = 2;
    c.refuse_item(
        admin(
            B,
            PoolAdmin::Amend {
                manifest: m2.clone(),
                epoch: c.s.epoch + 1,
            },
        ),
        Refusal::BadAnnouncement,
    );
    c.refuse_item(
        admin(
            B,
            PoolAdmin::WindDown {
                epoch: c.s.epoch + 1,
            },
        ),
        Refusal::BadAnnouncement,
    );
    // At the bound both are taken.
    c.ok(vec![admin(
        B,
        PoolAdmin::Amend {
            manifest: m2,
            epoch: c.s.epoch + 2,
        },
    )]);
    c.ok(vec![admin(
        B,
        PoolAdmin::WindDown {
            epoch: c.s.epoch + 2,
        },
    )]);
}

#[test]
fn deterministic_settlement() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 10 * MINE)]);
    c.ok(vec![accept(B, u(2), 20 * MINE, 100 * MINE, 5 * MINE)]);
    let mut twin = c.clone();
    let items = vec![
        settle_ob(B, 0, 90 * MINE),
        settle_ob(B, 1, 10 * MINE),
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 6, 9 * MINE, 1),
            },
        ),
        close(B, 0),
    ];
    let a = c.ok(items.clone());
    let b = twin.ok(items);
    assert_eq!(a, b);
    assert_eq!(c.s, twin.s);
}

#[test]
fn receipt_binds_product_rules() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // A pool that was never proposed has no registry to check against.
    c.refuse_item(
        pool(
            B2,
            PoolCall::RecordRevenue {
                receipt: receipt(B2, 1, MINE, 1),
            },
        ),
        Refusal::NoSuchPool,
    );
    c.ok(vec![accept(B, u(1), 50 * MINE, 200 * MINE, 0)]);
    // A receipt naming a product the registry never admitted refuses.
    let mut r = receipt(B, 7, MINE, 1);
    r.key.product = ProductId(9);
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: r }),
        Refusal::NoSuchProduct,
    );
    // A receipt whose kind names a different product than its key refuses.
    let mut r = receipt(B, 7, MINE, 1);
    r.kind = RevenueSource::ObligationNet {
        product: ProductId(9),
    };
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: r }),
        Refusal::NoSuchProduct,
    );
    // A receipt for an activity whose obligation still stands is not terminal: the settlement
    // writes that receipt itself (spec §3.2.1).
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 0, MINE, 1),
            },
        ),
        Refusal::NotAllowed,
    );
    // A settled activity's receipt is already written: a conflicting re-presentation refuses.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: receipt(B, 0, MINE, 1),
            },
        ),
        Refusal::ConflictingReceipt,
    );
    // A fresh standalone receipt lands, its MINE drawn from the account it names.
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: receipt(B, 5, 25 * MINE, 1),
        },
    )]);
    assert_eq!(ledger(&c, B).won, 25 * MINE);
}

#[test]
fn biz_index_matches_house() {
    // The EDGE-shaped shadow: same tiers, floor, minimum share, one-close delay and a unit per
    // unit of basis. House and pool are fed identical stakes, returns and costs; the index, the
    // carry, the supply and each account's accrual must agree after every close.
    let mut p = settled();
    p.house.allocation = 100_000 * MINE;
    p.house.tier2_from = 33_334 * MINE;
    p.house.tier3_from = 100_000 * MINE;
    p.house.floor = 0;
    p.house.k_min = MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    let players: Vec<(mine_kernel::AccountId, u32)> = (1..=4).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    let mut mined = c.mine_of(u(9));
    while mined < 100_000 * MINE {
        c.fund(&[(u(9), 60)]);
        mined = c.mine_of(u(9));
    }
    let mut m = manifest(B, u(9));
    m.distribution_rule.share = ShareRule::Tiered(vec![
        TierEdge {
            from: 0,
            rate: Rate { num: 0, den: 1 },
        },
        TierEdge {
            from: 33_334 * MINE,
            rate: Rate { num: 1, den: 2 },
        },
        TierEdge {
            from: 100_000 * MINE,
            rate: Rate { num: 1, den: 1 },
        },
    ]);
    m.distribution_rule.min_sharing = house::MIN_SHARING;
    m.distribution_rule.floor = 0;
    m.risk_policy.min_capacity = MINE;
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![admin(B, PoolAdmin::Qualify { gates: GATES })]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 100_000 * MINE,
        },
    );
    c.ok(vec![admin(B, PoolAdmin::Activate)]);

    // Periods track chain days exactly: catch the pool's close counter up to the day the
    // funding and opening took, then every activity's pending units share a key on both sides.
    let gap = c.s.day - ledger(&c, B).closed;
    c.ok((0..gap).map(|period| close(B, period)).collect());
    assert_eq!(ledger(&c, B).closed, c.s.day);
    // One activity a day for three days: day d settles before the close at day d + 1.
    let cost = 2 * house::MIN_SHARING;
    for i in 0..3u64 {
        let (who, stake, returned) = (u(1 + i as u8), 10 * MINE, i as u128 * 7 * MINE);
        // The house book and the pool obligation carry identical numbers.
        c.run(
            who,
            TxBody::HouseBet {
                hand: None,
                round: i,
                game: GameId(100),
                stake,
                most_stake: stake,
                max_profit: 50 * MINE,
                cost,
                cost_frac: 0,
                long: false,
                shared: None,
                returns: Vec::new(),
                feed: 0,
            },
        );
        c.ok(vec![accept(B, who, stake, 50 * MINE, cost)]);
        c.ok(vec![
            Item::Table(TableInput::HouseSettle {
                round: i,
                returned,
                jackpot: None,
            }),
            settle_ob(B, i, returned),
        ]);
        // The first block of the next day closes both: the house's by the day roll, the pool's
        // by the manual close of the same period.
        let day = c.s.day;
        let effects = c.goto(day + 1, 0, vec![close(B, day)]);
        assert_clean(&effects);
        let h = &c.s.house;
        let q = ledger(&c, B);
        assert_eq!(q.index, h.index, "index diverged at close {day}");
        assert_eq!(q.carry, h.carry, "carry diverged at close {day}");
        assert_eq!(q.supply, h.supply, "supply diverged at close {day}");
        assert_eq!(q.issued, h.issued, "issued diverged at close {day}");
        assert_eq!(
            q.committed, h.committed,
            "committed diverged at close {day}"
        );
    }
    for n in 1..=3u8 {
        let e = house::edge_of(&c.s, &u(n));
        let a = holder(&c, B, u(n));
        assert_eq!(a.eligible, e.eligible, "eligible diverged for u({n})");
        assert_eq!(a.accrued, e.accrued, "accrued diverged for u({n})");
        assert_eq!(a.accrued_frac, e.accrued_frac, "fracs diverged for u({n})");
    }
}

// ---- RAKE: attribution and pool consumption (docs/build/RAKE.md §7) ----
//
// The fixture manifest follows §3's shape: fee-kind revenue sources only (`ObligationNet`
// and `VenueFee` are never declared — forfeited margin is clearing float, not income),
// `AttributedRevenue` issuance at settle, one payable custody entry per fee-leg destination
// the fixture names (K1/K8 stay open — the tests pick the values), and `AuthorityOnly`
// admission so each test declares its own products and formats.

const P2: ProductId = ProductId(1);
const PAYEE: PayeeRef = PayeeRef {
    kind: 0,
    id: [9; 32],
};
const PAYEE_SINK: PayeeRef = PayeeRef {
    kind: 1,
    id: [8; 32],
};

/// The RAKE-shaped manifest: `rate` is the fixture's K2, every schedule value a test sets.
fn rake_manifest(b: BusinessId, funder: mine_kernel::AccountId) -> PoolManifest {
    let mut m = manifest(b, funder);
    m.revenue_sources = vec![
        RevenueSource::ObligationFees { product: P },
        RevenueSource::ObligationFees { product: P2 },
        RevenueSource::Grant,
    ];
    m.custody_accounts = CustodyMap {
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
            // A payable entry with no owner: a sink the schedule has not priced (K8 open).
            CustodyEntry {
                compartment: CompartmentId::Payable,
                asset: Asset::Mine,
                owner: None,
            },
        ],
    };
    m.ownership_asset = OwnershipAsset {
        kind: AssetKind::EconomicOnly,
        transferable: true,
    };
    m.issuance_rule = IssuanceRule {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::AttributedRevenue,
        rate: Rate { num: 1, den: 1 },
        curve: None,
    };
    m
}

fn up_rake(c: &mut Chain, b: BusinessId, funder: mine_kernel::AccountId, fund: Amount) {
    up_with(c, b, funder, fund, rake_manifest(b, funder));
}

/// `apportion` as §2.2/§2.3 pins it (`table/state.rs:255-275`): floor each share, leftover to
/// the largest weights, ties to the lower seat — the vector always sums exactly.
fn apportion(total: u128, weights: &[u128]) -> Vec<u128> {
    let whole: u128 = weights.iter().sum();
    if total == 0 || whole == 0 {
        return vec![0; weights.len()];
    }
    let mut shares: Vec<u128> = weights
        .iter()
        .map(|w| total.saturating_mul(*w) / whole)
        .collect();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| weights[b].cmp(&weights[a]).then(a.cmp(&b)));
    let mut left = total - shares.iter().sum::<u128>();
    for &seat in order.iter().cycle() {
        if left == 0 {
            break;
        }
        shares[seat] += 1;
        left -= 1;
    }
    shares
}

fn rake_report(match_id: u64, attributed: Amount, charged: Amount) -> RakeReport {
    RakeReport {
        match_id,
        attributed,
        charged,
    }
}

fn settle_r(
    b: BusinessId,
    obligation: u64,
    returned: Amount,
    fees: Vec<FeeLeg>,
    rake: Option<RakeReport>,
) -> Item {
    pool(
        b,
        PoolCall::SettleActivity {
            obligation,
            returned,
            fees,
            rake,
        },
    )
}

fn accept_on(
    b: BusinessId,
    account: mine_kernel::AccountId,
    product: ProductId,
    locked: Amount,
    worst: Amount,
) -> Item {
    pool(
        b,
        PoolCall::Accept {
            account,
            product,
            terms: biz::AcceptTerms {
                locked,
                worst,
                basis: 0,
                basis_frac: 0,
                long: false,
            },
        },
    )
}

/// A vault leg: `payee: None`, the participant allocation (§3.1).
fn vault(amount: Amount) -> FeeLeg {
    FeeLeg {
        payee: None,
        amount,
    }
}

/// A payable leg to the fixture's first payable destination.
fn to(payee: PayeeRef, amount: Amount) -> FeeLeg {
    FeeLeg {
        payee: Some(payee),
        amount,
    }
}

/// An `ObligationFees` receipt: the receipt-mode attribution of §5.4.
fn fee_receipt(
    b: BusinessId,
    activity: u64,
    amount: Amount,
    account: mine_kernel::AccountId,
) -> Receipt {
    Receipt {
        key: ReceiptKey {
            business: b,
            product: P,
            activity,
        },
        policy_version: 1,
        account: Some(account),
        height: 0,
        item: 0,
        amount,
        asset: Asset::Mine,
        kind: RevenueSource::ObligationFees { product: P },
    }
}

fn match_of(c: &Chain, b: BusinessId, product: ProductId, id: u64) -> MatchRake {
    c.s.biz_matches
        .get(&(b, product, id))
        .cloned()
        .unwrap_or_default()
}

#[test]
fn rake_attribution_sums_exactly() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    // A three-seat match, charged 6 over weights 1:2:3 — the attributed vector is exact.
    let attributed = apportion(6, &[1, 2, 3]);
    assert_eq!(attributed, vec![1, 2, 3]);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P, 10, 0),
        accept_on(B, u(3), P, 10, 0),
    ]);
    // Each participant settles its own obligation inside the same match; the fee legs route a
    // payable destination and the vault, every leg escrow-covered or a declared payee.
    let effects = c.ok(vec![
        settle_r(
            B,
            0,
            4,
            vec![to(PAYEE, attributed[0])],
            Some(rake_report(42, attributed[0], 6)),
        ),
        settle_r(
            B,
            1,
            4,
            vec![to(PAYEE, attributed[1])],
            Some(rake_report(42, attributed[1], 6)),
        ),
        settle_r(
            B,
            2,
            4,
            vec![vault(attributed[2])],
            Some(rake_report(42, attributed[2], 6)),
        ),
    ]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::PoolAttributed { .. })),
        3
    );
    let recorded: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::MatchRakeRecorded {
                business,
                product,
                match_id,
                account,
                attributed,
                charged,
                commitment,
            } => Some((*business, *product, *match_id, *account, *attributed, *charged, *commitment)),
            _ => None,
        })
        .collect();
    assert_eq!(recorded.len(), 3);
    for (i, r) in recorded.iter().enumerate() {
        assert_eq!(r.0, B);
        assert_eq!(r.1, P);
        assert_eq!(r.2, 42);
        assert_eq!(r.3, u(1 + i as u8));
        assert_eq!(r.4, attributed[i]);
        assert_eq!(r.5, 6);
        assert_ne!(r.6, [0u8; 32]);
    }
    // Completed match is pruned from consensus `biz_matches` and committed in `matches_commitment` (D-505).
    assert!(!c.s.biz_matches.contains_key(&(B, P, 42)));
    // Issuance is the attributed share at rate 1:1 — 1 + 2 + 3 units, nothing more.
    let p = ledger(&c, B);
    assert_eq!(p.issued, 6);
    assert_eq!(p.matches_commitment, recorded[2].6);
    assert_eq!(c.s.biz_payables.get(&(B, PAYEE)).copied(), Some(3));
}

#[test]
fn side_pots_attributed() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    // One charged rake over the combined side-pot weights: each seat's contribution into the
    // raked pots is its weight, so the all-contributed seat attributes the most.
    let weights = [2, 3, 5];
    let attributed = apportion(7, &weights);
    assert_eq!(attributed, vec![1, 2, 4]);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P, 10, 0),
        accept_on(B, u(3), P, 10, 0),
    ]);
    let effects = c.ok(vec![
        settle_r(
            B,
            0,
            3,
            vec![vault(attributed[0])],
            Some(rake_report(7, attributed[0], 7)),
        ),
        settle_r(
            B,
            1,
            3,
            vec![vault(attributed[1])],
            Some(rake_report(7, attributed[1], 7)),
        ),
        settle_r(
            B,
            2,
            3,
            vec![vault(attributed[2])],
            Some(rake_report(7, attributed[2], 7)),
        ),
    ]);
    let got: Vec<Amount> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::MatchRakeRecorded { attributed, .. } => Some(*attributed),
            _ => None,
        })
        .collect();
    assert_eq!(got, attributed);
    assert_eq!(got[2], 4, "the seat that contributed most attributes most");
    assert!(!c.s.biz_matches.contains_key(&(B, P, 7)));
}

#[test]
fn apportion_dust_deterministic() {
    // Leftover to the largest weights, ties to the lower seat.
    assert_eq!(apportion(4, &[2, 2, 1]), vec![2, 2, 0]);
    assert_eq!(apportion(1, &[1, 1]), vec![1, 0]);
    assert_eq!(apportion(2, &[3, 3, 3]), vec![1, 1, 0]);
    assert_eq!(apportion(0, &[1, 2]), vec![0, 0]);
    assert_eq!(apportion(5, &[0, 0]), vec![0, 0]);
    // The same match settled on two chains lands byte-identical states.
    let mut a = Chain::settled();
    let mut b = Chain::settled();
    for c in [&mut a, &mut b] {
        up_rake(c, B, u(9), 1_000 * MINE);
        c.ok(vec![
            accept_on(B, u(1), P, 10, 0),
            accept_on(B, u(2), P, 10, 0),
            accept_on(B, u(3), P, 10, 0),
        ]);
    }
    let attributed = apportion(4, &[2, 2, 1]);
    let items = vec![
        settle_r(
            B,
            0,
            3,
            vec![vault(attributed[0])],
            Some(rake_report(3, attributed[0], 4)),
        ),
        settle_r(
            B,
            1,
            3,
            vec![vault(attributed[1])],
            Some(rake_report(3, attributed[1], 4)),
        ),
        settle_r(
            B,
            2,
            3,
            vec![vault(attributed[2])],
            Some(rake_report(3, attributed[2], 4)),
        ),
    ];
    a.ok(items.clone());
    b.ok(items);
    assert_eq!(a.s, b.s);
    assert_ne!(ledger(&a, B).matches_commitment, [0u8; 32]);
    assert_eq!(ledger(&a, B).issued, 4);
}

#[test]
fn refunded_entry_earns_nothing() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    let effects = c.ok(vec![pool(B, PoolCall::RefundObligation { obligation: 0 })]);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::PoolRefunded { .. })));
    assert!(c.s.biz_matches.is_empty());
    assert_eq!(ledger(&c, B).issued, 0);
    c.refuse_item(settle_r(B, 0, 10, vec![], None), Refusal::ObligationSettled);
}

#[test]
fn unmatched_and_dead_hand_earn_nothing() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P, 10, 0),
    ]);
    // An unmatched return: no rake report at all, the whole stake back.
    c.ok(vec![settle_r(B, 0, 10, vec![], None)]);
    assert!(c.s.biz_matches.is_empty());
    // A dead hand: a zero report — `charged == 0`, no legs, no units.
    let fx = c.ok(vec![settle_r(B, 1, 10, vec![], Some(rake_report(9, 0, 0)))]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::MatchRakeRecorded {
            match_id: 9,
            attributed: 0,
            charged: 0,
            ..
        }
    )));
    assert!(!c.s.biz_matches.contains_key(&(B, P, 9)));
    assert_eq!(ledger(&c, B).issued, 0);
}

#[test]
fn waived_fee_earns_nothing() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    // A waived fee: the match's charge stands but this participant's attributed share is 0.
    c.ok(vec![settle_r(B, 0, 10, vec![], Some(rake_report(5, 0, 6)))]);
    let m = match_of(&c, B, P, 5);
    assert_eq!((m.charged, m.attributed), (6, 0));
    assert_eq!(ledger(&c, B).issued, 0);
    assert_eq!(holder(&c, B, u(1)).cum_basis, 0);
}

#[test]
fn synthetic_fee_refused() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 10),
        accept_on(B, u(2), P, 10, 0),
        accept_on(B, u(3), P, 10, 0),
    ]);
    // D3: a vault leg the escrow margin cannot cover is synthetic — refused before mutating,
    // the obligation still open.
    c.refuse_item(
        settle_r(B, 0, 10, vec![vault(3)], None),
        Refusal::SplitDoesNotAddUp,
    );
    assert!(c.s.biz_obligations.contains_key(&(B, 0)));
    assert!(c.s.biz_matches.is_empty());
    // `attributed` beyond `charged` refuses.
    c.refuse_item(
        settle_r(B, 1, 4, vec![], Some(rake_report(1, 7, 6))),
        Refusal::SplitDoesNotAddUp,
    );
    // A second report naming a different `charged` for the same match conflicts.
    c.ok(vec![settle_r(
        B,
        1,
        7,
        vec![vault(3)],
        Some(rake_report(2, 3, 6)),
    )]);
    c.refuse_item(
        settle_r(B, 2, 4, vec![], Some(rake_report(2, 1, 7))),
        Refusal::ConflictingReceipt,
    );
    // And attributed past the match's charged refuses on the sums, not the conflict.
    c.refuse_item(
        settle_r(B, 2, 4, vec![], Some(rake_report(2, 4, 6))),
        Refusal::SplitDoesNotAddUp,
    );
    // The match's first report stands: charged 6, attributed 3, fees 3.
    let m = match_of(&c, B, P, 2);
    assert_eq!((m.charged, m.attributed, m.fees), (6, 3, 3));
}

#[test]
fn no_self_funded_loop() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 10)]);
    let backing_before = ledger(&c, B).backing;
    let won_before = ledger(&c, B).won;
    // Issue 06 (no self-funded loop): returning principal (9 of 10) while pool backing funds
    // 4 of a 5-unit payable leg MUST NOT count as 5 units of independently paid participation!
    // Only the 1 unit funded by player escrow can back attribution; claiming 5 refuses cleanly.
    c.refuse_item(
        settle_r(B, 0, 9, vec![to(PAYEE, 5)], Some(rake_report(3, 5, 5))),
        Refusal::SplitDoesNotAddUp,
    );
    assert_eq!(ledger(&c, B).backing, backing_before);
    assert_eq!(ledger(&c, B).won, won_before);
    assert_eq!(ledger(&c, B).issued, 0);
    assert!(c.s.biz_matches.get(&(B, P, 3)).is_none());

    // Attributing only the 1 unit actually funded by player escrow succeeds and mints at most 1.
    let effects = c.ok(vec![settle_r(
        B,
        0,
        9,
        vec![to(PAYEE, 5)],
        Some(rake_report(3, 1, 1)),
    )]);
    let p = ledger(&c, B);
    assert_eq!(p.won, won_before, "a pool-funded leg mints no revenue");
    assert_eq!(p.period_lost, 4);
    assert_eq!(p.payables_unpaid, 5);
    assert_eq!(p.backing, backing_before - 4);
    assert_eq!(c.s.biz_payables.get(&(B, PAYEE)).copied(), Some(5));
    assert_eq!(p.issued, 1, "only escrow-funded participation issues");
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::MatchRakeRecorded {
            business,
            product,
            match_id: 3,
            charged: 1,
            attributed: 1,
            ..
        } if *business == B && *product == P
    )));
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::PoolAttributed { .. })));

    // Permissionless drain (D-224 K8): an unrelated third party (u(5)) pushes the accrued
    // payable to its frozen custody owner u(9) without admin authority.
    c.fund(&[(u(5), 1)]);
    let owner_before = c.mine_of(u(9));
    let drain_fx = c.run(
        u(5),
        TxBody::PoolPayPayable {
            business: B,
            payee: PAYEE,
        },
    );
    assert_eq!(c.mine_of(u(9)), owner_before + 5);
    assert_eq!(ledger(&c, B).payables_unpaid, 0);
    assert!(c.s.biz_payables.get(&(B, PAYEE)).is_none());
    assert!(drain_fx.iter().any(|e| matches!(
        e,
        Effect::PoolPayable {
            business,
            payee,
            account,
            amount: 5,
        } if *business == B && *payee == PAYEE && *account == u(9)
    )));
}

#[test]
fn d224_rake_empty_payee_set_and_bound_mine_chip_dump_blocked() {
    let mut c = Chain::settled();
    // D-224 launch RAKE manifest: empty payee set (100% Vault -> RAKE holders), 1:1 on
    // settled rake, 100K float protected by floor = 100K, flat 100% holder share, delay 1.
    let mut m = rake_manifest(B, u(9));
    m.custody_accounts
        .entries
        .retain(|e| e.compartment != CompartmentId::Payable);
    m.ownership_asset = OwnershipAsset {
        kind: AssetKind::EconomicOnly,
        transferable: false,
    };
    m.eligibility_rule = EligibilityRule {
        delay_closes: 1,
        staking_required: false,
    };
    m.distribution_rule = DistributionRule {
        floor: 100_000 * MINE,
        share: ShareRule::Flat(Rate { num: 1, den: 1 }),
        cadence: Cadence::Manual,
        min_sharing: 1,
    };
    m.risk_policy = RiskPolicy {
        obligation_bps: 1_000,
        long_obligation_bps: 1_000,
        window_bps: 5_000,
        open_bps: 10_000,
        window_ms: 3_600_000,
        min_capacity: 50_000 * MINE,
    };

    up_with(&mut c, B, u(9), 100_000 * MINE, m);
    c.fund(&[(u(1), 10), (u(8), 1)]);

    // 100% of collected rake routes to Vault (empty payee set); 1:1 RAKE minted.
    c.ok(vec![accept_on(B, u(1), P, 1_000 * MINE, 0)]);
    c.ok(vec![settle_r(
        B,
        0,
        980 * MINE,
        vec![vault(20 * MINE)],
        Some(rake_report(1, 20 * MINE, 20 * MINE)),
    )]);
    assert_eq!(ledger(&c, B).issued, 20 * MINE);
    assert_eq!(ledger(&c, B).payables_unpaid, 0);
    assert_eq!(ledger(&c, B).backing, 100_020 * MINE);

    // K5 bound-MINE chip-dumping block: bound MINE at a Lowest lobby cannot seat a
    // non-refundable (poker) table OR convert into a RAKE pool obligation via AcceptFromHold.
    c.open_tables();
    let buy_in = c.s.buy_in(0).unwrap();
    c.run(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(7),
            daily: false,
        },
    );
    {
        let acct = c.s.accounts.get_mut(&u(7)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert!(c.bound_of(u(7)) >= buy_in);
    c.run(u(7), enter(LOWEST));
    c.run(u(8), enter(LOWEST));
    assert_eq!(c.s.holds.get(&(LOWEST, u(7))).unwrap().bound, buy_in);
    c.refuse_item(
        Item::Table(TableInput::Open {
            table: mine_kernel::TableId(1),
            game: mine_kernel::GameId(13),
            lobby: LOWEST,
            seats: vec![u(7), u(8)],
            refundable: false,
        }),
        Refusal::BadSeats,
    );
    c.refuse_item(
        Item::Table(TableInput::Pool {
            business: B,
            call: PoolCall::AcceptFromHold {
                lobby: LOWEST,
                key: u(7),
                product: P,
                terms: AcceptTerms {
                    locked: buy_in,
                    worst: 0,
                    basis: 0,
                    basis_frac: 0,
                    long: false,
                },
            },
        }),
        Refusal::NotAllowed,
    );
}

#[test]
fn two_formats_isolated() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    // A second product admitted with the `Entry` format; P keeps `Settlement`.
    c.ok(vec![admin(
        B,
        PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: P2,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [9; 32],
                attribution: AttributionFormat::Entry,
            },
        },
    )]);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P2, 10, 0),
    ]);
    // Both products settle a match numbered 9 — the ids never collide across products, and
    // each record carries its own product's declared format (the report cannot claim one).
    let fx = c.ok(vec![
        settle_r(B, 0, 8, vec![vault(2)], Some(rake_report(9, 2, 4))),
        settle_r(B, 1, 7, vec![vault(3)], Some(rake_report(9, 3, 3))),
    ]);
    let settlement = match_of(&c, B, P, 9);
    assert_eq!(settlement.records[0].format, AttributionFormat::Settlement);
    assert_eq!((settlement.charged, settlement.attributed), (4, 2));
    // Product P2's match 9 completed (`3 == 3`) so it is pruned from `biz_matches` and emitted.
    assert!(!c.s.biz_matches.contains_key(&(B, P2, 9)));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::MatchRakeRecorded {
            product,
            match_id: 9,
            attributed: 3,
            charged: 3,
            ..
        } if *product == P2
    )));
    assert_eq!(ledger(&c, B).issued, 5);
}

#[test]
fn legacy_tables_unchanged() {
    let mut c = Chain::settled();
    c.open_tables();
    let players: Vec<(mine_kernel::AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    // The pool exists and holds obligations while a lane-T table settles: every `biz_*` leaf
    // must be byte-identical afterwards.
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    // (Tuples stop at twelve elements; the thirteen leaves split in two.)
    let before = (
        c.s.biz_pools.clone(),
        c.s.biz_obligations.clone(),
        c.s.biz_queue.clone(),
        c.s.biz_claims.clone(),
        c.s.biz_accounts.clone(),
        c.s.biz_pending.clone(),
        c.s.biz_closes.clone(),
    );
    let before2 = (
        c.s.biz_products.clone(),
        c.s.biz_exposure.clone(),
        c.s.biz_payables.clone(),
        c.s.biz_receipts.clone(),
        c.s.biz_windows.clone(),
        c.s.biz_matches.clone(),
    );
    let keys: Vec<mine_kernel::AccountId> = (1..=8u8).map(u).collect();
    c.seat(0, 1, LOWEST, &keys);
    let places = c.rule(mine_kernel::RuleAccount::Places);
    let burned = c.s.supply.burned;
    let mut split = vec![0; 8];
    split[0] = 4 * MINE;
    split[1] = 2 * MINE;
    split[2] = 184 * MINE / 100;
    let effects = c.settle(0, split);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::TablePaid { pool, paid, burned: b, places: pl, stakers: st, .. }
            if *pool == 8 * MINE && *paid == 784 * MINE / 100 && *b == 8 * MINE / 100
                && *pl == 4 * MINE / 100 && *st == 4 * MINE / 100
    )));
    assert_eq!(c.s.supply.burned, burned + 8 * MINE / 100);
    assert_eq!(
        c.rule(mine_kernel::RuleAccount::Places),
        places + 4 * MINE / 100
    );
    assert_eq!(c.s.revenue.mine_today, 4 * MINE / 100);
    let after = (
        c.s.biz_pools.clone(),
        c.s.biz_obligations.clone(),
        c.s.biz_queue.clone(),
        c.s.biz_claims.clone(),
        c.s.biz_accounts.clone(),
        c.s.biz_pending.clone(),
        c.s.biz_closes.clone(),
    );
    let after2 = (
        c.s.biz_products.clone(),
        c.s.biz_exposure.clone(),
        c.s.biz_payables.clone(),
        c.s.biz_receipts.clone(),
        c.s.biz_windows.clone(),
        c.s.biz_matches.clone(),
    );
    assert_eq!(before, after, "a lane-T settle touched a biz_* leaf");
    assert_eq!(before2, after2, "a lane-T settle touched a biz_* leaf");
}

#[test]
fn rake_settlements_keep_the_rate_at_accept_after_an_amendment() {
    let mut c = Chain::settled();
    let mut m = rake_manifest(B, u(9));
    m.issuance_rule.rate = Rate { num: 1, den: 3 };
    up_with(&mut c, B, u(9), 1_000 * MINE, m);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(1), P, 10, 0),
    ]);
    let mut next = ledger(&c, B).manifest.clone();
    next.policy_version += 1;
    next.issuance_rule.rate = Rate { num: 1, den: 2 };
    c.ok(vec![admin(
        B,
        PoolAdmin::Amend {
            manifest: next,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
    assert_eq!(ledger(&c, B).manifest.policy_version, 2);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    // Interleave rates: 2/3, then 1/2, then the remaining 1/3. Only the last settles a whole unit.
    for (id, attributed, issued) in [(0, 2, 0), (2, 1, 0), (1, 1, 1)] {
        c.ok(vec![settle_r(
            B,
            id,
            10 - attributed,
            vec![vault(attributed)],
            Some(rake_report(id + 1, attributed, attributed)),
        )]);
        assert_eq!(ledger(&c, B).issued, issued);
    }
    assert_eq!(holder(&c, B, u(1)).cum_basis, 4);
}

#[test]
fn funded_match_fees_can_back_a_later_seats_share() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P, 10, 0),
    ]);
    c.ok(vec![settle_r(
        B,
        0,
        6,
        vec![vault(4)],
        Some(rake_report(1, 1, 4)),
    )]);
    let m = match_of(&c, B, P, 1);
    assert_eq!((m.attributed, m.fees, ledger(&c, B).issued), (1, 4, 1));
    let fx = c.ok(vec![settle_r(B, 1, 10, vec![], Some(rake_report(1, 3, 4)))]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::MatchRakeRecorded {
            match_id: 1,
            attributed: 3,
            charged: 4,
            ..
        }
    )));
    assert!(!c.s.biz_matches.contains_key(&(B, P, 1)));
    assert_eq!(ledger(&c, B).issued, 4);
}

#[test]
fn issuance_cumulative_exact() {
    let mut c = Chain::settled();
    // rate 1/3: the cumulative basis telescopes so Σ issued == floor(Σ attributed / 3).
    let mut m = rake_manifest(B, u(9));
    m.issuance_rule.rate = Rate { num: 1, den: 3 };
    up_with(&mut c, B, u(9), 1_000 * MINE, m);
    let attributed = [1, 1, 1, 2, 2];
    for (i, &a) in attributed.iter().enumerate() {
        c.ok(vec![
            accept_on(B, u(1), P, 10, 0),
            settle_r(
                B,
                i as u64,
                10 - a,
                vec![vault(a)],
                Some(rake_report(i as u64 + 1, a, a)),
            ),
        ]);
    }
    let p = ledger(&c, B);
    assert_eq!(p.issued, 2, "floor(7/3)");
    assert_eq!(holder(&c, B, u(1)).cum_basis, 7);
    let pending: Amount =
        c.s.biz_pending
            .iter()
            .filter(|((bb, _), _)| *bb == B)
            .map(|(_, u)| *u)
            .sum();
    assert_eq!(pending, 2);
}

#[test]
fn eligibility_gates_distribution() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    // attributed 4 at rate 1:1 issues 4 units into the open period's pending bucket; the fee
    // leg's vault share is this period's earnings.
    c.ok(vec![settle_r(
        B,
        0,
        6,
        vec![vault(4)],
        Some(rake_report(1, 4, 4)),
    )]);
    assert_eq!(ledger(&c, B).supply, 0);
    assert_eq!(holder(&c, B, u(1)).eligible, 0);
    // Close 0: pending units wait out `delay_closes`; the period's earnings find no supply.
    c.ok(vec![close(B, 0)]);
    assert_eq!(ledger(&c, B).supply, 0);
    assert_eq!(holder(&c, B, u(1)).accrued, 0);
    // Close 1 activates them; still no post-activation earnings, so nothing accrues.
    c.ok(vec![close(B, 1)]);
    assert_eq!(ledger(&c, B).supply, 4);
    assert_eq!(holder(&c, B, u(1)).eligible, 4);
    assert_eq!(holder(&c, B, u(1)).accrued, 0);
    // Post-activation earnings distribute over the now-eligible supply only.
    c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: fee_receipt(B, 50, 8, u(2)),
        },
    )]);
    c.ok(vec![close(B, 2)]);
    // Flat 1/2 of 8 is 4, over supply 4: the holder accrues exactly the post-activation share.
    assert_eq!(holder(&c, B, u(1)).accrued, 4);
    assert_eq!(ledger(&c, B).committed, 4);
}

#[test]
fn receipt_binds_and_dedupes() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    c.ok(vec![settle_r(
        B,
        0,
        6,
        vec![vault(4)],
        Some(rake_report(1, 4, 4)),
    )]);
    let issued = ledger(&c, B).issued;
    // A settled obligation cannot settle or refund again.
    c.refuse_item(settle_r(B, 0, 10, vec![], None), Refusal::ObligationSettled);
    c.refuse_item(
        pool(B, PoolCall::RefundObligation { obligation: 0 }),
        Refusal::ObligationSettled,
    );
    // A fee receipt lands; an identical re-presentation is a no-op, a conflicting one refuses.
    let fr = fee_receipt(B, 50, 8, u(2));
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: fr })]);
    let won = ledger(&c, B).won;
    let effects = c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: fr })]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::PoolRevenue { .. })),
        0
    );
    assert_eq!(ledger(&c, B).won, won);
    c.refuse_item(
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: fee_receipt(B, 50, 9, u(2)),
            },
        ),
        Refusal::ConflictingReceipt,
    );
    // Replaying the same `TableInput::Pool` items does not settle or issue twice.
    let inputs = mine_kernel::BlockInputs {
        height: c.s.height + 1,
        time_ms: c.s.time_ms,
        beacon: None,
        seed: [3; 32],
        items: vec![settle_r(B, 0, 10, vec![], None)],
    };
    let effects = c.apply(&inputs);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::ObligationSettled
        }]
    );
    assert_eq!(ledger(&c, B).issued, issued + 8);
}

#[test]
fn receipt_mode_single_participant() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    let before = c.mine_of(u(1));
    // Receipt-mode (§5.4): a paid entry fee presents as `ObligationFees` — the account is
    // really debited, the match is single-participant, and `AttributedRevenue` issues
    // `rate.of(amount)` at `timing != AtAccept`.
    let effects = c.ok(vec![pool(
        B,
        PoolCall::RecordRevenue {
            receipt: fee_receipt(B, 77, 5, u(1)),
        },
    )]);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::PoolRevenue {
            business,
            product,
            activity: 77,
            amount: 5,
            ..
        } if *business == B && *product == P
    )));
    assert_eq!(ledger(&c, B).issued, 5);
    assert_eq!(c.mine_of(u(1)), before - 5);
    let stored = c.s.biz_receipts.get(&ReceiptKey {
        business: B,
        product: P,
        activity: 77,
    });
    assert_eq!(
        stored.map(|r| (r.account, r.amount, r.kind)),
        Some((Some(u(1)), 5, RevenueSource::ObligationFees { product: P }))
    );
    // The same activity under another admitted product is a different receipt — no collision.
    c.ok(vec![admin(
        B,
        PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: P2,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [9; 32],
                attribution: AttributionFormat::Entry,
            },
        },
    )]);
    let mut other = fee_receipt(B, 77, 5, u(1));
    other.key.product = P2;
    other.kind = RevenueSource::ObligationFees { product: P2 };
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: other })]);
    assert_eq!(ledger(&c, B).issued, 10);
}

#[test]
fn attribution_never_from_time() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    // No input but `SettleActivity`/`RecordRevenue` may move `biz_matches` or `issued`:
    // time passing, funding, grants, closes and accepts (AtSettle issues nothing at accept)
    // all leave both exactly as they were.
    c.after(MINUTE, vec![]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: MINE,
        },
    );
    c.ok(vec![admin(B, PoolAdmin::Grant { amount: MINE })]);
    c.ok(vec![accept_on(B, u(2), P, 10, 0)]);
    c.ok(vec![close(B, 0)]);
    c.ok(vec![close(B, 1)]);
    c.after(MINUTE, vec![]);
    assert!(c.s.biz_matches.is_empty());
    assert_eq!(ledger(&c, B).issued, 0);
    // Only the settle moves them — and a match that completes its attribution must also
    // complete its fee routing (§5.3).
    let fx = c.ok(vec![settle_r(
        B,
        0,
        6,
        vec![vault(4)],
        Some(rake_report(1, 4, 4)),
    )]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::MatchRakeRecorded {
            match_id: 1,
            attributed: 4,
            charged: 4,
            ..
        }
    )));
    assert_ne!(ledger(&c, B).matches_commitment, [0u8; 32]);
    assert_eq!(ledger(&c, B).issued, 4);
}

#[test]
fn legacy_ledgers_unconverted() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    let legacy = |c: &Chain| {
        c.s.accounts
            .iter()
            .map(|(a, x)| (*a, (x.credits, x.rake_paid, x.play_weeks, x.week_heats)))
            .collect::<Vec<_>>()
    };
    let before = legacy(&c);
    let revenue = c.s.revenue.mine_today;
    let burned = c.s.supply.burned;
    // A full match lifecycle: escrow, settle with vault and payable legs, an attribution, a
    // receipt, closes, a claim and the payable drain.
    c.ok(vec![
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P, 10, 0),
    ]);
    c.ok(vec![
        settle_r(
            B,
            0,
            6,
            vec![vault(2), to(PAYEE, 2)],
            Some(rake_report(1, 4, 4)),
        ),
        settle_r(B, 1, 10, vec![], Some(rake_report(2, 0, 0))),
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: fee_receipt(B, 50, 8, u(2)),
            },
        ),
    ]);
    c.ok(vec![close(B, 0), close(B, 1), close(B, 2)]);
    if holder(&c, B, u(1)).accrued > 0 {
        c.run(u(1), TxBody::PoolClaim { business: B });
    }
    c.ok(vec![admin(B, PoolAdmin::PayPayable { payee: PAYEE })]);
    // `Account.{credits, rake_paid, play_weeks, week_heats}` and the lane-T ledgers are
    // exactly what they were: the pool never converts or reads them (§8).
    assert_eq!(legacy(&c), before);
    assert_eq!(c.s.revenue.mine_today, revenue);
    assert_eq!(c.s.supply.burned, burned);
}

#[test]
fn invariants_hold_under_rake() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.fund(&[(u(5), 1)]);
    c.ok(vec![
        admin(
            B,
            PoolAdmin::AdmitProduct {
                entry: ProductEntry {
                    product: P2,
                    claim_style: ClaimStyle::AtSettle,
                    open: true,
                    rules_hash: [9; 32],
                    attribution: AttributionFormat::Entry,
                },
            },
        ),
        accept_on(B, u(1), P, 10, 0),
        accept_on(B, u(2), P, 10, 0),
        accept_on(B, u(3), P2, 10, 0),
        accept_on(B, u(5), P, 10, 10),
    ]);
    // Mixed legs, two matches across two products, a refund, closes, a claim, the drain. Match
    // 11's legs total its charged 8 and its attributed shares its charged 8, exactly.
    c.ok(vec![
        settle_r(
            B,
            0,
            6,
            vec![vault(2), to(PAYEE, 2)],
            Some(rake_report(11, 4, 8)),
        ),
        settle_r(
            B,
            1,
            6,
            vec![to(PAYEE_SINK, 4)],
            Some(rake_report(11, 4, 8)),
        ),
        settle_r(B, 2, 7, vec![vault(3)], Some(rake_report(12, 3, 3))),
        pool(B, PoolCall::RefundObligation { obligation: 3 }),
    ]);
    c.ok(vec![
        pool(
            B,
            PoolCall::RecordRevenue {
                receipt: fee_receipt(B, 60, 6, u(2)),
            },
        ),
        close(B, 0),
        close(B, 1),
    ]);
    if holder(&c, B, u(1)).accrued > 0 {
        c.run(u(1), TxBody::PoolClaim { business: B });
    }
    // The sink payable refuses; the priced one drains.
    c.refuse_item(
        admin(B, PoolAdmin::PayPayable { payee: PAYEE_SINK }),
        Refusal::NotAllowed,
    );
    c.ok(vec![admin(B, PoolAdmin::PayPayable { payee: PAYEE })]);
    // Every `check_block` above already ran C1–C10; here the sums are written out once more.
    for (key, m) in &c.s.biz_matches {
        assert!(m.attributed <= m.charged && m.fees <= m.charged, "{key:?}");
        assert_eq!(
            m.records.iter().map(|r| r.attributed).sum::<Amount>(),
            m.attributed,
            "{key:?}"
        );
    }
    let p = ledger(&c, B);
    assert_eq!(
        p.backing + p.claims_unpaid + p.committed + p.payables_unpaid + p.paid,
        p.allocation + p.won + p.payables_in
    );
    assert_eq!(p.escrow_open, 0);
}

#[test]
fn payable_drains_to_owner() {
    let mut c = Chain::settled();
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![accept_on(B, u(1), P, 10, 0)]);
    c.ok(vec![settle_r(
        B,
        0,
        4,
        vec![to(PAYEE, 3), to(PAYEE_SINK, 2)],
        Some(rake_report(1, 5, 5)),
    )]);
    assert_eq!(c.s.biz_payables.get(&(B, PAYEE)).copied(), Some(3));
    assert_eq!(c.s.biz_payables.get(&(B, PAYEE_SINK)).copied(), Some(2));
    let p = ledger(&c, B);
    assert_eq!((p.payables_unpaid, p.payables_in), (5, 5));
    let mut next = p.manifest.clone();
    next.policy_version += 1;
    let epoch = c.s.epoch;
    for changed in 0..3 {
        let mut proposed = next.clone();
        let entries = &mut proposed.custody_accounts.entries;
        match changed {
            0 => entries.swap(1, 2),
            1 => entries[1].owner = Some(u(8)),
            _ => entries[1].owner = None,
        }
        c.refuse_item(
            admin(
                B,
                PoolAdmin::Amend {
                    manifest: proposed,
                    epoch,
                },
            ),
            Refusal::PoolAdmission,
        );
        assert!(ledger(&c, B).pending_amend.is_none());
    }
    // A new policy version with unchanged custody can still take effect.
    c.ok(vec![admin(
        B,
        PoolAdmin::Amend {
            manifest: next,
            epoch,
        },
    )]);
    c.block(vec![]);
    assert_eq!(ledger(&c, B).manifest.policy_version, 2);
    let before = c.mine_of(u(9));
    // The priced payable pays its custody entry's owner; the sink refuses rather than guess.
    c.refuse_item(
        admin(B, PoolAdmin::PayPayable { payee: PAYEE_SINK }),
        Refusal::NotAllowed,
    );
    let effects = c.ok(vec![admin(B, PoolAdmin::PayPayable { payee: PAYEE })]);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::PoolPayable {
            business,
            payee,
            account,
            amount: 3,
            ..
        } if *business == B && *payee == PAYEE && *account == u(9)
    )));
    assert_eq!(c.mine_of(u(9)), before + 3);
    let p = ledger(&c, B);
    assert_eq!((p.payables_unpaid, p.paid), (2, 3));
    assert!(!c.s.biz_payables.contains_key(&(B, PAYEE)));
    // Nothing left to pay: empty and unknown payees refuse.
    c.refuse_item(
        admin(B, PoolAdmin::PayPayable { payee: PAYEE }),
        Refusal::ZeroAmount,
    );
    c.refuse_item(
        admin(
            B,
            PoolAdmin::PayPayable {
                payee: PayeeRef {
                    kind: 9,
                    id: [0; 32],
                },
            },
        ),
        Refusal::ZeroAmount,
    );
}

#[test]
fn hold_bridges_to_obligation() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    up_rake(&mut c, B, u(9), 1_000 * MINE);
    // A held buy-in becomes the obligation's escrow in one item (D8): the hold's owner is the
    // account, `terms.locked` must equal the hold's amount, and the hold is gone afterwards.
    c.run(u(1), enter(LOWEST));
    assert_eq!(c.s.holds[&(LOWEST, u(1))].amount, MINE);
    let held = c.mine_of(u(1));
    c.refuse_item(
        pool(
            B,
            PoolCall::AcceptFromHold {
                lobby: LOWEST,
                key: u(1),
                product: P,
                terms: biz::AcceptTerms {
                    locked: MINE + 1,
                    worst: 0,
                    basis: 0,
                    basis_frac: 0,
                    long: false,
                },
            },
        ),
        Refusal::BadParam,
    );
    assert!(c.s.holds.contains_key(&(LOWEST, u(1))));
    c.ok(vec![pool(
        B,
        PoolCall::AcceptFromHold {
            lobby: LOWEST,
            key: u(1),
            product: P,
            terms: biz::AcceptTerms {
                locked: MINE,
                worst: 0,
                basis: 0,
                basis_frac: 0,
                long: false,
            },
        },
    )]);
    assert!(!c.s.holds.contains_key(&(LOWEST, u(1))));
    assert_eq!(
        c.mine_of(u(1)),
        held,
        "the hold's escrow moved, nothing was debited twice"
    );
    let ob = c.s.biz_obligations.get(&(B, 0)).copied().unwrap();
    assert_eq!((ob.account, ob.locked, ob.product), (u(1), MINE, P));
    assert_eq!(ledger(&c, B).escrow_open, MINE);
    // The bridged obligation settles like any other.
    c.ok(vec![settle_r(B, 0, MINE, vec![], None)]);
    assert!(c.s.biz_obligations.is_empty());
    // And a hold already spent cannot bridge again.
    c.refuse_item(
        pool(
            B,
            PoolCall::AcceptFromHold {
                lobby: LOWEST,
                key: u(1),
                product: P,
                terms: biz::AcceptTerms {
                    locked: MINE,
                    worst: 0,
                    basis: 0,
                    basis_frac: 0,
                    long: false,
                },
            },
        ),
        Refusal::NotHeld,
    );
}

#[test]
fn obliging_pool_needs_a_product() {
    let mut c = Chain::settled();
    // D6: the registry check is reachable for `AuthorityOnly` — a pool whose revenue sources
    // oblige but whose registry names no product refuses at proposal.
    let mut m = rake_manifest(B, u(9));
    m.product_registry.products = vec![];
    c.refuse_item(
        admin(B, PoolAdmin::Propose { manifest: m }),
        Refusal::BadParam,
    );
    // A pool that obliges nothing (grants only) may propose with an empty registry.
    let mut m = manifest(B, u(9));
    m.revenue_sources = vec![RevenueSource::Grant];
    m.product_registry.products = vec![];
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
}
