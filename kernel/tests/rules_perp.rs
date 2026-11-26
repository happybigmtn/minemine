//! The PERP product's rules (`docs/build/PERP-PRODUCT.md` §10): the leveraged listing over the
//! business pool and the NDF underlier — opens escrowing margin through `biz::accept`, closes
//! paying stake-first through `biz::settle`, the frozen boundary and worst-first bounded
//! liquidation clock, expiry at the kernel's settled fixing only, the FIFO debt queue, fee-leg
//! routing, receipt binding, restructure semantics, admission gates, determinism and refusal
//! atomicity. Every block goes through `Chain::apply`, which runs `check_block` — `check_biz`
//! C1–C10 and the product's own joins — after every transition.
//!
//! Fixtures are local to this file (`mod fx`): nothing in `rules_biz.rs`, `rules_forward.rs`
//! or `tests/underlier.rs` is reused or modified. Every manifest and rule carries explicit
//! values; the payout convention and the issuance selection are always declared, as P5/P1
//! require — a listing that names neither is never admitted.

mod common;

use common::*;
use mine_kernel::biz::{self, *};
use mine_kernel::invariants::total_mine;
use mine_kernel::perp::*;
use mine_kernel::underlier::*;
use mine_kernel::{
    AccountId, Amount, Asset, Authority, BlockInputs, BusinessId, ChainInput, Effect, Item, Params,
    ProductId, Refusal, Side, State, TableInput, TxBody, MINE,
};

// ===============================================================================================
// Fixtures — every value explicit, nothing defaulted
// ===============================================================================================

mod fx {
    use super::*;

    /// The one PERP pool every listing lives in (PERP-PRODUCT §2).
    pub const B: BusinessId = BusinessId(7);
    /// The launch listing's product id — `ProductId(NDF_UNDERLIER_ID)`.
    pub const PERP: ProductId = ProductId(1);
    /// A second listing on the same pool and underlier, for isolation tests.
    pub const PERP2: ProductId = ProductId(2);
    /// A plain pool product (not a PERP listing) for queue/fee plumbing tests.
    pub const PLAIN: ProductId = ProductId(50);

    /// The chain parameters: the settled forward on the real clock, the bot band off as every
    /// rule test sets it.
    pub fn params() -> Params {
        let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
        p.pool_top_bps = 0;
        p.full_crowd = 0;
        p.mining_daily_cap = 0;
        p.fee_burn_bps = 0;
        p.fee_router_enabled = false;
        p.mm_guard = mine_kernel::MmGuardParams::off();
        p.perp_oi_cap_bps_of_depth = 0;
        p.forward.daily_clamp_bps = 0;
        p.forward.use_median_fixing = false;
        p.forward.position_bps = 0;
        p.forward.open_cap_bps = 0;
        p.forward.trade_cap_bps = 0;
        p.forward.cap_gross_payout_at_twice_margin = false;
        p.fee_mint_twap_bps = 0;
        p.fee_mint_lock_days = 0;
        p
    }

    /// A staged launch for lifecycle tests: a forward day of an hour, contracts of `life`
    /// days, a ten-day fixing window (≥ 7 for D-224 median-7 fallback).
    pub fn staged(life: u64) -> Params {
        let mut p = params();
        p.forward.day_ms = HOUR;
        p.forward.life_days = life;
        p.forward.window_days = 10;
        p
    }

    /// The NDF listing manifest — every [OPEN] of UNDERLIER §12 set explicitly within D-224
    /// launch bounds. `stale`/`max_liq` vary per test; everything else is the suite's fixture.
    pub fn ndf(stale: StaleLiqPolicy, max_liq: u32) -> NdfManifest {
        NdfManifest {
            first_contract: 1,
            max_obs_age_blocks: 8,
            gap_samples: GapSamples::CountAsObserved,
            transform: MarkTransform::BandedLive { band_bps: 45 },
            stale_liq_policy: stale,
            max_liquidations_per_block: max_liq,
            entry_bps: 45,
            exit_bps: 45,
            max_slippage_bps: 100,
            expiry_admission_cutoff: 30,
            max_liability: 100_000 * MINE,
            liability_bound: LiabilityBound::ProportionalMaxWin {
                max_move_bps: 4_000,
                max_win: 10_000 * MINE,
            },
            market_budget: 100_000 * MINE,
            aggregate_budget: 250_000 * MINE,
            max_leverage: 5,
            max_position_margin: 5_000 * MINE,
            max_position_notional: 25_000 * MINE,
            min_depth: 100 * MINE,
            gate_bps: 45,
            min_manip_cost: MINE / 10,
            worst_mark_gap_bps: 500,
            liquidation_buffer_bps: 500,
        }
    }

    /// The windowed-stat variant for the stale-mark tests: D-224's median-7 daily-close
    /// fallback — absent once every sample is older than `max_obs_age_blocks`.
    pub fn ndf_windowed(stale: StaleLiqPolicy, max_liq: u32) -> NdfManifest {
        NdfManifest {
            transform: MarkTransform::WindowedStat {
                source: SampleSource::DailyCloses,
                window: 7,
                stat: Stat::Median,
            },
            ..ndf(stale, max_liq)
        }
    }

    /// The product-layer rules: D-224 launch defaults with explicit P5/P1 selections.
    /// `vault_bps`/`payee_bps`/`payee` are the fee-leg knobs.
    pub fn rules(vault_bps: u32, payee_bps: u32, payee: Option<PayeeRef>) -> PerpRules {
        PerpRules {
            payout: Some(PayoutConvention::LinearReturn),
            issuance: Some(PerpIssuance {
                timing: IssuanceTiming::AtSettle,
                basis: IssuanceBasis::SettledLoss,
            }),
            min_position_margin: 50 * MINE,
            admission_stop_trigger: 25,
            hold_bps: 0,
            vault_bps,
            payee_bps,
            payee,
            allow_increase: false,
            force_close_at_cutoff: true,
        }
    }

    /// The plain rules every non-fee test uses.
    pub fn plain_rules() -> PerpRules {
        rules(0, 0, None)
    }

    /// The pool manifest the listings live in: `SettledLoss` issuance (the P1 selection the
    /// rules must match), fee and net revenue for the PERP products, manual closes.
    pub fn pool_manifest(b: BusinessId, funder: AccountId) -> PoolManifest {
        PoolManifest {
            business_id: b,
            policy_version: 1,
            keep_versions: 4,
            revenue_sources: vec![
                RevenueSource::ObligationFees { product: PERP },
                RevenueSource::ObligationNet { product: PERP },
                RevenueSource::ObligationFees { product: PERP2 },
                RevenueSource::ObligationNet { product: PERP2 },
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
                        compartment: CompartmentId::Escrow,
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
                basis: IssuanceBasis::SettledLoss,
                rate: Rate { num: 1, den: 1 },
                curve: None,
            },
            eligibility_rule: EligibilityRule {
                delay_closes: 1,
                staking_required: false,
            },
            distribution_rule: DistributionRule {
                floor: 250_000 * MINE,
                share: ShareRule::Tiered(vec![
                    TierEdge {
                        from: 0,
                        rate: Rate { num: 0, den: 1 },
                    },
                    TierEdge {
                        from: 500_000 * MINE,
                        rate: Rate { num: 1, den: 2 },
                    },
                    TierEdge {
                        from: 750_000 * MINE,
                        rate: Rate { num: 1, den: 1 },
                    },
                ]),
                cadence: Cadence::Manual,
                min_sharing: 1,
            },
            risk_policy: RiskPolicy {
                obligation_bps: 300,
                long_obligation_bps: 300,
                window_bps: 2_000,
                open_bps: 5_000,
                window_ms: MINUTE,
                min_capacity: 250_000 * MINE,
            },
            product_registry: ProductRegistry {
                rule: RegistryRule::Allowlist(vec![PERP, PERP2, PLAIN]),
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

    /// Items.
    pub fn pool_admin(b: BusinessId, call: PoolAdmin) -> Item {
        Item::Chain(ChainInput::PoolAdmin {
            business: b,
            call: Box::new(call),
        })
    }

    pub fn perp_admin(call: PerpCall) -> Item {
        Item::Chain(ChainInput::Perp {
            call: Box::new(call),
        })
    }

    /// A PERP user verb as a transaction for `who`.
    pub fn perp_tx(c: &Chain, who: AccountId, call: PerpUserCall) -> Item {
        c.tx(who, TxBody::Perp { call })
    }

    /// A plain pool obligation accept for queue plumbing.
    pub fn plain_accept(b: BusinessId, account: AccountId, locked: Amount, worst: Amount) -> Item {
        Item::Table(TableInput::Pool {
            business: b,
            call: PoolCall::Accept {
                account,
                product: PLAIN,
                terms: biz::AcceptTerms {
                    locked,
                    worst,
                    basis: locked,
                    basis_frac: 0,
                    long: false,
                },
            },
        })
    }

    /// A forward trade that moves the live price: `Buy` pushes it up, `Sell` down. Underlier
    /// volume only — PERP fills never appear in `day_units`/`day_mine`.
    pub fn fwd(side: Side, mine: Amount) -> TxBody {
        TxBody::FwdOpen {
            side,
            mine,
            least: 0,
        }
    }
}

use fx::*;

// ===============================================================================================
// Chain and pool setup helpers
// ===============================================================================================

/// A funded chain: ordinary accounts plus the funder u(9); the first `fund` block runs the
/// forward clock, so the first contract is live before any listing admits.
fn chain(params: Params) -> Chain {
    let mut c = Chain::new(params);
    c.fund(&[(u(1), 1), (u(2), 1), (u(3), 1), (u(4), 1), (u(9), 1)]);
    c
}

/// The suite's usual chain.
fn up() -> Chain {
    chain(fx::params())
}

/// Tops an account up out of the market's reserve — the way `rules_forward` funds pushes:
/// the reserve and the account move together, so every sum is unchanged.
fn rich(c: &mut Chain, who: AccountId, amount: Amount) {
    if c.s.accounts.get(&who).is_none() {
        c.fund(&[(who, 1)]);
    }
    let have = c.mine_of(who);
    if have < amount {
        let need = amount - have;
        c.s.rule[mine_kernel::RuleAccount::Investors.index()] -= need;
        c.s.accounts.get_mut(&who).unwrap().mine += need;
    }
}

/// The pool, proposed and qualified — not yet funded or active.
fn propose_qualify(c: &mut Chain, b: BusinessId, funder: AccountId) {
    c.ok(vec![fx::pool_admin(
        b,
        PoolAdmin::Propose {
            manifest: fx::pool_manifest(b, funder),
        },
    )]);
    c.ok(vec![fx::pool_admin(
        b,
        PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        },
    )]);
}

/// A listing admission item.
fn admit_item(
    b: BusinessId,
    product: ProductId,
    manifest: &NdfManifest,
    rules: &PerpRules,
) -> Item {
    fx::perp_admin(PerpCall::AdmitListing {
        business: b,
        product,
        manifest: *manifest,
        rules: *rules,
        rules_hash: [9; 32],
    })
}

/// The whole fixture: pool proposed, qualified, listing(s) admitted, pool funded `backing`,
/// activated. `listings` is `(product, manifest, rules)` per listing.
fn up_pool(
    c: &mut Chain,
    b: BusinessId,
    funder: AccountId,
    backing: Amount,
    listings: &[(ProductId, NdfManifest, PerpRules)],
) {
    propose_qualify(c, b, funder);
    for (product, manifest, rules) in listings {
        c.ok(vec![admit_item(b, *product, manifest, rules)]);
    }
    rich(c, funder, backing);
    c.run(
        funder,
        TxBody::PoolFund {
            business: b,
            amount: backing,
        },
    );
    c.ok(vec![fx::pool_admin(b, PoolAdmin::Activate)]);
    let p = c.s.biz_pools.get(&b).unwrap();
    assert_eq!(p.manifest.lifecycle.state, PoolState::Active);
    assert_eq!(p.backing, backing);
}

/// The standard fixture: one `Identity`/`SuspendLiquidation` listing with four liquidations a
/// block, pool backed by `backing` MINE.
fn fixture(backing: Amount) -> Chain {
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        backing,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::plain_rules(),
        )],
    );
    c
}

/// Opens a position and returns its obligation id (the pool's `next_obligation` before it).
fn open(
    c: &mut Chain,
    who: AccountId,
    market: ProductId,
    side: FillSide,
    margin: Amount,
    leverage: u32,
) -> u64 {
    let id = c.s.biz_pools.get(&B).unwrap().next_obligation;
    c.ok(vec![fx::perp_tx(
        c,
        who,
        PerpUserCall::Open {
            market,
            side,
            margin,
            leverage,
            expect: None,
        },
    )]);
    id
}

/// A close verb for `who`.
fn close_tx(c: &Chain, who: AccountId, obligation: u64) -> Item {
    fx::perp_tx(
        c,
        who,
        PerpUserCall::Close {
            obligation,
            expect: None,
        },
    )
}

/// The position leaf for `obligation`.
fn pos(c: &Chain, obligation: u64) -> PerpPosition {
    *c.s.perp_positions
        .get(&(B, obligation))
        .expect("the position leaf")
}

/// The pool obligation for `obligation`.
fn ob(c: &Chain, obligation: u64) -> Obligation {
    *c.s.biz_obligations
        .get(&(B, obligation))
        .expect("the obligation leaf")
}

/// The market leaf for `product`.
fn mkt(c: &Chain, product: ProductId) -> PerpMarket {
    c.s.perp_markets
        .get(&product)
        .expect("the market leaf")
        .clone()
}

/// The pool ledger.
fn pool(c: &Chain) -> &PoolLedger {
    c.s.biz_pools.get(&B).expect("the pool")
}

/// The `(obligation, exit, returned)` triples a block's `PerpSettled` effects carry.
fn perp_settled(effects: &[Effect]) -> Vec<(u64, Amount, Amount)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PerpSettled {
                obligation,
                exit,
                returned,
                ..
            } => Some((*obligation, *exit, *returned)),
            _ => None,
        })
        .collect()
}

/// One forward trade in a block of its own — used where a multi-block price walk would let
/// the liquidation clock drain positions before the test asks for them.
fn jump(c: &mut Chain, who: AccountId, side: Side, mine: Amount) {
    c.run(who, fx::fwd(side, mine));
}

/// Closes one forward day so `forward_reference` updates to the day's VWAP and `BandedLive`
/// tracks a move past ±45 bps, returning the effects of that head.
fn roll_day(c: &mut Chain) -> Vec<Effect> {
    let next = c.s.time_ms + c.s.params.forward.day_ms;
    c.at(next, None, vec![])
}

/// The listing's current published risk mark.
fn live_mark(c: &Chain, product: ProductId) -> Amount {
    mkt(c, product).last_mark.expect("the listing's mark").price
}

/// Every obligation `who` holds open on the pool.
fn obligations_of(c: &Chain, who: AccountId) -> Vec<u64> {
    c.s.biz_obligations
        .iter()
        .filter(|((b, _), o)| *b == B && o.account == who)
        .map(|((_, n), _)| *n)
        .collect()
}

/// The §5.5 C1 ledger identity, checked by hand once per conservation test.
fn assert_c1(c: &Chain) {
    let p = pool(c);
    assert_eq!(
        p.backing + p.claims_unpaid + p.committed + p.payables_unpaid + p.paid,
        p.allocation + p.won + p.payables_in
    );
    assert!(p.queue_debt == 0 || p.backing == 0);
}

