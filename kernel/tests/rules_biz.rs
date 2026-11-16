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
    Amount, Asset, Authority, BusinessId, ChainInput, Effect, GameId, Item, MINE, ProductId,
    Refusal, TableInput, TxBody,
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
        ownership_asset: OwnershipAsset::EconomicOnly,
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::ExpectedCost,
            rate: Rate { num: 1, den: 1 },
            curve: None,
        },
        eligibility_rule: EligibilityRule { delay_closes: 1 },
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

fn accept(b: BusinessId, account: mine_kernel::AccountId, locked: Amount, worst: Amount, basis: Amount) -> Item {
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
    c.ok(vec![admin(b, PoolAdmin::Propose { manifest: manifest(b, funder) })]);
    c.ok(vec![admin(b, PoolAdmin::Qualify { gates: GATES })]);
    if fund > 0 {
        c.run(funder, TxBody::PoolFund { business: b, amount: fund });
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
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 42, 100 * MINE, 1) })]);
    c.run(u(9), TxBody::PoolFund { business: B, amount: 100 * MINE });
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
    assert!(effects.iter().any(|e| matches!(e, Effect::PoolSettled { business, .. } if *business == B)));
    assert_eq!(ledger(&c, B).paid, 500 * MINE);
    let q = ledger(&c, B2);
    assert_eq!((q.won, q.paid, q.escrow_open, q.exposure_open), (0, 0, 0, 0));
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
    assert_eq!(count(&effects, |e| matches!(e, Effect::PoolRevenue { .. })), 0);
    assert_eq!(ledger(&c, B).won, 30 * MINE);
}

#[test]
fn two_indexers_one_fill() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 9, 30 * MINE, 1) })]);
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
    c.ok(vec![admin(B, PoolAdmin::Amend { manifest: m2, epoch: c.s.epoch })]);
    c.block(vec![]); // `due` lands the amendment at the block's top.
    assert_eq!(ledger(&c, B).manifest.policy_version, 2);
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 5, 10 * MINE, 1) }),
        Refusal::StalePolicy,
    );
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 5, 10 * MINE, 2) })]);
}