/// `boundary_of`'s LinearReturn arm, as the tests' own arithmetic: `distance = BPS/L − buffer`,
/// a long's boundary `distance` below entry, a short's `distance` above.
fn boundary_local(entry: Amount, side: FillSide, leverage: u32, buffer_bps: u32) -> Amount {
    let distance = 10_000u128 / leverage as u128 - buffer_bps as u128;
    let factor = match side {
        FillSide::Long => 10_000u128 - distance,
        FillSide::Short => 10_000u128 + distance,
    };
    entry * factor / 10_000
}

/// Lets `expected` take the after-state's `last_mark` on every market — the one leaf the PERP
/// clock rewrites every head even when it settles nothing. Everything else stays compared.
fn allow_clock(expected: &mut State, after: &State) {
    let keys: Vec<ProductId> = expected.perp_markets.keys().copied().collect();
    for k in keys {
        if let (Some(m), Some(am)) = (
            expected.perp_markets.get_mut(&k),
            after.perp_markets.get(&k),
        ) {
            m.last_mark = am.last_mark;
        }
    }
}

/// A refused transaction on a chain that has a PERP listing: like `Chain::refuse_tx`, but the
/// clock's own `last_mark` republish each head is allowed — it is not the refused item's work.
fn refuse_perp_tx(c: &mut Chain, who: AccountId, body: TxBody, why: Refusal) {
    let before = c.s.clone();
    let item = c.tx(who, body);
    let effects = c.block(vec![item]);
    assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
    let mut expected = before;
    expected.height += 1;
    let epoch = expected.epoch;
    let account = expected
        .accounts
        .get_mut(&who)
        .expect("the signer has an account");
    account.nonce += 1;
    if account.lane.general_epoch != epoch {
        account.lane.general_epoch = epoch;
        account.lane.general = 0;
    }
    account.lane.general += 1;
    allow_clock(&mut expected, &c.s);
    assert_eq!(
        c.s, expected,
        "a refused transaction changed more than its nonce, lane and the clock's mark"
    );
}

/// A refused item on a chain that has a PERP listing: like `Chain::refuse_item`, but the
/// clock's `last_mark` republish is allowed.
fn refuse_perp_item(c: &mut Chain, item: Item, why: Refusal) {
    let before = c.s.clone();
    let effects = c.block(vec![item]);
    assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
    let mut expected = before;
    expected.height += 1;
    allow_clock(&mut expected, &c.s);
    assert_eq!(
        c.s, expected,
        "a refused item changed more than the height and the clock's mark"
    );
}

// ===============================================================================================
// §10 — the named tests
// ===============================================================================================

#[test]
fn an_open_locks_margin_into_escrow_and_charges_the_gates() {
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 10_000 * MINE);
    let margin = 1_000 * MINE;
    let leverage = 5;
    let before_total = total_mine(&c.s);
    let (escrow, exposure, window, biz_exp) = {
        let p = pool(&c);
        (
            p.escrow_open,
            p.exposure_open,
            p.window_used,
            c.s.biz_exposure.get(&(B, PERP)).copied().unwrap_or(0),
        )
    };
    let mine_before = c.mine_of(u(1));

    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, leverage);

    // The margin is escrowed: the account paid `locked`, the pool's compartments charged.
    assert_eq!(c.mine_of(u(1)), mine_before - margin);
    let p = pool(&c);
    assert_eq!(p.escrow_open, escrow + margin);
    let pos = pos(&c, id);
    let worst = ob(&c, id).worst;
    assert!(worst > 0);
    assert_eq!(p.exposure_open, exposure + worst);
    assert_eq!(p.window_used, window + worst);
    assert_eq!(
        c.s.biz_exposure.get(&(B, PERP)).copied().unwrap_or(0),
        biz_exp + worst
    );
    // The product aggregates agree with the leaves (check_perp proves it block-wise; the
    // numbers are written out here too).
    let m = mkt(&c, PERP);
    assert_eq!(m.oi_short, pos.notional);
    assert_eq!(m.oi_long, 0);
    assert_eq!(m.worst_sum, worst);
    assert_eq!(m.positions, 1);
    assert_eq!(pos.notional, margin * leverage as Amount);
    assert_eq!(pos.leverage, leverage);
    assert_eq!(pos.contract, c.s.forward.contract);
    assert_eq!(pos.market, PERP);
    // The index row exists and joins back.
    let row = (PERP, pos.contract, 1u8, pos.boundary, id);
    assert!(c.s.perp_open.contains_key(&row));
    // Nothing was minted or burned: the obligation's escrow is ordinary MINE moved, not created.
    assert_eq!(total_mine(&c.s), before_total);
    assert_c1(&c);
}

#[test]
fn a_close_pays_stake_first_then_the_win() {
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 10_000 * MINE);
    let margin = 1_000 * MINE;
    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, 5);
    let entry = pos(&c, id).entry;
    let locked = ob(&c, id).locked;
    let worst = ob(&c, id).worst;
    rich(&mut c, u(2), 400_000 * MINE);

    // A dip: the short wins. One sell + day roll moves the banded mark; the exit fill and
    // `returned` are the kernel's own arithmetic, recomputed here.
    jump(&mut c, u(2), Side::Sell, 300_000 * MINE);
    roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark < entry,
        "the short must be in the money: mark {mark} entry {entry}"
    );
    let spec = UnderlierSpec::ndf(&mkt(&c, PERP).manifest, &c.s);
    let exit = spec.fills.exit(FillSide::Short, mark);
    let pos = pos(&c, id);
    let mag = ratio(pos.notional, entry.abs_diff(exit), entry);
    let returned = (locked + mag).min(locked + worst);
    assert!(returned > locked, "the close must pay a win");
    let uprofit = returned - locked;

    let before = c.mine_of(u(1));
    let effects = c.ok(vec![close_tx(&c, u(1), id)]);

    // Stake first, then the win: the account is paid its stake back now (`min(returned,
    // locked)`); the win `uprofit` is a funded claim the pool pays later.
    assert_eq!(c.mine_of(u(1)), before + returned.min(locked));
    let p = pool(&c);
    assert_eq!(p.escrow_open, 0);
    assert_eq!(p.exposure_open, 0);
    let settled = the(&effects, |e| match e {
        Effect::PoolSettled {
            obligation,
            returned: r,
            ..
        } => (*obligation == id).then_some(*r),
        _ => None,
    });
    assert_eq!(settled, returned);
    let ps = the(&effects, |e| match e {
        Effect::PerpSettled {
            obligation,
            exit: x,
            returned: r,
            ..
        } => (*obligation == id).then_some((*x, *r)),
        _ => None,
    });
    assert_eq!(ps, (exit, returned));
    // DeferredFunded and fully backed: the win is a funded claim, never a queue entry.
    assert_eq!(p.claims_unpaid, uprofit);
    assert_eq!(p.queue_debt, 0);
    // The leaves are gone: obligation, position, index row, aggregates.
    assert!(c.s.biz_obligations.get(&(B, id)).is_none());
    assert!(c.s.perp_positions.get(&(B, id)).is_none());
    assert!(c.s.perp_open.is_empty());
    let m = mkt(&c, PERP);
    assert_eq!((m.positions, m.worst_sum, m.oi_short), (0, 0, 0));
}

#[test]
fn conservation_holds_for_every_position_item() {
    let mut c = chain(fx::staged(40));
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::plain_rules(),
        )],
    );
    for n in 1..=4 {
        rich(&mut c, u(n), 50_000 * MINE);
    }
    rich(&mut c, u(3), 1_500_000 * MINE);
    let total = total_mine(&c.s);
    let check = |c: &Chain| {
        assert_eq!(total_mine(&c.s), total, "MINE appeared or vanished");
        assert_c1(c);
    };

    // Open, reduce, close — each a position item (Increase is disabled under D-224).
    let a = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    check(&c);
    c.ok(vec![fx::perp_tx(
        &c,
        u(1),
        PerpUserCall::Reduce {
            obligation: a,
            keep_margin: 600 * MINE,
            keep_notional: 3_000 * MINE,
        },
    )]);
    check(&c);
    let a2 = obligations_of(&c, u(1))
        .into_iter()
        .next()
        .expect("the kept leg");
    c.ok(vec![close_tx(&c, u(1), a2)]);
    check(&c);

    // A liquidation item: rally through a second short's boundary and roll the day so the
    // banded mark crosses and the clock liquidates it.
    let b = open(&mut c, u(2), PERP, FillSide::Short, 1_000 * MINE, 5);
    check(&c);
    jump(&mut c, u(3), Side::Buy, 1_000_000 * MINE);
    roll_day(&mut c);
    check(&c);
    assert!(c.s.perp_positions.get(&(B, b)).is_none());

    // An expiry-settle item: a third position rides the contract directly into settlement.
    let d = open(&mut c, u(4), PERP, FillSide::Short, 1_000 * MINE, 5);
    check(&c);
    let expiry_day = c.s.forward.opened_day + c.s.params.forward.life_days;
    let at = c.s.params.genesis_ms + expiry_day * c.s.params.forward.day_ms;
    c.at(at.max(c.s.time_ms), None, vec![]);
    check(&c);
    for _ in 0..8 {
        if c.s.perp_positions.get(&(B, d)).is_none() {
            break;
        }
        c.block(vec![]);
        check(&c);
    }
    assert!(c.s.perp_positions.get(&(B, d)).is_none());
    assert!(c.s.perp_open.is_empty());
    assert_eq!(mkt(&c, PERP).positions, 0);
}

#[test]
fn margin_sufficiency_refuses_undermargined_opens() {
    let mut c = up();
    let mut ndf2 = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    ndf2.max_liability = 40_000 * MINE;
    up_pool(
        &mut c,
        B,
        u(9),
        2_000_000 * MINE,
        &[
            (
                PERP,
                fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
                fx::plain_rules(),
            ),
            (PERP2, ndf2, fx::plain_rules()),
        ],
    );
    let open_call = |margin: Amount, leverage: u32| TxBody::Perp {
        call: PerpUserCall::Open {
            market: PERP,
            side: FillSide::Short,
            margin,
            leverage,
            expect: None,
        },
    };

    // Below the D-224 dust floor (50 MINE).
    refuse_perp_tx(&mut c, u(1), open_call(0, 5), Refusal::PerpTerms);
    refuse_perp_tx(&mut c, u(1), open_call(49 * MINE, 5), Refusal::PerpTerms);
    // Leverage zero and leverage past the D-224 admitted bound (5x).
    for leverage in [0u32, 6] {
        refuse_perp_tx(
            &mut c,
            u(1),
            open_call(50 * MINE, leverage),
            Refusal::PerpTerms,
        );
    }
    // Margin past the per-position cap (5k MINE).
    refuse_perp_tx(&mut c, u(1), open_call(6_000 * MINE, 1), Refusal::PerpTerms);
    // Open interest past the market budget (100k MINE of notional): four 25k-notional shorts
    // fill it exactly, the fifth refuses.
    for n in 1..=5u8 {
        rich(&mut c, u(n), 20_000 * MINE);
    }
    for n in 1..=4u8 {
        open(&mut c, u(n), PERP, FillSide::Short, 5_000 * MINE, 5);
    }
    refuse_perp_tx(&mut c, u(5), open_call(5_000 * MINE, 5), Refusal::PerpTerms);

    // The market's own worst budget: `max_liability` on PERP2 is 40k MINE of `worst`. Four
    // 5k×5x longs each carry the 10k cap (`min(40% × 25k, 10k)`), and the fifth refuses.
    for n in 6..=9u8 {
        rich(&mut c, u(n), 10_000 * MINE);
        open(&mut c, u(n), PERP2, FillSide::Long, 5_000 * MINE, 5);
    }
    rich(&mut c, u(10), 10_000 * MINE);
    refuse_perp_tx(
        &mut c,
        u(10),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP2,
                side: FillSide::Long,
                margin: 5_000 * MINE,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::PerpTerms,
    );
}

#[test]
fn liquidation_order_is_worst_first_and_bounded() {
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 1),
            fx::plain_rules(),
        )],
    );
    for n in 1..=3 {
        rich(&mut c, u(n), 2_000_000 * MINE);
    }
    // Three shorts at leverages 5, 4, 3: boundaries rise as leverage falls — the
    // highest-leverage (lowest boundary) is worst-first for shorts.
    let hi = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let mid = open(&mut c, u(2), PERP, FillSide::Short, 1_000 * MINE, 4);
    let lo = open(&mut c, u(3), PERP, FillSide::Short, 1_000 * MINE, 3);
    let (b_hi, b_mid, b_lo) = (
        pos(&c, hi).boundary,
        pos(&c, mid).boundary,
        pos(&c, lo).boundary,
    );
    assert!(
        b_hi < b_mid && b_mid < b_lo,
        "boundaries must be distinct: {b_hi} {b_mid} {b_lo}"
    );

    // One trade + day roll gaps the banded mark through all three boundaries; the clock
    // settles at most one a block, worst first.
    jump(&mut c, u(1), Side::Buy, 1_000_000 * MINE);

    // Head 1 (the day roll): the lowest boundary settles; the other two are flagged.
    let fx1 = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark >= b_lo,
        "the mark must cross every boundary: {mark} vs {b_lo}"
    );
    let settled1 = perp_settled(&fx1);
    assert_eq!(settled1.len(), 1);
    assert_eq!(
        settled1[0].0, hi,
        "worst-first: the 5x short liquidates first"
    );
    assert_eq!(settled1[0].1, mark);
    assert!(pos(&c, mid).settling && pos(&c, lo).settling);
    assert_eq!(mkt(&c, PERP).starved, 1);

    // Head 2: the next boundary settles; the last stays flagged.
    let fx2 = c.block(vec![]);
    let mark2 = live_mark(&c, PERP);
    let settled2 = perp_settled(&fx2);
    assert_eq!(settled2.len(), 1);
    assert_eq!(settled2[0].0, mid);
    assert_eq!(settled2[0].1, mark2);
    assert!(pos(&c, lo).settling);
    assert_eq!(mkt(&c, PERP).starved, 2);

    // Head 3: the last one drains; the queue is empty and `starved` resets.
    let fx3 = c.block(vec![]);
    let mark3 = live_mark(&c, PERP);
    let settled3 = perp_settled(&fx3);
    assert_eq!(settled3.len(), 1);
    assert_eq!(settled3[0].0, lo);
    assert_eq!(settled3[0].1, mark3);
    assert!(c.s.perp_open.is_empty());
    assert_eq!(mkt(&c, PERP).starved, 0);
}

#[test]
fn a_gap_past_the_boundary_settles_at_the_observed_mark() {
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 10_000 * MINE);
    rich(&mut c, u(2), 4_000_000 * MINE);
    let margin = 1_000 * MINE;
    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, 5);
    let boundary = pos(&c, id).boundary;
    let bal = c.mine_of(u(1));

    // One trade + day roll gaps the banded mark far past the boundary — no gradual path.
    jump(&mut c, u(2), Side::Buy, 3_000_000 * MINE);
    let won_before = pool(&c).won;
    let backing_before = pool(&c).backing;
    let effects = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark > boundary * 2,
        "the gap must be huge: mark {mark} boundary {boundary}"
    );
    let (obligation, exit, returned) = the(&effects, |e| match e {
        Effect::PerpSettled {
            obligation,
            exit,
            returned,
            ..
        } => Some((*obligation, *exit, *returned)),
        _ => None,
    });
    assert_eq!(obligation, id);
    // The settlement prices at the observed mark, not the boundary and not a clamp.
    assert_eq!(exit, mark);
    // The loss is bounded by the position's own locked margin: `returned` floors at zero and
    // the forfeited margin books as the pool's revenue — nothing else is debited.
    assert_eq!(returned, 0);
    let p = pool(&c);
    assert_eq!(p.won, won_before + margin);
    assert_eq!(p.backing, backing_before + margin);
    assert_eq!(p.escrow_open, 0);
    assert_eq!(
        c.mine_of(u(1)),
        bal,
        "the whole margin was lost at open; nothing more"
    );
    // The position and its index row are gone.
    assert!(c.s.perp_positions.get(&(B, id)).is_none());
    assert!(c.s.perp_open.is_empty());
}