#[test]
fn remainder_conservation() {
    let mut c = Chain::settled();
    up(&mut c, B, u(9), 1_000 * MINE);
    // One holder, three units; a share of 5 MINE cannot divide evenly: the carry takes the rest.
    c.ok(vec![accept(B, u(1), MINE, 0, 3)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 10 * MINE, 1) })]);
    let effects = c.ok(vec![close(B, 1)]);
    let closed = the(&effects, |e| match e {
        Effect::PoolClosed { shared, step, supply, .. } => Some((*shared, *step, *supply)),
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
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 7 * MINE, 1) })]);
    c.ok(vec![close(B, 1)]);
    c.ok(vec![accept(B, u(2), MINE, 0, 1)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 7, 11 * MINE, 1) })]);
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
    assert_eq!((p.committed - p.claimed - accrued) * house::SCALE, fracs + p.carry);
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
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 10 * MINE, 1) })]);
    c.ok(vec![close(B, 1)]);
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 7, 10 * MINE, 1) })]);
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
    c.run(u(9), TxBody::PoolFund { business: B, amount: 1_000 * MINE });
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
    c.run(u(9), TxBody::PoolFund { business: B, amount: 1_000 * MINE });
    c.ok(vec![admin(B, PoolAdmin::Activate)]);
    c.ok(vec![accept(B, u(1), MINE, 0, 10)]);
    c.ok(vec![settle_ob(B, 0, MINE)]);
    c.ok(vec![close(B, 0)]);
    // u(2) issues into period 1's bucket: it joins the supply at close 2, not close 1.
    c.ok(vec![accept(B, u(2), MINE, 0, 2_000)]);
    c.ok(vec![settle_ob(B, 1, MINE)]);
    // Earnings land, but supply 10 is under `min_sharing`: the share stays in backing and the
    // index does not move.
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 8 * MINE, 1) })]);
    let effects = c.ok(vec![close(B, 1)]);
    let shared = the(&effects, |e| match e {
        Effect::PoolClosed { shared, .. } => Some(*shared),
        _ => None,
    });
    assert_eq!(shared, 0);
    assert_eq!(ledger(&c, B).index, 0);
    assert_eq!(ledger(&c, B).committed, 0);
    // Once eligible supply passes the gate the next close's earnings share normally.
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 7, 8 * MINE, 1) })]);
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
    c.run(u(9), TxBody::PoolFund { business: B, amount: 90 * MINE });
    c.refuse_item(admin(B, PoolAdmin::Activate), Refusal::PoolNotFunded);
    c.run(u(9), TxBody::PoolFund { business: B, amount: 10 * MINE });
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
    c.refuse_item(settle_ob(B, 0, 50 * MINE + 201 * MINE), Refusal::SplitDoesNotAddUp);
    c.refuse_item(
        accept(B, u(1), 0, 2_000 * MINE, 0),
        Refusal::PoolAdmission,
    );
    // A receipt naming a policy version ahead of the live one refuses the same way.
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 3, MINE, 2) }),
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
    let effects = c.run(u(9), TxBody::PoolFund { business: B, amount: 70 * MINE });
    let paid: Vec<(mine_kernel::AccountId, Amount)> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::PoolQueuePaid { account, amount, .. } => Some((*account, *amount)),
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
    assert_eq!(ledger(&c, B).manifest.lifecycle.state, PoolState::AdmissionPaused);
    c.refuse_item(accept(B, u(1), MINE, MINE, 0), Refusal::PoolNotActive);
    // Settlements, closes and claims still run.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    c.ok(vec![close(B, 0)]);
    // A standalone receipt needs the active state (spec §6.2).
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 10 * MINE, 1) }),
        Refusal::PoolNotActive,
    );
    c.ok(vec![admin(B, PoolAdmin::SetAdmission { open: true })]);
    // Back active: obligations admit again, and the rest of the flow runs.
    c.ok(vec![accept(B, u(1), 50 * MINE, 0, 10 * MINE)]);
    c.ok(vec![settle_ob(B, 1, 0)]);
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 10 * MINE, 1) })]);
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
    assert_eq!(ledger(&c, B).manifest.lifecycle.state, PoolState::WindingDown);
    c.refuse_item(accept(B, u(1), MINE, MINE, 0), Refusal::PoolNotActive);
    // Open obligations still settle; the pool retires only when they are gone.
    c.refuse_item(admin(B, PoolAdmin::Retire), Refusal::PoolNotActive);
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    c.ok(vec![admin(B, PoolAdmin::Retire)]);
    assert_eq!(ledger(&c, B).manifest.lifecycle.state, PoolState::Retired);
    c.refuse_item(settle_ob(B, 0, 0), Refusal::PoolNotActive);
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 8, MINE, 1) }),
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
    c.ok(vec![admin(B, PoolAdmin::Amend { manifest: m2, epoch: c.s.epoch })]);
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
    c.run(u(9), TxBody::PoolFund { business: B, amount: 1_000 * MINE });
    c.ok(vec![admin(B, PoolAdmin::Activate)]);
    let mut m2 = manifest(B, u(9));
    m2.authority.notice_epochs = 2;
    m2.authority.emergency.may_wind_down = false;
    m2.policy_version = 2;
    c.refuse_item(
        admin(B, PoolAdmin::Amend { manifest: m2.clone(), epoch: c.s.epoch + 1 }),
        Refusal::BadAnnouncement,
    );
    c.refuse_item(
        admin(B, PoolAdmin::WindDown { epoch: c.s.epoch + 1 }),
        Refusal::BadAnnouncement,
    );
    // At the bound both are taken.
    c.ok(vec![admin(B, PoolAdmin::Amend { manifest: m2, epoch: c.s.epoch + 2 })]);
    c.ok(vec![admin(B, PoolAdmin::WindDown { epoch: c.s.epoch + 2 })]);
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
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 6, 9 * MINE, 1) }),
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
        pool(B2, PoolCall::RecordRevenue { receipt: receipt(B2, 1, MINE, 1) }),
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
    r.kind = RevenueSource::ObligationNet { product: ProductId(9) };
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: r }),
        Refusal::NoSuchProduct,
    );
    // A receipt for an activity whose obligation still stands is not terminal: the settlement
    // writes that receipt itself (spec §3.2.1).
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 0, MINE, 1) }),
        Refusal::NotAllowed,
    );
    // A settled activity's receipt is already written: a conflicting re-presentation refuses.
    c.ok(vec![settle_ob(B, 0, 50 * MINE)]);
    c.refuse_item(
        pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 0, MINE, 1) }),
        Refusal::ConflictingReceipt,
    );
    // A fresh standalone receipt lands, its MINE drawn from the account it names.
    c.ok(vec![pool(B, PoolCall::RecordRevenue { receipt: receipt(B, 5, 25 * MINE, 1) })]);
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
        TierEdge { from: 0, rate: Rate { num: 0, den: 1 } },
        TierEdge { from: 33_334 * MINE, rate: Rate { num: 1, den: 2 } },
        TierEdge { from: 100_000 * MINE, rate: Rate { num: 1, den: 1 } },
    ]);
    m.distribution_rule.min_sharing = house::MIN_SHARING;
    m.distribution_rule.floor = 0;
    m.risk_policy.min_capacity = MINE;
    c.ok(vec![admin(B, PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![admin(B, PoolAdmin::Qualify { gates: GATES })]);
    c.run(u(9), TxBody::PoolFund { business: B, amount: 100_000 * MINE });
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
        c.run(who, TxBody::HouseBet {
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
        });
        c.ok(vec![accept(B, who, stake, 50 * MINE, cost)]);
        c.ok(vec![
            Item::Table(TableInput::HouseSettle { round: i, returned, jackpot: None }),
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
        assert_eq!(q.committed, h.committed, "committed diverged at close {day}");
    }
    for n in 1..=3u8 {
        let e = house::edge_of(&c.s, &u(n));
        let a = holder(&c, B, u(n));
        assert_eq!(a.eligible, e.eligible, "eligible diverged for u({n})");
        assert_eq!(a.accrued, e.accrued, "accrued diverged for u({n})");
        assert_eq!(a.accrued_frac, e.accrued_frac, "fracs diverged for u({n})");
    }
}