#[test]
fn a_stale_mark_stops_new_opens_and_follows_the_declared_policy() {
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[
            (
                PERP,
                fx::ndf_windowed(StaleLiqPolicy::SuspendLiquidation, 1),
                fx::plain_rules(),
            ),
            (
                PERP2,
                fx::ndf_windowed(StaleLiqPolicy::LiquidateAtLastMark, 1),
                fx::plain_rules(),
            ),
        ],
    );
    // The median-7 daily-close mark needs at least one closed day: run a forward day out so
    // samples are fresh.
    c.after(DAY, vec![]);
    c.block(vec![]);
    rich(&mut c, u(1), 2_000_000 * MINE);
    rich(&mut c, u(2), 2_000_000 * MINE);

    // Ten shorts on each listing. Close a fresh day every three pairs (6 blocks <= 8) to keep
    // the median-7 window alive through setup (4 closed days at the baseline price).
    let mut a_ids = Vec::new();
    let mut b_ids = Vec::new();
    for i in 0..10 {
        if i > 0 && i % 3 == 0 {
            c.after(DAY, vec![]);
        }
        a_ids.push(open(&mut c, u(1), PERP, FillSide::Short, 500 * MINE, 5));
        b_ids.push(open(&mut c, u(2), PERP2, FillSide::Short, 500 * MINE, 5));
    }

    // One rally gaps the pool price far past every 5x short boundary; close days until the
    // median-7 mark crosses and fires the first liquidation head (1 settled, 9 flagged).
    jump(&mut c, u(1), Side::Buy, 1_500_000 * MINE);
    for _ in 0..7 {
        c.after(DAY, vec![]);
        if mkt(&c, PERP).positions < 10 {
            break;
        }
    }
    assert_eq!(
        mkt(&c, PERP).positions,
        9,
        "first liquidation head settled 1 and flagged 9"
    );
    assert_eq!(mkt(&c, PERP2).positions, 9);

    // Eight more fresh-mark heads drain eight positions a market; on the ninth every sample
    // is older than `max_obs_age_blocks` (8) — the mark is absent and the listings degrade
    // with exactly one flagged survivor each.
    let mut stale_exits = Vec::new();
    for _ in 0..9 {
        let fx_block = c.block(vec![]);
        stale_exits.extend(perp_settled(&fx_block));
    }
    assert_eq!(mkt(&c, PERP).state, ListingState::Degraded);
    assert_eq!(mkt(&c, PERP2).state, ListingState::Degraded);
    let a_survivor = *a_ids.last().expect("a flagged survivor");
    let b_survivor = *b_ids.last().expect("a flagged survivor");
    assert!(c.s.perp_positions.get(&(B, a_survivor)).is_some());
    assert!(
        c.s.perp_positions.get(&(B, b_survivor)).is_none(),
        "LiquidateAtLastMark settled its survivor at the frozen mark during the stale heads"
    );

    // New opens refuse on both — no improvised mark anywhere.
    for market in [PERP, PERP2] {
        refuse_perp_tx(
            &mut c,
            u(1),
            TxBody::Perp {
                call: PerpUserCall::Open {
                    market,
                    side: FillSide::Short,
                    margin: 100 * MINE,
                    leverage: 5,
                    expect: None,
                },
            },
            Refusal::PerpShut,
        );
    }
    // SuspendLiquidation: the surviving flagged position cannot be closed at anything — the
    // verb refuses and the clock leaves it alone all through the stale heads.
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: a_survivor,
                expect: None,
            },
        },
        Refusal::PerpShut,
    );
    c.block(vec![]);
    assert!(
        c.s.perp_positions.get(&(B, a_survivor)).is_some(),
        "suspended: the flagged position waits for a real mark"
    );
    assert_eq!(
        mkt(&c, PERP).starved,
        0,
        "no liquidation work ran while suspended"
    );

    // LiquidateAtLastMark's survivor paid the frozen mark's own price — the `last_mark` the
    // stale heads froze, unadjusted, nothing improvised.
    let last_b = mkt(&c, PERP2).last_mark.expect("the frozen mark");
    let b_exit = stale_exits
        .iter()
        .find(|(obligation, _, _)| *obligation == b_survivor)
        .map(|(_, exit, _)| *exit);
    assert_eq!(b_exit, Some(last_b.price));

    // When a fresh close lands the mark returns; the suspended survivor settles at that real
    // mark on the spot — never at anything improvised while it was absent.
    let fx = c.after(DAY, vec![]);
    let exit = perp_settled(&fx)
        .iter()
        .find(|(obligation, _, _)| *obligation == a_survivor)
        .map(|(_, exit, _)| *exit);
    let fresh = mkt(&c, PERP).last_mark.expect("the mark returned").price;
    assert_eq!(
        exit,
        Some(fresh),
        "the suspended position settled at the next real mark"
    );
    assert!(c.s.perp_positions.get(&(B, a_survivor)).is_none());
    let _ = a_ids;
}

#[test]
fn expiry_settles_at_the_settled_price_only() {
    let mut c = chain(fx::staged(40));
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::plain_rules(),
        )],
    );
    rich(&mut c, u(1), 10_000 * MINE);
    rich(&mut c, u(2), 500_000 * MINE);
    let a = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let b = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    assert_eq!(pos(&c, a).contract, c.s.forward.contract);

    // The contract's expiry day; a live-mark probe rides the same block — a big buy that
    // moves contract 2's price but cannot touch contract 1's fixing (R1).
    let expiry_day = c.s.forward.opened_day + c.s.params.forward.life_days;
    let at = (c.s.params.genesis_ms + expiry_day * c.s.params.forward.day_ms).max(c.s.time_ms);
    let bound = pos(&c, a).contract;
    let mut twin = c.clone();
    let inputs = BlockInputs {
        height: c.s.height + 1,
        time_ms: at,
        beacon: None,
        seed: [0; 32],
        items: vec![c.tx(u(2), fx::fwd(Side::Buy, 100_000 * MINE))],
    };
    let fx_probe = c.apply(&inputs);
    let fx_clean = twin.at(at, None, vec![]);

    // Contract `bound` settled and its successor listed in the head; both positions drained at
    // the kernel's fixing — the `FwdSettled` price, never a live mark. (The `Settled` record
    // itself is consumed once the forward owes nobody, so the effect is the authority here.)
    let fixing = the(&fx_probe, |e| match e {
        Effect::FwdSettled {
            contract, price, ..
        } => (*contract == bound).then_some(*price),
        _ => None,
    });
    let exits: Vec<Amount> = perp_settled(&fx_probe).iter().map(|(_, e, _)| *e).collect();
    assert_eq!(
        exits.len(),
        2,
        "both bound positions drained in the settling head"
    );
    for exit in &exits {
        assert_eq!(*exit, fixing, "expiry pays the settled price only");
    }
    // The probe moved the live contract's price but not one payout: the clean replay's
    // `PerpSettled` exits are identical.
    let exits_clean: Vec<Amount> = perp_settled(&fx_clean).iter().map(|(_, e, _)| *e).collect();
    assert_eq!(
        exits, exits_clean,
        "a live-mark probe cannot move a payout (R1)"
    );
    // The obligations, positions and index rows are gone; no leaf survives its contract.
    for id in [a, b] {
        assert!(c.s.biz_obligations.get(&(B, id)).is_none());
        assert!(c.s.perp_positions.get(&(B, id)).is_none());
    }
    assert!(c.s.perp_open.is_empty());
    // `live_contract` rolls to the successor on a later head — only while nothing is bound.
    c.block(vec![]);
    assert_eq!(mkt(&c, PERP).live_contract, c.s.forward.contract);
}

#[test]
fn queued_winnings_keep_priority_over_later_wins() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=4 {
        rich(&mut c, u(n), 1_500_000 * MINE);
    }
    // Two winners and one big loser, all shorts at leverage 5 (boundary ≈ +15%): a modest
    // rally loses the big one without touching anyone's liquidation boundary.
    let w1 = open(&mut c, u(1), PERP, FillSide::Short, 5_000 * MINE, 5);
    let w2 = open(&mut c, u(2), PERP, FillSide::Short, 5_000 * MINE, 5);
    let l = open(&mut c, u(3), PERP, FillSide::Short, 5_000 * MINE, 5);

    // Rally: the big loser forfeits part of its margin — the period's earnings.
    jump(&mut c, u(4), Side::Buy, 35_000 * MINE);
    roll_day(&mut c);
    let mark_up = live_mark(&c, PERP);
    assert!(mark_up < pos(&c, w1).boundary && mark_up < pos(&c, l).boundary);
    let e_l = c.ok(vec![close_tx(&c, u(3), l)]);
    let returned_l = the(&e_l, |e| match e {
        Effect::PoolSettled { returned, .. } => Some(*returned),
        _ => None,
    });
    let forfeited = 5_000 * MINE - returned_l;
    assert!(forfeited > 0);
    assert_eq!(pool(&c).period_won, forfeited);

    // Crash: the two winners go deep in the money. Roll a day so `BandedLive` tracks the
    // crash, then stand the pool's backing down to 8k MINE (as `rules_biz`'s fifo test does).
    jump(&mut c, u(4), Side::Sell, 800_000 * MINE);
    roll_day(&mut c);
    roll_day(&mut c);
    {
        let p = c.s.biz_pools.get_mut(&B).unwrap();
        let cut = p.backing - 8_000 * MINE;
        p.backing -= cut;
        p.allocation -= cut;
        c.s.accounts.get_mut(&treasury()).unwrap().mine += cut;
    }
    assert_eq!(pool(&c).backing, 8_000 * MINE);

    // First winner: pays what backing stands, queues the rest.
    let e1 = c.ok(vec![close_tx(&c, u(1), w1)]);
    let q1 = the(&e1, |e| match e {
        Effect::PoolSettled { queued, .. } => Some(*queued),
        _ => None,
    });
    assert!(q1.is_some(), "the first winner must queue");
    assert_eq!(pool(&c).backing, 0);
    assert!(pool(&c).queue_debt > 0);

    // Second winner: the queue stands, so its whole win joins the tail — nothing is paid
    // ahead of the older debt.
    let e2 = c.ok(vec![close_tx(&c, u(2), w2)]);
    let q2 = the(&e2, |e| match e {
        Effect::PoolSettled { queued, .. } => Some(*queued),
        _ => None,
    });
    assert!(q2.is_some());
    assert_eq!(
        pool(&c).backing,
        0,
        "backing stays 0 while debt stands (C6)"
    );

    // The queue is FIFO: the head entry is w1's remainder, w2's behind it.
    let p = pool(&c);
    let head = p.queue_head;
    let first = c.s.biz_queue.get(&(B, head)).expect("the head entry");
    assert_eq!(first.account, u(1));
    assert!(first.obligation == w1 || first.obligation == w2);

    // New money drains oldest-first, partial head allowed.
    rich(&mut c, u(9), 10_000 * MINE);
    let debt = pool(&c).queue_debt;
    let effects = c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 2_000 * MINE,
        },
    );
    let paid: Vec<(AccountId, Amount)> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::PoolQueuePaid {
                account, amount, ..
            } => Some((*account, *amount)),
            _ => None,
        })
        .collect();
    assert!(!paid.is_empty());
    assert_eq!(paid[0].0, u(1), "the oldest entry is paid first");
    assert_eq!(
        paid.iter().map(|(_, a)| *a).sum::<Amount>(),
        (2_000 * MINE).min(debt)
    );
    let p = pool(&c);
    assert!(p.backing == 0 || p.queue_debt == 0);

    // While the queue stands, a manual close shares nothing to holders.
    let period = p.closed;
    let effects = c.ok(vec![fx::pool_admin(B, PoolAdmin::Close { period })]);
    if let Some(shared) = effects.iter().find_map(|e| match e {
        Effect::PoolClosed { shared, .. } => Some(*shared),
        _ => None,
    }) {
        assert_eq!(
            shared, 0,
            "no holder share is paid while the queue is nonempty"
        );
    }
}

#[test]
fn fee_legs_route_exactly() {
    let payee = PayeeRef {
        kind: 0,
        id: [9; 32],
    };
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::rules(10, 20, Some(payee)),
        )],
    );
    rich(&mut c, u(1), 10_000 * MINE);
    rich(&mut c, u(2), 500_000 * MINE);
    let margin = 1_000 * MINE;
    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, 5);

    // A losing close below the liquidation boundary: the margin forfeits, so the fee legs
    // draw the escrow first.
    jump(&mut c, u(2), Side::Buy, 8_000 * MINE);
    let mark = live_mark(&c, PERP);
    assert!(mark < pos(&c, id).boundary);
    let before = pool(&c).clone();
    let effects = c.ok(vec![close_tx(&c, u(1), id)]);
    let (returned, fees_total) = the(&effects, |e| match e {
        Effect::PoolSettled { returned, fees, .. } => Some((*returned, *fees)),
        _ => None,
    });
    // `payee_bps` = 20 bps of locked = 2 MINE to the payee; `vault_bps` = 10 bps = 1 MINE to
    // the vault — each capped by the room the envelope leaves.
    let leg_payee = margin / 10_000 * 20 + (margin % 10_000 * 20) / 10_000;
    let leg_vault = margin / 10_000 * 10 + (margin % 10_000 * 10) / 10_000;
    assert_eq!(fees_total, leg_payee + leg_vault);
    assert!(
        returned < margin,
        "the close must forfeit margin for the escrow legs"
    );
    let forfeited = margin - returned;
    let p = pool(&c);
    // The payee leg lands in the payables ledger by its `PayeeRef`, funded from escrow here.
    assert_eq!(
        c.s.biz_payables.get(&(B, payee)).copied().unwrap_or(0),
        leg_payee
    );
    assert_eq!(p.payables_unpaid, before.payables_unpaid + leg_payee);
    assert_eq!(p.payables_in, before.payables_in + leg_payee);
    // Revenue books the forfeited margin net of the legs, plus the vault leg's escrow part:
    // `forfeited − leg_payee − leg_vault + leg_vault = forfeited − leg_payee`.
    assert_eq!(p.won, before.won + forfeited - leg_payee);
    assert_eq!(p.backing, before.backing + forfeited - leg_payee);
    // `returned + Σfees ≤ locked + worst` held — the kernel enforced it; the receipt binds.
    assert!(c.s.biz_receipts.contains_key(&ReceiptKey {
        business: B,
        product: PERP,
        activity: id,
    }));
    assert_c1(&c);
}

#[test]
fn two_listings_are_isolated() {
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[
            (
                PERP,
                fx::ndf(StaleLiqPolicy::SuspendLiquidation, 1),
                fx::plain_rules(),
            ),
            (
                PERP2,
                fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
                fx::plain_rules(),
            ),
        ],
    );
    for n in 1..=3 {
        rich(&mut c, u(n), 500_000 * MINE);
    }
    // PERP: 5x short (boundary ≈ +15%). PERP2: 2x short (boundary ≈ +45%).
    let a = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let b = open(&mut c, u(2), PERP2, FillSide::Short, 1_000 * MINE, 2);
    let (b_a, b_b) = (pos(&c, a).boundary, pos(&c, b).boundary);
    assert!(b_a < b_b);

    // Rally between the two boundaries: PERP liquidates on the day roll, PERP2 does not.
    jump(&mut c, u(3), Side::Buy, 200_000 * MINE);
    let mkt_b_before = mkt(&c, PERP2);
    let exp_b_before = c.s.biz_exposure.get(&(B, PERP2)).copied().unwrap_or(0);

    roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark >= b_a && mark < b_b,
        "the mark must split the two boundaries: {mark} ({b_a}..{b_b})"
    );
    assert!(
        c.s.perp_positions.get(&(B, a)).is_none(),
        "PERP's position liquidated"
    );
    // PERP2 felt nothing: aggregates, starved, exposure and the position leaf all stand.
    let mkt_b_after = mkt(&c, PERP2);
    assert_eq!(mkt_b_after.oi_short, mkt_b_before.oi_short);
    assert_eq!(mkt_b_after.oi_long, mkt_b_before.oi_long);
    assert_eq!(mkt_b_after.worst_sum, mkt_b_before.worst_sum);
    assert_eq!(mkt_b_after.positions, mkt_b_before.positions);
    assert_eq!(mkt_b_after.starved, mkt_b_before.starved);
    assert_eq!(mkt_b_after.state, mkt_b_before.state);
    assert_eq!(
        c.s.biz_exposure.get(&(B, PERP2)).copied().unwrap_or(0),
        exp_b_before
    );
    assert!(c.s.perp_positions.get(&(B, b)).is_some());
    assert!(!pos(&c, b).settling, "PERP2's position was never flagged");
    // And PERP's own exposure fell to zero.
    assert_eq!(mkt(&c, PERP).positions, 0);
    assert_eq!(mkt(&c, PERP).worst_sum, 0);
}

#[test]
fn receipts_bind_terms_through_the_pool() {
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 10_000 * MINE);
    rich(&mut c, u(2), 300_000 * MINE);
    let margin = 1_000 * MINE;
    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, 5);
    let version = ob(&c, id).policy_version;

    // A small dip so `returned` is exact.
    jump(&mut c, u(2), Side::Sell, 100_000 * MINE);
    roll_day(&mut c);
    let effects = c.ok(vec![close_tx(&c, u(1), id)]);
    let returned = the(&effects, |e| match e {
        Effect::PoolSettled { returned, .. } => Some(*returned),
        _ => None,
    });

    // The receipt binds `(business, product, activity)`, the policy version frozen at accept,
    // the ObligationNet kind and the gross return.
    let key = ReceiptKey {
        business: B,
        product: PERP,
        activity: id,
    };
    let r =
        *c.s.biz_receipts
            .get(&key)
            .expect("the settle wrote its receipt");
    assert_eq!(r.key, key);
    assert_eq!(r.policy_version, version);
    assert_eq!(r.kind, RevenueSource::ObligationNet { product: PERP });
    assert_eq!(r.amount, returned);
    assert_eq!(r.account, Some(u(1)));
    assert_eq!(r.asset, Asset::Mine);

    // The obligation is terminal: settling it again refuses.
    refuse_perp_item(
        &mut c,
        Item::Table(TableInput::Pool {
            business: B,
            call: PoolCall::SettleActivity {
                obligation: id,
                returned,
                fees: vec![],
                rake: None,
            },
        }),
        Refusal::ObligationSettled,
    );
    // A conflicting receipt on the same key refuses; an identical re-presentation is
    // idempotent.
    let mut conflict = r;
    conflict.amount = returned + 1;
    refuse_perp_item(
        &mut c,
        Item::Table(TableInput::Pool {
            business: B,
            call: PoolCall::RecordRevenue { receipt: conflict },
        }),
        Refusal::ConflictingReceipt,
    );
    c.ok(vec![Item::Table(TableInput::Pool {
        business: B,
        call: PoolCall::RecordRevenue { receipt: r },
    })]);

    // Amend the manifest forward: a receipt pinned to the superseded version still resolves
    // under `keep_versions`.
    let mut m2 = fx::pool_manifest(B, u(9));
    m2.policy_version = 2;
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Amend {
            manifest: m2,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
    assert_eq!(pool(&c).manifest.policy_version, 2);
    let old = Receipt {
        key: ReceiptKey {
            business: B,
            product: PERP,
            activity: 777,
        },
        policy_version: version,
        account: Some(u(1)),
        height: 0,
        item: 0,
        amount: MINE,
        asset: Asset::Mine,
        kind: RevenueSource::ObligationNet { product: PERP },
    };
    let effects = c.ok(vec![Item::Table(TableInput::Pool {
        business: B,
        call: PoolCall::RecordRevenue { receipt: old },
    })]);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::PoolRevenue { .. })));
}

#[test]
fn a_reduce_keeps_entry_and_releases_only_the_closed_part() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=3 {
        rich(&mut c, u(n), 50_000 * MINE);
    }
    let margin = 1_000 * MINE;
    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, 3);
    let (entry, contract, side) = {
        let p = pos(&c, id);
        (p.entry, p.contract, p.side)
    };
    let issued_before = pool(&c).issued;

    // Lift the mark a little: the short is under, so the closed fraction realises a loss —
    // but not enough to sink the kept leg.
    jump(&mut c, u(2), Side::Buy, 20_000 * MINE);

    // Reduce from 3,000 notional / 1,000 margin to 2,000 notional / 400 margin: leverage 5,
    // a new boundary at buffer_bps = 500.
    let keep_margin = 400 * MINE;
    let keep_notional = 2_000 * MINE;
    c.ok(vec![fx::perp_tx(
        &c,
        u(1),
        PerpUserCall::Reduce {
            obligation: id,
            keep_margin,
            keep_notional,
        },
    )]);

    // The old obligation settled at the realised loss on the closed slice only; the new one
    // keeps `entry`, `contract` and `side` — never repriced.
    let new_id = obligations_of(&c, u(1))
        .into_iter()
        .find(|n| *n != id)
        .expect("the re-accepted obligation");
    let p = pos(&c, new_id);
    assert_eq!(p.entry, entry);
    assert_eq!(p.contract, contract);
    assert_eq!(p.side, side);
    assert_eq!(p.notional, keep_notional);
    assert_eq!(p.leverage, 5);
    assert_eq!(
        p.boundary,
        boundary_local(entry, side, 5, 500),
        "the boundary recomputes at the kept leverage"
    );

    // Only the closed part's realised loss issued units (SettledLoss): the intermediate
    // settle's forfeited margin is `locked − returned`, nothing more.
    let issued_delta = pool(&c).issued - issued_before;
    let ob_new = ob(&c, new_id);
    assert_eq!(ob_new.locked, keep_margin);
    assert!(
        issued_delta > 0 && issued_delta < margin,
        "issuance tracks the realised loss only: {issued_delta} vs {margin}"
    );
    // The kept leg's aggregates: one position, the kept notional, the kept worst.
    let m = mkt(&c, PERP);
    assert_eq!(m.oi_short, keep_notional);
    assert_eq!(m.positions, 1);
    assert_eq!(m.worst_sum, ob_new.worst);

    // Atomic refusal: keeping more margin than the pair can fund refuses before anything
    // moves — `returned < keep_margin` is `PerpTerms`.
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Reduce {
                obligation: new_id,
                keep_margin: margin,
                keep_notional: 1_000 * MINE,
            },
        },
        Refusal::PerpTerms,
    );
    assert!(c.s.perp_positions.contains_key(&(B, new_id)));
}

#[test]
fn increase_is_disabled_by_d224_at_admission_and_runtime() {
    let mut c = up();
    propose_qualify(&mut c, B, u(9));
    let mut bad_rules = fx::plain_rules();
    bad_rules.allow_increase = true;
    refuse_perp_item(
        &mut c,
        admit_item(
            B,
            PERP,
            &fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            &bad_rules,
        ),
        Refusal::PoolAdmission,
    );
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 50_000 * MINE);
    let id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 3);
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Increase {
                obligation: id,
                add_margin: 0,
                add_notional: 1_000 * MINE,
            },
        },
        Refusal::PerpShut,
    );
    assert!(c.s.perp_positions.contains_key(&(B, id)));
}

#[test]
fn admission_stop_on_starved_queue() {
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 1),
            fx::plain_rules(),
        )],
    );
    for n in 1..=28u8 {
        rich(&mut c, u(n), 2_000_000 * MINE);
    }
    let mut ids = Vec::new();
    for n in 1..=28u8 {
        ids.push(open(&mut c, u(n), PERP, FillSide::Short, 200 * MINE, 5));
    }
    // One trade + day roll gaps the banded mark through every boundary: one liquidation a
    // block, 27 heads of undone work — `starved` reaches the D-224 trigger of 25 on head 25.
    jump(&mut c, u(1), Side::Buy, 1_000_000 * MINE);
    roll_day(&mut c);

    let mut saw_stop = false;
    for _ in 0..32 {
        c.block(vec![]);
        let m = mkt(&c, PERP);
        if m.admission_stopped && !saw_stop {
            saw_stop = true;
            assert_eq!(
                m.state,
                ListingState::Degraded,
                "the latch degrades the listing"
            );
            // Opens refuse while the drains continue.
            let item = c.tx(
                u(1),
                TxBody::Perp {
                    call: PerpUserCall::Open {
                        market: PERP,
                        side: FillSide::Short,
                        margin: 100 * MINE,
                        leverage: 5,
                        expect: None,
                    },
                },
            );
            let fx = c.block(vec![item]);
            assert!(fx.iter().any(|e| matches!(
                e,
                Effect::Refused {
                    item: 0,
                    why: Refusal::PerpShut
                }
            )));
        }
    }
    assert!(saw_stop, "starved work never reached the 25-head trigger");
    // The drains ran to completion regardless of the latch.
    for id in &ids {
        assert!(c.s.perp_positions.get(&(B, *id)).is_none());
    }
    // D-224 (P11 amended): once drained (undone == 0 and no settling backlog), the stop latch
    // clears automatically without requiring Team Readmit.
    assert!(!mkt(&c, PERP).admission_stopped);
    assert_eq!(mkt(&c, PERP).state, ListingState::Active);
    open(&mut c, u(1), PERP, FillSide::Short, 100 * MINE, 5);
}

#[test]
fn no_position_survives_its_contract() {
    let mut c = chain(fx::staged(40));
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 2),
            fx::plain_rules(),
        )],
    );
    for n in 1..=3 {
        rich(&mut c, u(n), 20_000 * MINE);
    }
    let bound = c.s.forward.contract;
    let a = open(&mut c, u(1), PERP, FillSide::Short, 500 * MINE, 5);
    let b = open(&mut c, u(2), PERP, FillSide::Short, 500 * MINE, 5);
    let d = open(&mut c, u(3), PERP, FillSide::Short, 500 * MINE, 5);

    // Drive to the contract's expiry: it settles, the successor lists, and the bound
    // contract's prefix drains at the fixing — two a block, so two heads for three.
    let expiry_day = c.s.forward.opened_day + c.s.params.forward.life_days;
    let at = (c.s.params.genesis_ms + expiry_day * c.s.params.forward.day_ms).max(c.s.time_ms);
    let fx_expiry = c.at(at, None, vec![]);
    assert!(
        fx_expiry.iter().any(|e| matches!(
            e,
            Effect::FwdSettled { contract, .. } if *contract == bound
        )),
        "the bound contract settled"
    );

    let remaining = |c: &Chain| {
        c.s.perp_positions
            .iter()
            .filter(|((_, _), p)| p.contract == bound)
            .count()
    };
    assert!(remaining(&c) > 0);
    // While any bound position remains, opens refuse: `live_contract` has not rolled. Soft
    // check: the same head's clock still has drain work of its own.
    let item = c.tx(
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Short,
                margin: 100 * MINE,
                leverage: 5,
                expect: None,
            },
        },
    );
    let fx = c.block(vec![item]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            item: 0,
            why: Refusal::PerpShut
        }
    )));
    // The prefix empties within ceil(n / max_liquidations_per_block) heads.
    for _ in 0..4 {
        if remaining(&c) == 0 {
            break;
        }
        c.block(vec![]);
    }
    assert_eq!(
        remaining(&c),
        0,
        "every bound position drained at the fixing"
    );
    // No index row names the dead contract.
    assert!(!c
        .s
        .perp_open
        .keys()
        .any(|(_, contract, ..)| *contract == bound));
    // The pointer rolls only now, onto the underlier's live contract.
    c.block(vec![]);
    assert_eq!(mkt(&c, PERP).live_contract, c.s.forward.contract);
    assert_ne!(mkt(&c, PERP).live_contract, bound);
    // New positions bind the live contract — never the dead one.
    rich(&mut c, u(1), 500 * MINE);
    let e = open(&mut c, u(1), PERP, FillSide::Short, 100 * MINE, 5);
    assert_eq!(pos(&c, e).contract, c.s.forward.contract);
    let _ = (a, b, d);
}

#[test]
fn refusal_atomicity() {
    let mut c = fixture(500_000 * MINE);
    // A plain product for the pool-level atomicity checks.
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: PLAIN,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0; 32],
                attribution: AttributionFormat::Settlement,
            },
        },
    )]);
    rich(&mut c, u(1), 10_000 * MINE);
    let locked = 100 * MINE;
    let worst = 400 * MINE;
    let pid = c.s.biz_pools.get(&B).unwrap().next_obligation;
    c.ok(vec![fx::plain_accept(B, u(1), locked, worst)]);

    // `returned + Σfees > locked + worst` refuses `SplitDoesNotAddUp` before any leaf moves —
    // the whole state is byte-identical but the height.
    refuse_perp_item(
        &mut c,
        Item::Table(TableInput::Pool {
            business: B,
            call: PoolCall::SettleActivity {
                obligation: pid,
                returned: locked + worst + 1,
                fees: vec![],
                rake: None,
            },
        }),
        Refusal::SplitDoesNotAddUp,
    );
    // Fees on a product the manifest never declared `ObligationFees` for refuse `NotAllowed`.
    refuse_perp_item(
        &mut c,
        Item::Table(TableInput::Pool {
            business: B,
            call: PoolCall::SettleActivity {
                obligation: pid,
                returned: locked,
                fees: vec![FeeLeg {
                    payee: None,
                    amount: MINE,
                }],
                rake: None,
            },
        }),
        Refusal::NotAllowed,
    );

    // A PERP open below the margin floor refuses `PerpTerms` atomically.
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Short,
                margin: 0,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::PerpTerms,
    );

    // An open position, then an amendment that moves the pool's issuance basis: the listing's
    // declared P1 selection no longer matches the live rule, so new exposure refuses
    // `PerpShut` — but the already accepted obligation still terminates on the pool's own
    // terms. The live declaration gates admission, never an exit.
    let id = open(&mut c, u(1), PERP, FillSide::Short, 100 * MINE, 5);
    let mut m2 = fx::pool_manifest(B, u(9));
    m2.policy_version = 2;
    m2.issuance_rule.basis = IssuanceBasis::ExpectedCost;
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Amend {
            manifest: m2,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Short,
                margin: 100 * MINE,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::PerpShut,
    );
    let effects = c.ok(vec![close_tx(&c, u(1), id)]);
    assert!(
        perp_settled(&effects).iter().any(|(o, ..)| *o == id),
        "the accepted position closed under the amended rule"
    );
    // The product leaf, the pool obligation and the index row are gone together.
    assert!(c.s.perp_positions.get(&(B, id)).is_none());
    assert!(c.s.biz_obligations.get(&(B, id)).is_none());
    assert!(c.s.perp_open.is_empty());
    assert_c1(&c);
}

#[test]
fn the_underlier_is_never_touched() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=3 {
        rich(&mut c, u(n), 50_000 * MINE);
    }
    let a = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    // Restructure it via Reduce before the snapshot (Increase is disabled under D-224).
    c.ok(vec![fx::perp_tx(
        &c,
        u(1),
        PerpUserCall::Reduce {
            obligation: a,
            keep_margin: 800 * MINE,
            keep_notional: 4_000 * MINE,
        },
    )]);
    let kept = obligations_of(&c, u(1))
        .into_iter()
        .find(|n| *n != a)
        .expect("the kept leg");

    // Snapshot every leaf the product must never write: the forward and its records, the
    // house's books, stakes, the Ember pool and bank, and the rewards — field by field.
    let snap = |c: &Chain| {
        (
            c.s.forward.clone(),
            c.s.positions.clone(),
            c.s.settled.clone(),
            c.s.rewards,
            c.s.stakes.clone(),
            c.s.pool,
            c.s.bank,
            c.s.incentives,
            c.s.revenue.clone(),
            c.s.house,
            c.s.house_rounds.clone(),
            c.s.house_shared.clone(),
            c.s.house_queue.clone(),
            c.s.house_tables.clone(),
            c.s.house_edge.clone(),
            c.s.house_pending.clone(),
            c.s.house_closes.clone(),
            c.s.house_pools.clone(),
            c.s.house_days.clone(),
            c.s.hearth,
        )
    };
    let before = snap(&c);

    // PERP verbs and empty clock blocks: open, close, and the liquidation/expiry clocks'
    // own work — none of it may touch the underlier's leaves.
    open(&mut c, u(2), PERP, FillSide::Short, 500 * MINE, 5);
    c.block(vec![]);
    c.block(vec![]);
    c.ok(vec![close_tx(&c, u(1), kept)]);
    c.block(vec![]);

    let after = snap(&c);
    let (
        f0,
        p0,
        s0,
        r0,
        st0,
        pool0,
        bank0,
        i0,
        rev0,
        h0,
        hr0,
        hs0,
        hq0,
        ht0,
        he0,
        hp0,
        hc0,
        hpool0,
        hd0,
        hearth0,
    ) = before;
    let (
        f1,
        p1,
        s1,
        r1,
        st1,
        pool1,
        bank1,
        i1,
        rev1,
        h1,
        hr1,
        hs1,
        hq1,
        ht1,
        he1,
        hp1,
        hc1,
        hpool1,
        hd1,
        hearth1,
    ) = after;
    assert_eq!(f0, f1, "the forward leaf moved");
    assert_eq!(p0, p1, "forward positions moved");
    assert_eq!(s0, s1, "settled records moved");
    assert_eq!(r0, r1, "rewards moved");
    assert_eq!(st0, st1, "stakes moved");
    assert_eq!(pool0, pool1, "the Ember pool moved");
    assert_eq!(bank0, bank1, "the bank moved");
    assert_eq!(i0, i1, "incentives moved");
    assert_eq!(rev0, rev1, "revenue moved");
    assert_eq!(h0, h1, "the house bank moved");
    assert_eq!(hr0, hr1, "house rounds moved");
    assert_eq!(hs0, hs1, "house shared rounds moved");
    assert_eq!(hq0, hq1, "the house queue moved");
    assert_eq!(ht0, ht1, "house tables moved");
    assert_eq!(he0, he1, "house edge moved");
    assert_eq!(hp0, hp1, "house pending moved");
    assert_eq!(hc0, hc1, "house closes moved");
    assert_eq!(hpool0, hpool1, "house pools moved");
    assert_eq!(hd0, hd1, "house days moved");
    assert_eq!(hearth0, hearth1, "the hearth moved");
    // And `day_units`/`day_mine` — inside the forward leaf — never saw a PERP fill.
    assert_eq!(f0.day_units, f1.day_units);
    assert_eq!(f0.day_mine, f1.day_mine);
}

#[test]
fn marks_and_fixings_are_deterministic() {
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 10_000 * MINE);
    rich(&mut c, u(2), 10_000 * MINE);
    let id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let _other = open(&mut c, u(2), PERP, FillSide::Short, 1_000 * MINE, 5);

    // The same block sequence on the live chain and a clone: identical marks, fixings, state.
    let mut twin = c.clone();
    let seq: Vec<Vec<Item>> = vec![vec![], vec![close_tx(&c, u(1), id)], vec![], vec![]];
    for items in &seq {
        let a = c.block(items.clone());
        let b = twin.block(items.clone());
        assert_eq!(a, b, "the same inputs must produce the same effects");
        assert!(c.s == twin.s, "the same inputs must produce the same state");
    }
    // The persisted windows recompute the same mark: an empty head leaves the mark's price
    // equal (the `height` field is the head it was published at, which legitimately differs).
    let mark_before = mkt(&c, PERP).last_mark.map(|m| m.price);
    c.block(vec![]);
    assert_eq!(mkt(&c, PERP).last_mark.map(|m| m.price), mark_before);
}

#[test]
fn a_listing_admits_only_through_the_gates() {
    let mut c = up();
    propose_qualify(&mut c, B, u(9));

    // P5/P1: no payout convention and no issuance selection — never admitted.
    let mut no_payout = fx::plain_rules();
    no_payout.payout = None;
    refuse_perp_item(
        &mut c,
        admit_item(
            B,
            PERP,
            &fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            &no_payout,
        ),
        Refusal::PoolAdmission,
    );
    let mut no_issuance = fx::plain_rules();
    no_issuance.issuance = None;
    refuse_perp_item(
        &mut c,
        admit_item(
            B,
            PERP,
            &fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            &no_issuance,
        ),
        Refusal::PoolAdmission,
    );
    // A mismatched issuance selection: the pool's rule is SettledLoss; declaring ExpectedCost
    // refuses.
    let mut wrong = fx::plain_rules();
    wrong.issuance = Some(PerpIssuance {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::ExpectedCost,
    });
    refuse_perp_item(
        &mut c,
        admit_item(
            B,
            PERP,
            &fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            &wrong,
        ),
        Refusal::PoolAdmission,
    );
    // The §8 gates themselves: each failure refuses the same way.
    let mut deep = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    deep.min_depth = Amount::MAX / 2;
    refuse_perp_item(
        &mut c,
        admit_item(B, PERP, &deep, &fx::plain_rules()),
        Refusal::PoolAdmission,
    );
    let mut no_lev = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    no_lev.max_leverage = 0;
    refuse_perp_item(
        &mut c,
        admit_item(B, PERP, &no_lev, &fx::plain_rules()),
        Refusal::PoolAdmission,
    );
    let mut no_cutoff = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    no_cutoff.expiry_admission_cutoff = 0;
    refuse_perp_item(
        &mut c,
        admit_item(B, PERP, &no_cutoff, &fx::plain_rules()),
        Refusal::PoolAdmission,
    );
    let mut bad_budget = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    bad_budget.market_budget = bad_budget.aggregate_budget + 1;
    refuse_perp_item(
        &mut c,
        admit_item(B, PERP, &bad_budget, &fx::plain_rules()),
        Refusal::PoolAdmission,
    );
    let mut gap0 = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    gap0.worst_mark_gap_bps = 9_900;
    refuse_perp_item(
        &mut c,
        admit_item(B, PERP, &gap0, &fx::plain_rules()),
        Refusal::PoolAdmission,
    );

    // The good listing admits; the record carries the measured figures.
    let manifest = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    let effects = c.ok(vec![admit_item(B, PERP, &manifest, &fx::plain_rules())]);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::PerpAdmitted { .. })));
    let m = mkt(&c, PERP);
    let spec = UnderlierSpec::ndf(&manifest, &c.s);
    assert_eq!(m.record.admitted_leverage, admitted_leverage(&spec));
    assert_eq!(
        m.record.manip_cost_estimate,
        manip_cost_estimate(&spec, &c.s)
    );
    assert_eq!(m.record.min_depth, manifest.min_depth);
    assert_eq!(
        m.record.liquidation_buffer_bps,
        manifest.liquidation_buffer_bps
    );
    assert_eq!(m.record.admitted_contract, c.s.forward.contract);
    assert_eq!(m.state, ListingState::Active);

    // Fund and activate; then the product's `open` flag gates new obligations — closing the
    // product refuses opens even though the listing leaf still says Active.
    rich(&mut c, u(9), 500_000 * MINE);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 500_000 * MINE,
        },
    );
    c.ok(vec![fx::pool_admin(B, PoolAdmin::Activate)]);
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::RetireProduct { product: PERP },
    )]);
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Short,
                margin: 100 * MINE,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::NoSuchProduct,
    );
}

#[test]
fn issuance_never_double_counts_a_restructure() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=3 {
        rich(&mut c, u(n), 50_000 * MINE);
    }
    let margin = 1_000 * MINE;
    let id = open(&mut c, u(1), PERP, FillSide::Short, margin, 5);

    // A reduce at a loss issues on the realised-loss fraction only: the closed part's loss,
    // never the whole position's.
    jump(&mut c, u(2), Side::Buy, 20_000 * MINE);
    let issued1 = pool(&c).issued;
    c.ok(vec![fx::perp_tx(
        &c,
        u(1),
        PerpUserCall::Reduce {
            obligation: id,
            keep_margin: 600 * MINE,
            keep_notional: 3_000 * MINE,
        },
    )]);
    let issued2 = pool(&c).issued;
    assert!(issued2 > issued1, "the realised loss issues its fraction");
    // The issued amount is the intermediate settle's forfeited margin — bounded well under
    // the whole locked, proving no double count against the kept leg.
    let delta = issued2 - issued1;
    assert!(
        delta < margin,
        "only the closed fraction's loss issued: {delta} vs {margin}"
    );
    // C9 (`issued == eligible + pending`) holds after every verb — `check_block` ran it on
    // each block above.
}

/// Amends the pool's manifest at `c.s.epoch` — lands on the next block's `due` — and returns
/// the manifest after `edit` has run on a fresh copy of the fixture's.
fn amend_pool(c: &mut Chain, edit: impl Fn(&mut PoolManifest)) {
    let mut m2 = fx::pool_manifest(B, u(9));
    m2.policy_version = 2;
    edit(&mut m2);
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Amend {
            manifest: m2,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
}

/// An open attempt on `market`, the way every refusal test phrases it.
fn open_call(market: ProductId, margin: Amount, leverage: u32) -> TxBody {
    TxBody::Perp {
        call: PerpUserCall::Open {
            market,
            side: FillSide::Short,
            margin,
            leverage,
            expect: None,
        },
    }
}

#[test]
fn an_amended_issuance_still_liquidates_at_the_mark() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=2 {
        rich(&mut c, u(n), 500_000 * MINE);
    }
    rich(&mut c, u(3), 2_000_000 * MINE);
    let a = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let b = open(&mut c, u(2), PERP, FillSide::Short, 1_000 * MINE, 4);

    // The pool's issuance basis moves: the listing's declared P1 selection no longer matches
    // the live rule, so new exposure refuses — the accepted positions are not stranded.
    amend_pool(&mut c, |m| {
        m.issuance_rule.basis = IssuanceBasis::ExpectedCost
    });
    refuse_perp_tx(
        &mut c,
        u(1),
        open_call(PERP, 100 * MINE, 5),
        Refusal::PerpShut,
    );

    // The clock's mark work is terminal, not new exposure: the banded mark gaps through both
    // boundaries on the day roll and both accepted positions drain in one head.
    let highest = pos(&c, a).boundary.max(pos(&c, b).boundary);
    jump(&mut c, u(3), Side::Buy, 1_000_000 * MINE);
    let fx = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark >= highest,
        "the mark crosses every boundary: {mark} vs {highest}"
    );
    let settled: Vec<u64> = perp_settled(&fx).iter().map(|(o, ..)| *o).collect();
    assert_eq!(settled.len(), 2, "both accepted positions liquidated");
    assert!(settled.contains(&a) && settled.contains(&b));
    for id in [a, b] {
        assert!(c.s.perp_positions.get(&(B, id)).is_none());
        assert!(c.s.biz_obligations.get(&(B, id)).is_none());
    }
    assert!(c.s.perp_open.is_empty());
    assert_eq!(
        mkt(&c, PERP).starved,
        0,
        "no liquidation work was left undone"
    );
    // New exposure still refuses afterwards — the amendment keeps admission shut.
    refuse_perp_tx(
        &mut c,
        u(1),
        open_call(PERP, 100 * MINE, 5),
        Refusal::PerpShut,
    );
    assert_c1(&c);
}

#[test]
fn an_amended_issuance_still_drains_at_the_fixing() {
    let mut c = chain(fx::staged(40));
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::plain_rules(),
        )],
    );
    rich(&mut c, u(1), 10_000 * MINE);
    let a = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let b = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let bound = pos(&c, a).contract;

    amend_pool(&mut c, |m| {
        m.issuance_rule.basis = IssuanceBasis::ExpectedCost
    });
    refuse_perp_tx(
        &mut c,
        u(1),
        open_call(PERP, 100 * MINE, 5),
        Refusal::PerpShut,
    );

    // Drive to the contract's expiry: it settles, and both bound positions drain at the
    // kernel's fixing — terminal work a prospective amendment cannot strand.
    let expiry_day = c.s.forward.opened_day + c.s.params.forward.life_days;
    let at = (c.s.params.genesis_ms + expiry_day * c.s.params.forward.day_ms).max(c.s.time_ms);
    let fx_expiry = c.at(at, None, vec![]);
    let fixing = the(&fx_expiry, |e| match e {
        Effect::FwdSettled {
            contract, price, ..
        } => (*contract == bound).then_some(*price),
        _ => None,
    });
    let exits = perp_settled(&fx_expiry);
    assert_eq!(
        exits.len(),
        2,
        "both bound positions drained in the settling head"
    );
    for (_, exit, _) in &exits {
        assert_eq!(*exit, fixing, "expiry pays the settled price only");
    }
    for id in [a, b] {
        assert!(c.s.perp_positions.get(&(B, id)).is_none());
        assert!(c.s.biz_obligations.get(&(B, id)).is_none());
    }
    assert_c1(&c);
}

#[test]
fn the_allowance_settles_a_full_head_of_eligible_positions() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=8 {
        rich(&mut c, u(n), 500_000 * MINE);
    }
    rich(&mut c, u(10), 6_000_000 * MINE);
    // Four shorts at leverages 5, 4, 3, 2 — opened worst-first, the order the index yields
    // them (ascending boundary).
    let shorts: Vec<u64> = [5u32, 4, 3, 2]
        .iter()
        .enumerate()
        .map(|(i, lev)| {
            open(
                &mut c,
                u(i as u8 + 1),
                PERP,
                FillSide::Short,
                1_000 * MINE,
                *lev,
            )
        })
        .collect();
    let highest = shorts.iter().map(|id| pos(&c, *id).boundary).max().unwrap();
    // One trade + day roll gaps the banded mark through all four boundaries; the clock settles
    // all four in that head — the whole allowance is spent, none is flagged.
    jump(&mut c, u(10), Side::Buy, 1_500_000 * MINE);
    let fx = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark >= highest,
        "the mark crosses every boundary: {mark} vs {highest}"
    );
    let settled: Vec<u64> = perp_settled(&fx).iter().map(|(o, ..)| *o).collect();
    assert_eq!(
        settled, shorts,
        "allowance four settles all four eligible shorts, worst first"
    );
    assert!(c.s.perp_open.is_empty());
    assert_eq!(mkt(&c, PERP).starved, 0);

    // The same on the long side: four real-size longs (ProportionalMaxWin bounds `worst`),
    // one crash + day roll, one head — descending boundary.
    let longs: Vec<u64> = [5u32, 4, 3, 2]
        .iter()
        .enumerate()
        .map(|(i, lev)| {
            open(
                &mut c,
                u(i as u8 + 5),
                PERP,
                FillSide::Long,
                1_000 * MINE,
                *lev,
            )
        })
        .collect();
    let lowest = longs.iter().map(|id| pos(&c, *id).boundary).min().unwrap();
    jump(&mut c, u(10), Side::Sell, 3_500_000 * MINE);
    let fx = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark <= lowest,
        "the mark crosses every boundary: {mark} vs {lowest}"
    );
    let settled: Vec<u64> = perp_settled(&fx).iter().map(|(o, ..)| *o).collect();
    assert_eq!(
        settled, longs,
        "allowance four settles all four eligible longs, worst first"
    );
    assert!(c.s.perp_open.is_empty());
    assert_eq!(mkt(&c, PERP).starved, 0);
    assert_c1(&c);
}

#[test]
fn the_allowance_flags_the_overflow_for_the_next_head() {
    let mut c = fixture(500_000 * MINE);
    for n in 1..=5 {
        rich(&mut c, u(n), 500_000 * MINE);
    }
    rich(&mut c, u(6), 2_000_000 * MINE);
    let shorts: Vec<u64> = [5u32, 5, 4, 3, 2]
        .iter()
        .enumerate()
        .map(|(i, lev)| {
            open(
                &mut c,
                u(i as u8 + 1),
                PERP,
                FillSide::Short,
                1_000 * MINE,
                *lev,
            )
        })
        .collect();
    let highest = shorts.iter().map(|id| pos(&c, *id).boundary).max().unwrap();
    jump(&mut c, u(6), Side::Buy, 1_500_000 * MINE);

    // Head 1 (the day roll): exactly the allowance settles — the four worst — and the fifth is
    // flagged; `starved` counts the undone head.
    let fx1 = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark >= highest,
        "the mark crosses every boundary: {mark} vs {highest}"
    );
    let settled1: Vec<u64> = perp_settled(&fx1).iter().map(|(o, ..)| *o).collect();
    assert_eq!(settled1, &shorts[..4], "the four worst settle, worst first");
    assert!(
        pos(&c, shorts[4]).settling,
        "the overflow is flagged for settlement"
    );
    assert_eq!(mkt(&c, PERP).starved, 1);

    // Head 2: the flagged position drains; the queue is empty and `starved` resets.
    let fx2 = c.block(vec![]);
    let settled2: Vec<u64> = perp_settled(&fx2).iter().map(|(o, ..)| *o).collect();
    assert_eq!(settled2, &[shorts[4]]);
    assert!(c.s.perp_open.is_empty());
    assert_eq!(mkt(&c, PERP).starved, 0);
}

#[test]
fn a_refused_termination_still_spends_a_work_slot() {
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::rules(100, 0, None),
        )],
    );
    for n in 1..=5 {
        rich(&mut c, u(n), 500_000 * MINE);
    }
    rich(&mut c, u(6), 2_000_000 * MINE);
    // The pool stops declaring obligation fees on the listing BEFORE opening the positions so
    // `fee_permitted = false` freezes at accept (PS06): any liquidation settle that emits the
    // vault leg now refuses `NotAllowed` before a leaf moves — each attempt still spends one
    // work slot and counts as undone.
    amend_pool(&mut c, |m| {
        m.revenue_sources
            .retain(|r| !matches!(r, RevenueSource::ObligationFees { product } if *product == PERP))
    });
    let shorts: Vec<u64> = [5u32, 5, 4, 3, 2]
        .iter()
        .enumerate()
        .map(|(i, lev)| {
            open(
                &mut c,
                u(i as u8 + 1),
                PERP,
                FillSide::Short,
                1_000 * MINE,
                *lev,
            )
        })
        .collect();
    let highest = shorts.iter().map(|id| pos(&c, *id).boundary).max().unwrap();
    jump(&mut c, u(6), Side::Buy, 1_500_000 * MINE);

    // The four worst are attempted on the day roll — every settle refuses, so nothing is
    // flagged and no leaf moves; the fifth, never reached, is flagged for a later head.
    let fx1 = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    assert!(
        mark >= highest,
        "the mark crosses every boundary: {mark} vs {highest}"
    );
    assert!(perp_settled(&fx1).is_empty(), "every settle refuses");
    for id in &shorts[..4] {
        assert!(
            c.s.perp_positions.contains_key(&(B, *id))
                && c.s.biz_obligations.contains_key(&(B, *id))
                && !pos(&c, *id).settling,
            "an attempted termination leaves the position untouched and unflagged"
        );
    }
    assert!(
        pos(&c, shorts[4]).settling,
        "work beyond the allowance is flagged, never attempted"
    );
    assert_eq!(mkt(&c, PERP).starved, 1, "refused attempts count as undone");

    // 24 more heads of the same refused work reach the D-224 trigger of 25 and latch the stop.
    for _ in 0..24 {
        c.block(vec![]);
    }
    let m = mkt(&c, PERP);
    assert!(m.admission_stopped && m.state == ListingState::Degraded);
    // The drains keep retrying — soft check, the same head's clock still has work.
    let item = c.tx(u(1), open_call(PERP, 100 * MINE, 5));
    let fx = c.block(vec![item]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            item: 0,
            why: Refusal::PerpShut
        }
    )));
    assert_c1(&c);
}

// ===============================================================================================
// D-224 + Opus amendments regression suite (test-only fixtures; nothing activated in production)
// ===============================================================================================

#[test]
fn d224_proportional_max_win_increase_disabled_and_reduce_basis_invariant() {
    let mut c = up();
    let mut pm = fx::pool_manifest(B, u(9));
    pm.issuance_rule = IssuanceRule {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::ExpectedCost,
        rate: Rate { num: 1, den: 1 },
        curve: None,
    };
    pm.distribution_rule = DistributionRule {
        floor: 250_000 * MINE,
        share: ShareRule::Tiered(vec![
            TierEdge {
                from: 0,
                rate: Rate { num: 0, den: 1 },
            },
            TierEdge {
                from: 500_000 * MINE,
                rate: Rate { num: 1, den: 2 },
            },
            TierEdge {
                from: 750_000 * MINE,
                rate: Rate { num: 1, den: 1 },
            },
        ]),
        cadence: Cadence::Manual,
        min_sharing: 1,
    };
    pm.risk_policy.long_obligation_bps = 300;
    pm.risk_policy.obligation_bps = 300;
    pm.risk_policy.window_bps = 2_000;
    pm.risk_policy.open_bps = 5_000;
    pm.risk_policy.min_capacity = 250_000 * MINE;

    let mut ndf = fx::ndf(StaleLiqPolicy::LiquidateAtLastMark, 16);
    ndf.transform = MarkTransform::BandedLive { band_bps: 45 };
    ndf.entry_bps = 45;
    ndf.exit_bps = 45;
    ndf.max_leverage = 5;
    ndf.expiry_admission_cutoff = 30;
    ndf.liability_bound = LiabilityBound::ProportionalMaxWin {
        max_move_bps: 4_000,
        max_win: 10_000 * MINE,
    };
    ndf.max_position_margin = 5_000 * MINE;
    ndf.max_position_notional = 25_000 * MINE;
    ndf.max_liability = 100_000 * MINE;
    ndf.market_budget = 100_000 * MINE;
    ndf.aggregate_budget = 250_000 * MINE;
    ndf.worst_mark_gap_bps = 500;
    ndf.liquidation_buffer_bps = 500;

    let mut rules = fx::plain_rules();
    rules.issuance = Some(PerpIssuance {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::ExpectedCost,
    });
    rules.min_position_margin = 50 * MINE;
    rules.admission_stop_trigger = 25;
    rules.allow_increase = false;
    rules.force_close_at_cutoff = true;

    // Trigger < 25 must refuse at admission.
    let mut bad_rules = rules;
    bad_rules.admission_stop_trigger = 24;

    rich(&mut c, u(9), 1_000_000 * MINE);
    c.ok(vec![fx::pool_admin(B, PoolAdmin::Propose { manifest: pm })]);
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        },
    )]);
    let bad = c.block(vec![admit_item(B, PERP, &ndf, &bad_rules)]);
    assert!(bad.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::PoolAdmission,
            ..
        }
    )));

    c.ok(vec![admit_item(B, PERP, &ndf, &rules)]);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 500_000 * MINE,
        },
    );
    c.ok(vec![fx::pool_admin(B, PoolAdmin::Activate)]);

    // Min margin < 50 MINE refuses.
    rich(&mut c, u(1), 50_000 * MINE);
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Long,
                margin: 49 * MINE,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::PerpTerms,
    );

    // Proportional MaxWin: 100 MINE margin at 5x (500 MINE notional) reserves 40% = 200 MINE
    // worst (not flat 10,000 MINE), and fits inside long_obligation_bps = 300 (15K at 500K).
    let id = open(&mut c, u(1), PERP, FillSide::Long, 100 * MINE, 5);
    let ob = c.s.biz_obligations.get(&(B, id)).expect("obligation");
    assert_eq!(
        ob.worst,
        200 * MINE,
        "proportional 40% of 500 MINE notional"
    );
    let expected_entry_spread = (500 * MINE) * 45 / 10_000;
    let expected_round_trip = (500 * MINE) * 90 / 10_000;
    assert_eq!(
        ob.basis, expected_entry_spread,
        "open obligation carries only the 45 bps entry spread actually charged at open"
    );

    // Increase is disabled by D-224 (allow_increase: false).
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Increase {
                obligation: id,
                add_margin: 50 * MINE,
                add_notional: 100 * MINE,
            },
        },
        Refusal::PerpShut,
    );

    // Repeated Reduce churn prorates unminted entry spread to the kept slice and adds exit
    // spread only for the closed notional — total minted across all reduces + final voluntary
    // close must equal the round-trip spread actually charged and NEVER exceed it.
    let mut cur = id;
    let mut keep_m = 100 * MINE;
    let mut keep_n = 500 * MINE;
    for _ in 0..3 {
        keep_m -= 10 * MINE;
        keep_n -= 50 * MINE;
        c.ok(vec![fx::perp_tx(
            &c,
            u(1),
            PerpUserCall::Reduce {
                obligation: cur,
                keep_margin: keep_m,
                keep_notional: keep_n,
            },
        )]);
        cur = obligations_of(&c, u(1))
            .into_iter()
            .next()
            .expect("reduced position reopened");
        let expected_kept_entry = keep_n * 45 / 10_000;
        assert_eq!(
            c.s.biz_obligations.get(&(B, cur)).unwrap().basis,
            expected_kept_entry,
            "kept slice carries only the unminted entry spread of the remaining notional"
        );
    }
    // Close final slice voluntarily (charging exit spread on the remaining notional) and check
    // total minted ownership equals the exact round-trip spread charged.
    c.ok(vec![close_tx(&c, u(1), cur)]);
    let holder = c.s.biz_accounts.get(&(B, u(1))).expect("holder");
    let minted: u128 = holder.eligible + holder.pending.iter().map(|(_, u)| *u).sum::<u128>();
    assert!(
        minted <= expected_round_trip,
        "minted {minted} exceeded spread charged {expected_round_trip}"
    );
    assert_eq!(minted, expected_round_trip);
    assert_c1(&c);
}

#[test]
fn d224_cutoff_force_closes_positions_at_30_day_window() {
    let mut c = chain(fx::staged(40));
    let mut ndf = fx::ndf(StaleLiqPolicy::LiquidateAtLastMark, 16);
    ndf.expiry_admission_cutoff = 30;
    ndf.liability_bound = LiabilityBound::ProportionalMaxWin {
        max_move_bps: 4_000,
        max_win: 10_000 * MINE,
    };
    let mut rules = fx::plain_rules();
    rules.allow_increase = false;
    rules.force_close_at_cutoff = true;
    up_pool(&mut c, B, u(9), 500_000 * MINE, &[(PERP, ndf, rules)]);
    rich(&mut c, u(1), 50_000 * MINE);

    // Day 0 (< 40 - 30 = day 10): open succeeds.
    let id = open(&mut c, u(1), PERP, FillSide::Long, 100 * MINE, 5);
    assert!(c.s.perp_positions.contains_key(&(B, id)));

    // Advance 11 forward days into the 30-day cutoff window (contract still unsettled).
    for _ in 0..11 {
        let next = c.s.time_ms + HOUR;
        c.at(next, None, vec![]);
    }
    assert!(
        c.s.perp_positions.get(&(B, id)).is_none(),
        "position must be force-closed on entering the 30-day cutoff"
    );
    // New opens are refused inside the cutoff window.
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Long,
                margin: 100 * MINE,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::PerpShut,
    );
    assert_c1(&c);
}

// ===============================================================================================
// D-280 / MINE-0506 review regressions: P1 exit-basis invariant, P2 bounds/keys/restructure,
// and RAKE escrow-only vault leg compatibility
// ===============================================================================================

/// Sets up an ExpectedCost AtSettle PERP pool on `c` with `ndf` and `rules`.
fn up_expected_cost_pool(c: &mut Chain, ndf: NdfManifest, mut rules: PerpRules) {
    let mut pm = fx::pool_manifest(B, u(9));
    pm.issuance_rule = IssuanceRule {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::ExpectedCost,
        rate: Rate { num: 1, den: 1 },
        curve: None,
    };
    rules.issuance = Some(PerpIssuance {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::ExpectedCost,
    });
    c.ok(vec![fx::pool_admin(B, PoolAdmin::Propose { manifest: pm })]);
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        },
    )]);
    c.ok(vec![admit_item(B, PERP, &ndf, &rules)]);
    rich(c, u(9), 500_000 * MINE);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 500_000 * MINE,
        },
    );
    c.ok(vec![fx::pool_admin(B, PoolAdmin::Activate)]);
}

fn minted_of(c: &Chain, who: AccountId) -> Amount {
    c.s.biz_accounts
        .get(&(B, who))
        .map(|h| h.eligible + h.pending.iter().map(|(_, x)| *x).sum::<u128>())
        .unwrap_or(0)
}

#[test]
fn probe_inert_perp_tx_on_a_chain_with_no_listing_refuses_cleanly() {
    let mut c = up();
    rich(&mut c, u(1), 10_000 * MINE);
    c.refuse_tx(
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Open {
                market: PERP,
                side: FillSide::Long,
                margin: 100 * MINE,
                leverage: 5,
                expect: None,
            },
        },
        Refusal::NoSuchProduct,
    );
    for call in [
        PerpUserCall::Close {
            obligation: 0,
            expect: None,
        },
        PerpUserCall::Reduce {
            obligation: 0,
            keep_margin: 0,
            keep_notional: 0,
        },
        PerpUserCall::Increase {
            obligation: 0,
            add_margin: 1,
            add_notional: 1,
        },
    ] {
        c.refuse_tx(u(1), TxBody::Perp { call }, Refusal::ObligationSettled);
    }
    assert!(
        c.s.perp_markets.is_empty() && c.s.perp_positions.is_empty() && c.s.perp_open.is_empty()
    );
}

#[test]
fn probe_liquidation_minted_vs_spread_charged() {
    // Reviewer's P1 regression probe: liquidation settles at the unadjusted mark with zero
    // exit spread, so minted units must equal the entry spread actually charged (never 2x).
    let mut c = up();
    c.s.params.daily_fee_mint_cap_per_account = 0;
    let ndf = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    up_expected_cost_pool(&mut c, ndf, fx::plain_rules());
    rich(&mut c, u(1), 10_000 * MINE);
    rich(&mut c, u(2), 2_000_000 * MINE);
    let id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    let notional = pos(&c, id).notional;
    let entry_spread = notional * ndf.entry_bps as u128 / 10_000;
    jump(&mut c, u(2), Side::Buy, 1_000_000 * MINE);
    let effects = roll_day(&mut c);
    let mark = live_mark(&c, PERP);
    let settled = perp_settled(&effects);
    assert_eq!(settled.len(), 1, "the short is liquidated by the clock");
    assert_eq!(
        settled[0].1, mark,
        "liquidation prices at the unadjusted mark: no exit spread"
    );
    let minted = minted_of(&c, u(1));
    assert!(
        minted <= entry_spread,
        "D-224 P1/P2 breached on liquidation: minted {minted} > spread charged {entry_spread}"
    );
    assert_eq!(minted, entry_spread);
    assert_c1(&c);
}

#[test]
fn p1_every_exit_path_mints_only_spread_actually_charged() {
    // 1. Expiry fixing (no exit spread) mints only entry spread.
    {
        let mut c = chain(fx::staged(40));
        c.s.params.daily_fee_mint_cap_per_account = 0;
        let ndf = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
        up_expected_cost_pool(&mut c, ndf, fx::plain_rules());
        rich(&mut c, u(1), 10_000 * MINE);
        let id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
        let entry_spread = pos(&c, id).notional * ndf.entry_bps as u128 / 10_000;
        let expiry_day = c.s.forward.opened_day + c.s.params.forward.life_days;
        let at = (c.s.params.genesis_ms + expiry_day * c.s.params.forward.day_ms).max(c.s.time_ms);
        c.at(at, None, vec![]);
        assert!(c.s.perp_positions.get(&(B, id)).is_none());
        assert_eq!(
            minted_of(&c, u(1)),
            entry_spread,
            "expiry mints entry spread only"
        );
        assert_c1(&c);
    }

    // 2. Cutoff force-close (no exit spread) mints only entry spread.
    {
        let mut c = chain(fx::staged(40));
        c.s.params.daily_fee_mint_cap_per_account = 0;
        let ndf = fx::ndf(StaleLiqPolicy::LiquidateAtLastMark, 16);
        up_expected_cost_pool(&mut c, ndf, fx::plain_rules());
        rich(&mut c, u(1), 10_000 * MINE);
        let id = open(&mut c, u(1), PERP, FillSide::Long, 1_000 * MINE, 5);
        let entry_spread = pos(&c, id).notional * ndf.entry_bps as u128 / 10_000;
        for _ in 0..11 {
            let next = c.s.time_ms + HOUR;
            c.at(next, None, vec![]);
        }
        assert!(c.s.perp_positions.get(&(B, id)).is_none());
        assert_eq!(
            minted_of(&c, u(1)),
            entry_spread,
            "cutoff force-close mints entry spread only"
        );
        assert_c1(&c);
    }

    // 3. Reduce followed by liquidation: closed slice paid entry + exit spread; kept slice
    // liquidated at mark paid ONLY its entry spread (never exit spread).
    {
        let mut c = up();
        c.s.params.daily_fee_mint_cap_per_account = 0;
        let ndf = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
        up_expected_cost_pool(&mut c, ndf, fx::plain_rules());
        rich(&mut c, u(1), 10_000 * MINE);
        rich(&mut c, u(2), 2_000_000 * MINE);
        let id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
        // Reduce 5,000 notional -> keep 3,000 notional (closed 2,000 at exit_fill).
        c.ok(vec![fx::perp_tx(
            &c,
            u(1),
            PerpUserCall::Reduce {
                obligation: id,
                keep_margin: 600 * MINE,
                keep_notional: 3_000 * MINE,
            },
        )]);
        let kept_id = obligations_of(&c, u(1)).into_iter().next().unwrap();
        // Now liquidate the kept 3,000 notional at unadjusted mark (0 exit spread).
        jump(&mut c, u(2), Side::Buy, 1_000_000 * MINE);
        roll_day(&mut c);
        assert!(c.s.perp_positions.get(&(B, kept_id)).is_none());
        let expected_charged = (5_000 * MINE) * ndf.entry_bps as u128 / 10_000
            + (2_000 * MINE) * ndf.exit_bps as u128 / 10_000;
        assert_eq!(
            minted_of(&c, u(1)),
            expected_charged,
            "reduce + liquidation mints entry(5000) + exit(2000) only"
        );
        assert_c1(&c);
    }

    // 4. User close on a flagged (`pos.settling`) position settles at unadjusted mark: no
    // exit spread charged, so only entry spread mints. With allowance 1 and 3 crossed shorts:
    // head 1 settles #1 and flags #2 & #3; head 2 settles #2, then item 0 closes #3 while
    // `pos.settling == true`.
    {
        let mut c = up();
        c.s.params.daily_fee_mint_cap_per_account = 0;
        let ndf = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 1);
        up_expected_cost_pool(&mut c, ndf, fx::plain_rules());
        rich(&mut c, u(1), 10_000 * MINE);
        rich(&mut c, u(2), 10_000 * MINE);
        rich(&mut c, u(3), 10_000 * MINE);
        rich(&mut c, u(4), 2_000_000 * MINE);
        let _first = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
        let _second = open(&mut c, u(2), PERP, FillSide::Short, 1_000 * MINE, 4);
        let third = open(&mut c, u(3), PERP, FillSide::Short, 1_000 * MINE, 3);
        let entry_spread_3 = pos(&c, third).notional * ndf.entry_bps as u128 / 10_000;
        jump(&mut c, u(4), Side::Buy, 1_000_000 * MINE);
        roll_day(&mut c);
        assert!(pos(&c, third).settling);
        // Next block: head liquidates #2 (spending the 1-slot allowance), then u(3)'s Close
        // settles #3 on liquidation terms (unadjusted mark, zero exit spread).
        c.ok(vec![close_tx(&c, u(3), third)]);
        assert_eq!(
            minted_of(&c, u(3)),
            entry_spread_3,
            "closing a settling position mints entry spread only"
        );
        assert_c1(&c);
    }
}

#[test]
fn p2_d224_bounds_enforced_at_admission() {
    let assert_refused = |mut pm: PoolManifest, ndf: NdfManifest, rules: PerpRules, label: &str| {
        let mut c = up();
        pm.business_id = B;
        c.ok(vec![fx::pool_admin(B, PoolAdmin::Propose { manifest: pm })]);
        c.ok(vec![fx::pool_admin(
            B,
            PoolAdmin::Qualify {
                gates: GatesEvidence {
                    solvency: [1; 32],
                    product_risk: [2; 32],
                    authority: [3; 32],
                },
            },
        )]);
        let fx = c.block(vec![admit_item(B, PERP, &ndf, &rules)]);
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Refused {
                    why: Refusal::PoolAdmission,
                    ..
                }
            )),
            "expected PoolAdmission refusal for {label}"
        );
    };

    let base_pm = fx::pool_manifest(B, u(9));
    let base_ndf = fx::ndf(StaleLiqPolicy::LiquidateAtLastMark, 16);
    let base_rules = fx::plain_rules();

    // P4: band > 45 bps, band == 0, Identity, Reference, Mean, or Median window < 7 refuse.
    for (label, transform) in [
        ("band_bps=46", MarkTransform::BandedLive { band_bps: 46 }),
        ("band_bps=0", MarkTransform::BandedLive { band_bps: 0 }),
        ("Identity", MarkTransform::Identity),
        ("Reference", MarkTransform::Reference),
        (
            "Median window 6",
            MarkTransform::WindowedStat {
                source: SampleSource::DailyCloses,
                window: 6,
                stat: Stat::Median,
            },
        ),
        (
            "Mean window 7",
            MarkTransform::WindowedStat {
                source: SampleSource::DailyCloses,
                window: 7,
                stat: Stat::Mean,
            },
        ),
    ] {
        let mut n = base_ndf;
        n.transform = transform;
        assert_refused(base_pm.clone(), n, base_rules, label);
    }

    // P5/P8: non-proportional bound, max_move_bps > 4000, max_win > 10K, allow_increase = true.
    {
        let mut n = base_ndf;
        n.liability_bound = LiabilityBound::MaxWinPerPosition(10_000 * MINE);
        assert_refused(base_pm.clone(), n, base_rules, "MaxWinPerPosition");
    }
    {
        let mut n = base_ndf;
        n.liability_bound = LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_001,
            max_win: 10_000 * MINE,
        };
        assert_refused(base_pm.clone(), n, base_rules, "max_move_bps=4001");
    }
    {
        let mut n = base_ndf;
        n.liability_bound = LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_000,
            max_win: 10_001 * MINE,
        };
        assert_refused(base_pm.clone(), n, base_rules, "max_win=10001");
    }
    {
        let mut r = base_rules;
        r.allow_increase = true;
        assert_refused(base_pm.clone(), base_ndf, r, "allow_increase=true");
    }

    // P6: entry_bps < 45 or exit_bps < 45.
    {
        let mut n = base_ndf;
        n.entry_bps = 44;
        assert_refused(base_pm.clone(), n, base_rules, "entry_bps=44");
    }
    {
        let mut n = base_ndf;
        n.exit_bps = 44;
        assert_refused(base_pm.clone(), n, base_rules, "exit_bps=44");
    }

    // P9: max_leverage > 5.
    {
        let mut n = base_ndf;
        n.max_leverage = 6;
        assert_refused(base_pm.clone(), n, base_rules, "max_leverage=6");
    }

    // P11 / P16: admission_stop_trigger < 25, min_position_margin < 50 MINE.
    {
        let mut r = base_rules;
        r.admission_stop_trigger = 24;
        assert_refused(base_pm.clone(), base_ndf, r, "admission_stop_trigger=24");
    }
    {
        let mut r = base_rules;
        r.min_position_margin = 4 * MINE;
        assert_refused(base_pm.clone(), base_ndf, r, "min_position_margin=4");
    }

    // P12: expiry_admission_cutoff < 30 or force_close_at_cutoff = false.
    {
        let mut n = base_ndf;
        n.expiry_admission_cutoff = 29;
        assert_refused(base_pm.clone(), n, base_rules, "expiry_admission_cutoff=29");
    }
    {
        let mut r = base_rules;
        r.force_close_at_cutoff = false;
        assert_refused(base_pm.clone(), base_ndf, r, "force_close_at_cutoff=false");
    }

    // B2: floor < 250K, flat > 0%, nonzero share below 500K, >50% share below 750K.
    {
        let mut pm = base_pm.clone();
        pm.distribution_rule.floor = 249_999 * MINE;
        assert_refused(pm, base_ndf, base_rules, "B2 floor < 250K");
    }
    {
        let mut pm = base_pm.clone();
        pm.distribution_rule.share = ShareRule::Flat(Rate { num: 1, den: 2 });
        assert_refused(pm, base_ndf, base_rules, "B2 flat 50%");
    }
    {
        let mut pm = base_pm.clone();
        pm.distribution_rule.share = ShareRule::Tiered(vec![
            TierEdge {
                from: 0,
                rate: Rate { num: 0, den: 1 },
            },
            TierEdge {
                from: 499_999 * MINE,
                rate: Rate { num: 1, den: 2 },
            },
        ]);
        assert_refused(pm, base_ndf, base_rules, "B2 nonzero below 500K");
    }
    {
        let mut pm = base_pm.clone();
        pm.distribution_rule.share = ShareRule::Tiered(vec![
            TierEdge {
                from: 0,
                rate: Rate { num: 0, den: 1 },
            },
            TierEdge {
                from: 500_000 * MINE,
                rate: Rate { num: 3, den: 4 },
            },
        ]);
        assert_refused(pm, base_ndf, base_rules, "B2 >50% below 750K");
    }

    // B3: min_capacity < 250K, obligation_bps > 300, long_obligation_bps > 300,
    // window_bps > 2000, open_bps > 5000.
    {
        let mut pm = base_pm.clone();
        pm.risk_policy.min_capacity = 249_999 * MINE;
        assert_refused(pm, base_ndf, base_rules, "B3 min_capacity < 250K");
    }
    {
        let mut pm = base_pm.clone();
        pm.risk_policy.obligation_bps = 301;
        assert_refused(pm, base_ndf, base_rules, "B3 obligation_bps > 300");
    }
    {
        let mut pm = base_pm.clone();
        pm.risk_policy.long_obligation_bps = 301;
        assert_refused(pm, base_ndf, base_rules, "B3 long_obligation_bps > 300");
    }
    {
        let mut pm = base_pm.clone();
        pm.risk_policy.window_bps = 2_001;
        assert_refused(pm, base_ndf, base_rules, "B3 window_bps > 2000");
    }
    {
        let mut pm = base_pm.clone();
        pm.risk_policy.open_bps = 5_001;
        assert_refused(pm, base_ndf, base_rules, "B3 open_bps > 5000");
    }
}

#[test]
fn p2_session_key_obligation_locked_ignores_other_pools() {
    // Another business pool with a smaller BusinessId (1 < B=7) opens obligation #0 with a
    // huge locked amount (50,000 MINE); PERP opens obligation #0 with 100 MINE. A session key
    // with daily limit 150 MINE must be able to close PERP obligation #0 without matching
    // pool 1's obligation #0.
    let mut c = fixture(500_000 * MINE);
    let other_biz = BusinessId(99);
    let mut other_pm = fx::pool_manifest(other_biz, u(9));
    other_pm.risk_policy.obligation_bps = 10_000;
    other_pm.risk_policy.open_bps = 10_000;
    other_pm.risk_policy.window_bps = 10_000;
    other_pm.risk_policy.min_capacity = MINE;
    c.ok(vec![fx::pool_admin(
        other_biz,
        PoolAdmin::Propose { manifest: other_pm },
    )]);
    c.ok(vec![fx::pool_admin(
        other_biz,
        PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        },
    )]);
    c.ok(vec![fx::pool_admin(
        other_biz,
        PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product: PLAIN,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0; 32],
                attribution: AttributionFormat::Settlement,
            },
        },
    )]);
    rich(&mut c, u(9), 100_000 * MINE);
    c.run(
        u(9),
        TxBody::PoolFund {
            business: other_biz,
            amount: 100_000 * MINE,
        },
    );
    c.ok(vec![fx::pool_admin(other_biz, PoolAdmin::Activate)]);
    rich(&mut c, u(2), 60_000 * MINE);
    c.ok(vec![fx::plain_accept(
        other_biz,
        u(2),
        50_000 * MINE,
        100 * MINE,
    )]);
    assert_eq!(
        c.s.biz_obligations.get(&(other_biz, 0)).unwrap().locked,
        50_000 * MINE
    );

    // Now open PERP obligation #0 for u(1) with 100 MINE margin.
    rich(&mut c, u(1), 10_000 * MINE);
    let perp_id = open(&mut c, u(1), PERP, FillSide::Short, 100 * MINE, 5);
    assert_eq!(perp_id, 0, "both pools share obligation number 0");

    // Authorise a TRADE session key for u(1) with daily spend limit 150 MINE (enough for
    // PERP's 100 MINE, far below pool 1's 50,000 MINE).
    let sess_key = u(20);
    let expires = c.s.height + 100;
    c.run(
        u(1),
        TxBody::Authorise {
            by: Authority::AccountKey,
            grant: mine_kernel::KeyGrant {
                key: sess_key,
                scope: mine_kernel::keys::TRADE,
                limit: 150 * MINE,
                tips: 0,
                expires,
            },
        },
    );
    let close_item = Item::Session {
        key: sess_key,
        tx: mine_kernel::Tx {
            signer: u(1),
            nonce: 0,
            body: TxBody::Perp {
                call: PerpUserCall::Close {
                    obligation: perp_id,
                    expect: None,
                },
            },
        },
    };
    c.ok(vec![close_item]);
    assert!(
        c.s.perp_positions.get(&(B, perp_id)).is_none(),
        "session key closed PERP obligation 0 without cross-pool collision"
    );
    assert!(
        c.s.biz_obligations.contains_key(&(other_biz, 0)),
        "pool 1's obligation 0 is untouched"
    );
    assert_c1(&c);
}

#[test]
fn p2_restructure_refuses_atomically_when_pool_admission_rejects_reaccept() {
    // Verify the clone-free `biz::check_restructure_pair` rejects a Reduce atomically when the
    // pool's admission gate rejects the re-accept (e.g., pool backing fell below min_capacity
    // after open, or admission is paused): no leaf moves, obligation stays intact.
    let mut c = fixture(500_000 * MINE);
    rich(&mut c, u(1), 10_000 * MINE);
    let id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 3);
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::SetAdmission { open: false },
    )]);
    refuse_perp_tx(
        &mut c,
        u(1),
        TxBody::Perp {
            call: PerpUserCall::Reduce {
                obligation: id,
                keep_margin: 500 * MINE,
                keep_notional: 1_500 * MINE,
            },
        },
        Refusal::PoolNotActive,
    );
    assert!(c.s.perp_positions.contains_key(&(B, id)));
    assert!(c.s.biz_obligations.contains_key(&(B, id)));
    assert_c1(&c);
}

#[test]
fn rake_profitable_and_small_loss_perp_closes_work_with_vault_bps() {
    // Under RAKE's escrow-only vault leg rule, `biz::settle` refuses any vault leg (`payee:
    // None`) that exceeds remaining forfeited escrow. PERP must cap vault legs to remaining
    // escrow so profitable and small-loss closes succeed when `vault_bps > 0`.
    let payee = PayeeRef {
        kind: 0,
        id: [9; 32],
    };
    let mut c = up();
    up_pool(
        &mut c,
        B,
        u(9),
        500_000 * MINE,
        &[(
            PERP,
            fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4),
            fx::rules(100, 20, Some(payee)),
        )],
    );
    rich(&mut c, u(1), 50_000 * MINE);
    rich(&mut c, u(2), 50_000 * MINE);
    rich(&mut c, u(3), 500_000 * MINE);

    // 1. Profitable close (`returned > locked`, so `margin == 0`): vault leg caps to 0,
    // payee leg draws from backing, and the close succeeds cleanly.
    let win_id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 5);
    jump(&mut c, u(3), Side::Sell, 300_000 * MINE);
    roll_day(&mut c);
    let effects = c.ok(vec![close_tx(&c, u(1), win_id)]);
    let (returned, fees_total) = the(&effects, |e| match e {
        Effect::PoolSettled { returned, fees, .. } => Some((*returned, *fees)),
        _ => None,
    });
    assert!(returned > 1_000 * MINE, "close must be profitable");
    let expected_payee = (1_000 * MINE) * 20 / 10_000;
    assert_eq!(
        fees_total, expected_payee,
        "profitable close emits payee leg only; vault leg caps to 0"
    );

    // 2. Small-loss close where forfeited margin < payee_leg + vault_leg: vault leg caps to
    // the exact remaining escrow and succeeds without `SplitDoesNotAddUp`.
    let small_id = open(&mut c, u(2), PERP, FillSide::Short, 1_000 * MINE, 1);
    let effects = c.ok(vec![close_tx(&c, u(2), small_id)]);
    let (returned_s, fees_s) = the(&effects, |e| match e {
        Effect::PoolSettled { returned, fees, .. } => Some((*returned, *fees)),
        _ => None,
    });
    let forfeited = (1_000 * MINE) - returned_s;
    assert!(
        forfeited > expected_payee,
        "forfeited covers payee leg and part of vault leg"
    );
    let expected_vault_cap = forfeited - expected_payee;
    assert_eq!(
        fees_s,
        expected_payee + expected_vault_cap,
        "vault leg caps cleanly to remaining forfeited escrow"
    );
    assert_c1(&c);
}

#[test]
fn p3_d224_share_u128_max_boundary_and_post_admit_amend_bounds() {
    let base_pm = fx::pool_manifest(B, u(9));
    let base_ndf = fx::ndf(StaleLiqPolicy::LiquidateAtLastMark, 16);
    let base_rules = fx::plain_rules();

    let tiered_with_mid = |rate: Rate| {
        let mut pm = base_pm.clone();
        pm.distribution_rule.share = ShareRule::Tiered(vec![
            TierEdge {
                from: 0,
                rate: Rate { num: 0, den: 1 },
            },
            TierEdge {
                from: 500_000 * MINE,
                rate,
            },
            TierEdge {
                from: 750_000 * MINE,
                rate: Rate { num: 1, den: 1 },
            },
        ]);
        pm
    };

    // 1. Admission at `u128::MAX` boundary: `u128::MAX / 2` (< 50%) and `(u128::MAX - 1) / 2`
    //    (= 50%) succeed; `u128::MAX / 2 + 1` (> 50%) and `u128::MAX / u128::MAX` (100%) refuse.
    for (label, rate, expect_ok) in [
        (
            "u128::MAX / 2 over u128::MAX",
            Rate {
                num: u128::MAX / 2,
                den: u128::MAX,
            },
            true,
        ),
        (
            "u128::MAX / 2 + 1 over u128::MAX",
            Rate {
                num: u128::MAX / 2 + 1,
                den: u128::MAX,
            },
            false,
        ),
        (
            "u128::MAX over u128::MAX",
            Rate {
                num: u128::MAX,
                den: u128::MAX,
            },
            false,
        ),
        (
            "(u128::MAX - 1) / 2 over u128::MAX - 1",
            Rate {
                num: (u128::MAX - 1) / 2,
                den: u128::MAX - 1,
            },
            true,
        ),
        (
            "(u128::MAX - 1) / 2 + 1 over u128::MAX - 1",
            Rate {
                num: (u128::MAX - 1) / 2 + 1,
                den: u128::MAX - 1,
            },
            false,
        ),
    ] {
        let mut c = up();
        let pm = tiered_with_mid(rate);
        c.ok(vec![fx::pool_admin(B, PoolAdmin::Propose { manifest: pm })]);
        c.ok(vec![fx::pool_admin(
            B,
            PoolAdmin::Qualify {
                gates: GatesEvidence {
                    solvency: [1; 32],
                    product_risk: [2; 32],
                    authority: [3; 32],
                },
            },
        )]);
        let effects = c.block(vec![admit_item(B, PERP, &base_ndf, &base_rules)]);
        let admitted = effects
            .iter()
            .any(|e| matches!(e, Effect::PerpAdmitted { product, .. } if *product == PERP));
        let refused = effects.iter().any(|e| {
            matches!(
                e,
                Effect::Refused {
                    why: Refusal::PoolAdmission,
                    ..
                }
            )
        });
        assert_eq!(admitted, expect_ok, "admitted mismatch for {label}");
        assert_eq!(refused, !expect_ok, "refused mismatch for {label}");
    }

    // 2. Post-admit `PoolAdmin::Amend`: any manifest that violates D-224 B2 or B3 is refused
    //    with `PoolAdmission` and leaves `pending_amend` empty, while a compliant amend succeeds.
    let mut c = fixture(500_000 * MINE);
    type ManifestMutation = (&'static str, fn(&mut PoolManifest));
    let bad_amends: [ManifestMutation; 8] = [
        ("B2 floor < 250K", |m| {
            m.distribution_rule.floor = 249_999 * MINE;
        }),
        ("B2 flat 100%", |m| {
            m.distribution_rule.share = ShareRule::Flat(Rate { num: 1, den: 1 });
        }),
        ("B2 tiered u128::MAX/2 + 1 over u128::MAX", |m| {
            m.distribution_rule.share = ShareRule::Tiered(vec![
                TierEdge {
                    from: 0,
                    rate: Rate { num: 0, den: 1 },
                },
                TierEdge {
                    from: 500_000 * MINE,
                    rate: Rate {
                        num: u128::MAX / 2 + 1,
                        den: u128::MAX,
                    },
                },
            ]);
        }),
        ("B3 min_capacity < 250K", |m| {
            m.risk_policy.min_capacity = 249_999 * MINE;
        }),
        ("B3 obligation_bps > 300", |m| {
            m.risk_policy.obligation_bps = 301;
        }),
        ("B3 long_obligation_bps > 300", |m| {
            m.risk_policy.long_obligation_bps = 301;
        }),
        ("B3 window_bps > 2000", |m| {
            m.risk_policy.window_bps = 2_001;
        }),
        ("B3 open_bps > 5000", |m| {
            m.risk_policy.open_bps = 5_001;
        }),
    ];
    for (label, edit) in bad_amends {
        let mut next = fx::pool_manifest(B, u(9));
        next.policy_version = pool(&c).manifest.policy_version + 1;
        edit(&mut next);
        let effects = c.block(vec![fx::pool_admin(
            B,
            PoolAdmin::Amend {
                manifest: next,
                epoch: c.s.epoch,
            },
        )]);
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::Refused {
                    why: Refusal::PoolAdmission,
                    ..
                }
            )),
            "expected PoolAdmission refusal on post-admit Amend for {label}"
        );
        assert!(
            pool(&c).pending_amend.is_none(),
            "refused Amend must not stage pending_amend for {label}"
        );
    }

    // A D-224-compliant amendment still lands cleanly.
    let mut ok_next = fx::pool_manifest(B, u(9));
    ok_next.policy_version = pool(&c).manifest.policy_version + 1;
    ok_next.risk_policy.obligation_bps = 250;
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Amend {
            manifest: ok_next,
            epoch: c.s.epoch,
        },
    )]);
    c.block(vec![]);
    assert_eq!(pool(&c).manifest.risk_policy.obligation_bps, 250);

    // 3. Pre-admit queued `pending_amend` that violates D-224 blocks `AdmitListing`.
    let mut c2 = up();
    c2.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Propose {
            manifest: base_pm.clone(),
        },
    )]);
    c2.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        },
    )]);
    let mut violating = base_pm.clone();
    violating.policy_version = 2;
    violating.risk_policy.open_bps = 9_000;
    c2.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Amend {
            manifest: violating,
            epoch: c2.s.epoch + 1,
        },
    )]);
    let effects = c2.block(vec![admit_item(B, PERP, &base_ndf, &base_rules)]);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::PoolAdmission,
                ..
            }
        )),
        "AdmitListing must refuse when a queued pending_amend violates D-224"
    );
    assert_c1(&c);
    assert_c1(&c2);
}

#[test]
fn p0_2_perp_cumulative_a2_window_blocks_churn_but_allows_reduce_and_close_when_full() {
    // P0-2 / PRRP-71 regression on full PERP verbs (`Open`, `Reduce`, `Close`):
    // 1. Opening and closing positions in the same window accumulates `window_used` without
    //    refunding on `Close`, refusing close/reopen churn once the A2 hourly cap is reached.
    // 2. While `window_used` is full, legitimate deleveraging (`Reduce`) and closing (`Close`)
    //    remain allowed without refunding or double-charging `window_used`.
    let mut c = up();
    let mut pm = fx::pool_manifest(B, u(9));
    pm.risk_policy.window_bps = 1_000; // 10% of 500k MINE = 50,000 MINE per window
    pm.risk_policy.obligation_bps = 300;
    pm.risk_policy.long_obligation_bps = 300;
    pm.risk_policy.open_bps = 5_000;
    let mut ndf = fx::ndf(StaleLiqPolicy::SuspendLiquidation, 4);
    ndf.liability_bound = LiabilityBound::ProportionalMaxWin {
        max_move_bps: 4_000,
        max_win: 10_000 * MINE,
    };
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Propose { manifest: pm },
    )]);
    c.ok(vec![fx::pool_admin(
        B,
        PoolAdmin::Qualify {
            gates: GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            },
        },
    )]);
    c.ok(vec![admit_item(B, PERP, &ndf, &fx::plain_rules())]);
    rich(&mut c, u(9), 600_000 * MINE);
    c.ok(vec![c.tx(
        u(9),
        TxBody::PoolFund {
            business: B,
            amount: 500_000 * MINE,
        },
    )]);
    c.ok(vec![fx::pool_admin(B, PoolAdmin::Activate)]);
    rich(&mut c, u(1), 200_000 * MINE);

    let window_cap = mine_kernel::num::part(500_000 * MINE, 1_000);
    assert_eq!(window_cap, 50_000 * MINE);

    // Each open of 2,500 MINE margin at 4x (10,000 MINE notional) has worst = 40% * 10,000 = 4,000 MINE.
    // Actually check worst dynamically; open+close 11 times (44,000 MINE), then open a 12th and keep it
    // open (48,000 MINE used, only 2,000 MINE left < 4,000 MINE needed for another 4x open).
    let mut expected_used = 0u128;
    for _ in 0..11 {
        let id = open(&mut c, u(1), PERP, FillSide::Short, 2_500 * MINE, 4);
        let w = ob(&c, id).worst;
        assert_eq!(w, 4_000 * MINE);
        expected_used += w;
        assert_eq!(pool(&c).window_used, expected_used);
        c.ok(vec![close_tx(&c, u(1), id)]);
        assert_eq!(
            pool(&c).window_used,
            expected_used,
            "Close must not refund cumulative A2 window_used"
        );
    }

    // Open a 12th position (`worst = 4,000 MINE`) + 13th (`worst = 2,000 MINE`, 1,250 margin at 4x)
    // so `window_used == 50,000 MINE` (100% of A2 cap) while the 12th position is still open.
    let live_id = open(&mut c, u(1), PERP, FillSide::Short, 2_500 * MINE, 4);
    let fill_id = open(&mut c, u(1), PERP, FillSide::Short, 1_250 * MINE, 4);
    expected_used += 4_000 * MINE + 2_000 * MINE;
    assert_eq!(expected_used, window_cap);
    assert_eq!(pool(&c).window_used, window_cap);
    // Close the filler so only `live_id` remains open; `window_used` stays at 100% cap!
    c.ok(vec![close_tx(&c, u(1), fill_id)]);
    assert_eq!(pool(&c).window_used, window_cap);

    // 1. Any new Open in the same window is REFUSED by A2 (`Refusal::PoolAdmission`).
    refuse_perp_tx(
        &mut c,
        u(1),
        open_call(PERP, 1_000 * MINE, 2),
        Refusal::PoolAdmission,
    );

    // 2. Legitimate `Reduce` on `live_id` SUCCEEDS even while `window_used == window_cap`,
    //    and neither refunds nor double-charges `window_used`.
    c.ok(vec![fx::perp_tx(
        &c,
        u(1),
        PerpUserCall::Reduce {
            obligation: live_id,
            keep_margin: 1_250 * MINE,
            keep_notional: 5_000 * MINE,
        },
    )]);
    let reduced_id = obligations_of(&c, u(1))
        .into_iter()
        .next()
        .expect("kept reduced position");
    assert_eq!(ob(&c, reduced_id).worst, 2_000 * MINE);
    assert_eq!(
        pool(&c).window_used,
        window_cap,
        "Reduce must keep window_used at cap without refunding or double-charging"
    );

    // 3. Closing the reduced position SUCCEEDS, and `window_used` remains at cap.
    c.ok(vec![close_tx(&c, u(1), reduced_id)]);
    assert_eq!(pool(&c).window_used, window_cap);

    // 4. Attempting to reopen after closing in the same window is STILL refused by A2.
    refuse_perp_tx(
        &mut c,
        u(1),
        open_call(PERP, 1_000 * MINE, 2),
        Refusal::PoolAdmission,
    );

    // 5. After window rollover (`window_ms = MINUTE`), a fresh Open succeeds cleanly.
    c.after(MINUTE, vec![]);
    let fresh_id = open(&mut c, u(1), PERP, FillSide::Short, 1_000 * MINE, 2);
    assert_eq!(pool(&c).window_used, ob(&c, fresh_id).worst);
    assert_c1(&c);
}
