//! The segregated leveraged-PERP product house (`docs/build/PERP-PRODUCT.md`).
//!
//! PERP is one business pool with one `biz::ProductEntry` per leveraged listing. A position is
//! two leaves that live and die together: the pool's `biz::Obligation` (margin `locked` in
//! escrow, worst-case `worst` charged to the admission gates) and this layer's `PerpPosition`
//! (entry, side, contract, boundary) keyed by the same `(business, obligation)` pair. Every
//! mutation of pool state goes through `biz::accept` and `PoolCall::SettleActivity`; every price
//! comes from the underlier adapter's `risk_mark`, `fill`, `fixing` and `check_admission` — the
//! product never recomputes any of them and never writes the forward's leaves (§11).
//!
//! The product clock (`clock`) runs in `apply`'s head segment, after `forward::clock` and
//! `forward::end` and before any item, so the mark that fills an order is never one the order
//! itself could have moved. Per live market, in `ProductId` order, it merges the head's `Fwd*`
//! effects into the market's persisted observation windows, takes the mark, runs the bounded
//! liquidation and expiry drains, and keeps the `starved` count the admission-stop rule reads.

use crate::biz::{
    self, AcceptTerms, AssetKind, AttributionFormat, Cadence, ClaimStyle, CompartmentId,
    CustodyEntry, CustodyMap, DistributionRule, EligibilityRule, EmergencyRights, FeeLeg,
    IssuanceBasis, IssuanceRule, IssuanceTiming, Lifecycle, OwnershipAsset, PayeeRef,
    PoolAuthority, PoolLedger, PoolManifest, PoolState, ProductEntry, ProductRegistry, Rate,
    RegistryRule, RevenueSource, RiskPolicy, ShareRule, TierEdge,
};
use crate::effect::{Effect, Refusal};
use crate::input::Authority;
use crate::num::{add, checked_mul_div, mul_div, part, sub, Amount, BPS};
use crate::state::State;
use crate::types::{AccountId, Asset, BusinessId, ProductId, SpotAsset};
use crate::underlier::{
    admission_passed, spot_underlier_id, spot_underlier_state, underlier_state, AdmissionRecord,
    DailySample, FillSide, HeadQuote, LiabilityBound, ListingState, Mark, MarkTransform,
    NdfManifest, NdfObservation, SampleSource, StaleLiqPolicy, Stat, UnderlierSpec, UnderlierState,
    NDF_UNDERLIER_ID,
};
use std::collections::VecDeque;

/// Canonical business pool id for the PERP bankruptcy-remote house vault (D-307).
pub const PERP_BUSINESS_ID: BusinessId = crate::types::PERP_BUSINESS_ID;

/// Which passive AMM underlier a PERP listing prices against (D-307).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum PerpUnderlier {
    /// The passive MINE/USDC NDF AMM (`forward.rs`).
    #[default]
    Ndf,
    /// A delivered drop-token/MINE spot AMM (`spot.rs`: EDGE, RAKE, MYTH, or PERP against MINE).
    Spot(SpotAsset),
}

/// Signed `tracked_lp` of the canonical PERP house vault (`(backing + side_bucket) as i128 - queue_debt as i128`).
pub fn perp_tracked_lp(s: &State) -> i128 {
    s.biz_pools.get(&PERP_BUSINESS_ID).map_or(0, |p| {
        crate::vault::tracked_lp(p.backing, p.side_bucket, p.queue_debt)
    })
}

/// Current PERP bootstrap / insolvency accrual multiplier in basis points (`10_000` = `1x` to
/// `20_000` = `2x` under v1, or `30_000`..=`40_000` = `3x`..`4x` under v2 pre-graduation;
/// strictly `10_000` = `1x` once graduated with live TWAP).
pub fn current_accrual_bps(s: &State) -> u32 {
    if crate::spot::has_live_twap(s, SpotAsset::PERP) {
        return crate::vault::ACCRUAL_BASE_BPS;
    }
    let Some(p) = s.biz_pools.get(&PERP_BUSINESS_ID) else {
        return crate::vault::ACCRUAL_BASE_BPS;
    };
    let target = crate::biz::effective_perp_lp_target(&s.params, p);
    crate::vault::bootstrap_accrual_bps_for_version(
        s.rules_version,
        perp_tracked_lp(s),
        target,
        p.insolvent_since_ms,
        s.time_ms,
    )
}

/// Initializes the canonical PERP bankruptcy-remote house pool (`PERP_BUSINESS_ID = BusinessId(1)`)
/// at genesis with `s.params.perp_house_mine` (`0 MINE` in zero-bankroll Papertrade settled mode).
///
/// Properties:
/// - Sole trading house under D-307 (NDF and SPOT are pure passive AMMs).
/// - Non-transferable earn-only before graduation (`D-434`), transferable once graduated.
/// - `IssuanceTiming::AtSettle` + `IssuanceBasis::ExpectedCost` at `50%` (`1/2`) steady-state base
///   on actual protocol fees paid to the vault (entry spread + exit spread + funding + vault fees),
///   boosted up to `2.0x` (`<= 100%` of protocol fees) pre-graduation while `tracked_lp < lp_target`
///   or `queue_debt > 0`, and strictly TWAP-capped (`r_mint / TWAP`) post-graduation (V5.1).
/// - Daily closes with tiered principal protection (`0% < 2.5M`, `50% < 5M`, `100% >= 5M` and
///   excess LP sweep above `5M` through `fee_router` once queue clear).
pub(crate) fn genesis(s: &mut State) {
    let backing = s.params.perp_house_mine;
    let lp_target = s.params.perp_lp_target;
    let full = 35_000_000 * crate::MINE;
    let (floor, tier2, tier3, min_capacity) = if backing == 0 {
        if lp_target > 0 {
            let floor = (lp_target / 20).max(1);
            let tier2 = (lp_target / 2).max(floor + 1);
            let tier3 = lp_target.max(tier2 + 1);
            // Bootstrap admission capacity floor comes from `Params::perp_k_min` (`25,000 MINE`)
            // while `min_capacity = 0` allows Day-0 PERP trades to open from `0 MINE` cash.
            (floor, tier2, tier3, 0)
        } else {
            (0, 1, 2, 0)
        }
    } else if backing >= full {
        (
            2_000_000 * crate::MINE,
            10_000_000 * crate::MINE,
            backing,
            250_000 * crate::MINE,
        )
    } else {
        let floor = (backing / 10).max(1);
        let tier2 = (backing / 3).max(floor + 1);
        let tier3 = backing.max(tier2 + 1);
        let min_cap = if backing >= D224_MIN_CAPACITY {
            (backing / 20).max(D224_MIN_CAPACITY)
        } else {
            (backing / 100).max(1)
        };
        (floor, tier2, tier3, min_cap)
    };
    let products = vec![
        ProductId(1),
        ProductId(2),
        ProductId(3),
        ProductId(4),
        ProductId(5),
    ];
    let mut revenue_sources = vec![RevenueSource::Grant];
    for &product in &products {
        revenue_sources.push(RevenueSource::ObligationFees { product });
        revenue_sources.push(RevenueSource::ObligationNet { product });
    }
    let manifest = PoolManifest {
        business_id: PERP_BUSINESS_ID,
        policy_version: 1,
        keep_versions: 1,
        revenue_sources,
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
                CustodyEntry {
                    compartment: CompartmentId::Payable,
                    asset: Asset::Mine,
                    owner: Some(s.params.keys.treasury),
                },
            ],
        },
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            // D-469 / Drop Graduation RFC: non-transferable while earn-only before graduation.
            transferable: !s.params.receipts_non_transferable && !s.params.drop_graduation_enabled,
        },
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::ExpectedCost,
            rate: Rate { num: 1, den: 2 },
            curve: None,
        },
        eligibility_rule: EligibilityRule {
            delay_closes: 1,
            staking_required: false,
        },
        distribution_rule: DistributionRule {
            floor,
            share: ShareRule::Tiered(vec![
                TierEdge {
                    from: 0,
                    rate: Rate { num: 0, den: 1 },
                },
                TierEdge {
                    from: tier2,
                    rate: Rate { num: 1, den: 2 },
                },
                TierEdge {
                    from: tier3,
                    rate: Rate { num: 1, den: 1 },
                },
            ]),
            cadence: Cadence::Daily,
            min_sharing: 1_000 * crate::MINE,
        },
        risk_policy: RiskPolicy {
            obligation_bps: 200,
            long_obligation_bps: 200,
            window_bps: 1_000,
            open_bps: 5_000,
            window_ms: 3_600_000,
            min_capacity,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::Allowlist(products),
            products: Vec::new(),
        },
        lifecycle: Lifecycle {
            state: PoolState::Active,
            proposed_ms: s.time_ms,
            qualified_ms: s.time_ms,
            activated_ms: s.time_ms,
        },
        authority: PoolAuthority {
            admin: Authority::AccountKey,
            funder: s.params.keys.treasury,
            notice_epochs: s.params.day_epochs.min(24),
            emergency: EmergencyRights {
                may_pause_obligations: true,
                may_wind_down: true,
            },
        },
    };
    let ledger = PoolLedger {
        manifest,
        backing,
        allocation: backing,
        ..PoolLedger::default()
    };
    s.biz_pools.insert(PERP_BUSINESS_ID, ledger);
}

/// D-224 launch bounds enforced at listing admission and re-admission.
/// P4: ±45 bps live band ceiling or median-7 daily-close fallback.
const D224_MAX_BAND_BPS: u32 = 45;
const D224_MIN_MEDIAN_WINDOW: u32 = 7;
/// P5/P8: proportional liability cap (≤ 40% of notional, ≤ 10,000 MINE per position).
const D224_MAX_MOVE_BPS: u32 = 4_000;
/// D-493 maintenance margin as a share of position notional.
pub const LAUNCH_MAINTENANCE_BPS: u32 = 4_800;
/// One launch position per account, with at most this much notional.
pub const LAUNCH_POSITION_CAP: Amount = 20_000 * crate::MINE;

const D224_MAX_WIN: Amount = 10_000 * crate::MINE;
/// P6: spread floor above the NDF busy bank move (45 + 45 = 90 bps > 80 bps).
const D224_MIN_SPREAD_BPS: u32 = 45;
/// P9: launch leverage ceiling.
const D224_MAX_LEVERAGE: u32 = 5;
/// P11/P16: starvation trigger floor and dust-margin floor (Fable V4.2 R18: lowered from 50 to 5 MINE).
const D224_MIN_STOP_TRIGGER: u32 = 25;
const D224_MIN_MARGIN: Amount = 5 * crate::MINE;
/// Minimum graduated SPOT pool MINE reserve required to activate the spot-PERP OI floor (R18).
pub const SPOT_PERP_OI_FLOOR_MIN_RESERVE: Amount = 5_000 * crate::MINE;
/// Floor on spot-referenced PERP OI cap once a graduated pool holds `>= 5,000 MINE` (R18).
pub const SPOT_PERP_OI_FLOOR: Amount = 250 * crate::MINE;
/// Rules v2 Day-0 NDF & Spot PERP depth OI floor (`50,000 MINE`) for active markets (PRRP-151).
pub const V2_PERP_DEPTH_OI_FLOOR: Amount = 50_000 * crate::MINE;
/// P12: 30-day cutoff with forced close before expiry.
const D224_MIN_CUTOFF_DAYS: u64 = 30;
/// B2: protected floor and tiered principal protection (0% < 500K, ≤ 50% < 750K).
const D224_MIN_FLOOR: Amount = 250_000 * crate::MINE;
const D224_TIER2_FROM: Amount = 500_000 * crate::MINE;
const D224_TIER3_FROM: Amount = 750_000 * crate::MINE;
/// B3: pool risk-policy launch ceilings and capacity floor.
const D224_MIN_CAPACITY: Amount = 250_000 * crate::MINE;
const D224_MAX_OBLIGATION_BPS: u32 = 300;
const D224_MAX_WINDOW_BPS: u32 = 2_000;
const D224_MAX_OPEN_BPS: u32 = 5_000;

/// Whether a pool's holder-share rule satisfies D-224 B2: 0% below 500K equity and at most
/// 50% below 750K equity so treasury principal is rebuilt before full distributions.
fn d224_share_ok(share: &ShareRule) -> bool {
    match share {
        ShareRule::Flat(rate) => rate.den > 0 && rate.num == 0,
        ShareRule::Tiered(edges) => {
            let mut has_zero_band = false;
            for edge in edges {
                if edge.rate.den == 0 {
                    return false;
                }
                if edge.from < D224_TIER2_FROM {
                    if edge.rate.num != 0 {
                        return false;
                    }
                    has_zero_band = true;
                } else if edge.from < D224_TIER3_FROM && edge.rate.num > edge.rate.den / 2 {
                    return false;
                }
            }
            has_zero_band
        }
    }
}

/// Checks every D-224 (as amended) launch bound against the listing manifest, product rules,
/// and hosting pool manifest before admission, re-admission, or pool amendment.
pub(crate) fn d224_bounds_ok(
    params: &crate::Params,
    source: PerpUnderlier,
    manifest: &NdfManifest,
    rules: &PerpRules,
    pool: &PoolManifest,
) -> bool {
    let transform_ok = match manifest.transform {
        MarkTransform::BandedLive { band_bps } => band_bps > 0 && band_bps <= D224_MAX_BAND_BPS,
        MarkTransform::WindowedStat {
            source: SampleSource::DailyCloses,
            window,
            stat: Stat::Median,
        } => window >= D224_MIN_MEDIAN_WINDOW,
        _ => false,
    };
    let bound_ok = matches!(
        manifest.liability_bound,
        LiabilityBound::ProportionalMaxWin {
            max_move_bps,
            max_win,
        } if max_move_bps > 0
            && max_move_bps <= D224_MAX_MOVE_BPS
            && max_win > 0
            && max_win <= D224_MAX_WIN
    );
    let cutoff_ok = match source {
        PerpUnderlier::Ndf => {
            manifest.expiry_admission_cutoff >= D224_MIN_CUTOFF_DAYS && rules.force_close_at_cutoff
        }
        PerpUnderlier::Spot(_) => true,
    };
    let risk = &pool.risk_policy;
    let dist = &pool.distribution_rule;
    let min_cap_ok = risk.min_capacity >= D224_MIN_CAPACITY
        || (params.perp_lp_target > 0
            && params.perp_k_min > 0
            && pool.business_id == PERP_BUSINESS_ID);
    transform_ok
        && bound_ok
        && !rules.allow_increase
        && manifest.entry_bps >= D224_MIN_SPREAD_BPS
        && manifest.exit_bps >= D224_MIN_SPREAD_BPS
        && manifest.max_leverage <= D224_MAX_LEVERAGE
        && rules.admission_stop_trigger >= D224_MIN_STOP_TRIGGER
        && rules.min_position_margin >= D224_MIN_MARGIN
        && cutoff_ok
        && dist.floor >= D224_MIN_FLOOR
        && d224_share_ok(&dist.share)
        && min_cap_ok
        && risk.obligation_bps <= D224_MAX_OBLIGATION_BPS
        && risk.long_obligation_bps <= D224_MAX_OBLIGATION_BPS
        && risk.window_bps <= D224_MAX_WINDOW_BPS
        && risk.open_bps <= D224_MAX_OPEN_BPS
}

/// Whether an exit paid the listing's exit spread (`spec.fills.exit`) or settled at an
/// unadjusted mark / kernel fixing with no exit spread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitSpread {
    /// Voluntary live close: `spec.fills.exit` charged `exit_bps` on `pos.notional`.
    Charged,
    /// Liquidation, expiry fixing, or cutoff force-close: no exit spread was charged.
    None,
}

/// The key of a position's row in `State::perp_open`: the ordered index that bounds the clock's
/// mark-driven work (§3.3). Longs carry `side` bit 0 and are liquidatable while
/// `mark <= boundary`; shorts carry bit 1 and are liquidatable while `mark >= boundary`.
pub type OpenKey = (ProductId, u32, u8, Amount, u64);

/// The bit a `FillSide` carries in the index key (§3.3).
fn side_bit(side: FillSide) -> u8 {
    match side {
        FillSide::Long => 0,
        FillSide::Short => 1,
    }
}

/// The item index a head-segment settlement's receipt records: clock work is no item's work.
const CLOCK_ITEM: u32 = u32::MAX;

// ===============================================================================================
// §3 — the records
// ===============================================================================================

/// The payout convention P5 selects (OPEN-DECISIONS.md P5 is `[OPEN]`): every equation that
/// prices a position — `boundary_of`, `pnl`, `settle_return`, `theoretical_max`/`worst_of` and
/// `fee_legs` — consumes the one the listing's rules name, and a listing that names none is
/// never honoured: admission, settlement and liquidation all refuse before mutation. There is
/// no default and no production arm; `LinearReturn` exists so the §10 suite can prove the
/// plumbing end to end on fixture values until the owner rules (PERP-PRODUCT §4.3, §9 P5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayoutConvention {
    /// §4.3's linear return: `floor(notional × |price − entry| / entry)`, the PRRP precedent —
    /// a test-fixture variant, not an owner ruling.
    LinearReturn,
}

/// The P1 issuance selection a listing declares: the `timing`/`basis` pair its positions'
/// obligations issue under. P2's `rate`/`curve` are pool-manifest economics (`IssuanceRule`),
/// not per-listing values, so they are not repeated here — what the listing must never do is
/// let the landed kernel's frozen-acceptance-basis behaviour pick economics by accident, so
/// the declared pair must equal the pool manifest's `issuance_rule.{timing,basis}` wherever
/// new exposure is admitted or re-accepted: listing admission, opens, restructures and
/// re-admission (a `PoolAdmin::Amend` that moves the rule stops those verbs until the
/// listing is re-admitted under a matching declaration). The live rule never gates an
/// exit: an obligation the pool already accepted terminates on the pool's own terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerpIssuance {
    /// When units mint — `IssuanceTiming`.
    pub timing: IssuanceTiming,
    /// What they mint on — `IssuanceBasis`.
    pub basis: IssuanceBasis,
}

/// The product-layer rules a listing stands on, beside the underlier's `NdfManifest` — every
/// value an [OPEN] the authority sets, none chosen here (§9's P1/P5/P6/P11/P16 homes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerpRules {
    /// P5: the payout convention every pricing equation consumes. `None` refuses admission —
    /// the owner has not ruled and no convention is a default.
    pub payout: Option<PayoutConvention>,
    /// P1: the issuance selection the listing declares. `None` refuses admission and every
    /// verb; a selection that is not the pool manifest's `issuance_rule.{timing,basis}`
    /// refuses admission and every verb that takes new exposure — never an accepted
    /// obligation's termination.
    pub issuance: Option<PerpIssuance>,
    /// P16: the least margin a position may post — the dust floor below which the work bound
    /// and the fee arithmetic would otherwise have to serve.
    pub min_position_margin: Amount,
    /// P11's product half: consecutive starved heads at or past this degrade the listing —
    /// opens refuse, drains continue (§6.5).
    pub admission_stop_trigger: u32,
    /// P6: the holding-charge accrual in basis points of `locked` per held block, folded into
    /// `PerpPosition.accrued` at every touch. Zero while P6 declares no charge.
    pub hold_bps: u32,
    /// P6: the settle-time fee legs, in basis points of `locked` — `payee_bps` to `payee`
    /// (a `Payable` leg) and `vault_bps` to the pool's vault. Amounts computable from the
    /// obligation's own `locked`, as §5.4 bounds.
    pub vault_bps: u32,
    /// See `vault_bps`.
    pub payee_bps: u32,
    /// The payee the `payee_bps` leg names; required when `payee_bps` is nonzero.
    pub payee: Option<PayeeRef>,
    /// P5 (D-224 amended): whether `PerpUserCall::Increase` is enabled on this listing.
    /// Launch disables `Increase` (`false`) because adding notional at an old entry prices
    /// new exposure off-market.
    pub allow_increase: bool,
    /// P12 (D-224 amended): whether entering the `expiry_admission_cutoff` window force-closes
    /// remaining open positions on the bound contract via the clock at the live/liquidation
    /// mark, eliminating the free option against the predictable 30-day-mean fixing.
    pub force_close_at_cutoff: bool,
}

/// One leveraged listing inside the PERP pool (§3.1): its manifest, the admission record it
/// passed under, the persisted observation windows, and the product-layer aggregates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerpMarket {
    /// The business pool the listing lives in — every market names the same one.
    pub business: BusinessId,
    /// The underlier adapter id (`NDF_UNDERLIER_ID` or `spot_underlier_id(asset)`).
    pub underlier: u32,
    /// Which passive AMM underlier this listing reads (`Ndf` or `Spot(asset)`; D-307).
    pub source: PerpUnderlier,
    /// The listing manifest the admission record was computed from — every field [OPEN].
    pub manifest: NdfManifest,
    /// The record the listing was admitted under — frozen; positions pin
    /// `record.admitted_leverage`, not a fresh re-check. Refreshed only by a successful
    /// re-admission (§6.5).
    pub record: AdmissionRecord,
    /// The product-layer open values (P6/P11/P16).
    pub rules: PerpRules,
    /// The listing's lifecycle — the underlier's `listing_state` for `live_contract`, plus
    /// the product's own starvation degradation (§6.5).
    pub state: ListingState,
    /// The underlier contract new positions bind to; rolled forward only while no bound
    /// positions remain (§7.4).
    pub live_contract: u32,
    /// The last mark `risk_mark` produced — the `LiquidateAtLastMark` source.
    pub last_mark: Option<Mark>,
    /// Whether the tracker's first-head adoption has run — the `Observer.seen` field made
    /// proven state (§3.4).
    pub seen: bool,
    /// Persisted observation windows: `samples` mirrors `forward.prices` with day and gap
    /// classification, `head_quotes` the `HeadPrices` window (§3.4).
    pub samples: Vec<DailySample>,
    /// See `samples`.
    pub head_quotes: Vec<HeadQuote>,
    /// Open interest per side: Σ `notional` of open positions.
    pub oi_long: Amount,
    /// See `oi_long`.
    pub oi_short: Amount,
    /// Σ `worst` over open positions — equals `biz_exposure[(business, product)]`.
    pub worst_sum: Amount,
    /// Open position count.
    pub positions: u32,
    /// Consecutive heads that ended with liquidation-bound work undone (§6.4).
    pub starved: u32,
    /// The §6.5 admission-stop latch: once `starved` reaches `admission_stop_trigger` the
    /// listing degrades and stays degraded — `state` alone cannot carry the latch because the
    /// clock rewrites it from `listing_state` every head, and a clean head must not silently
    /// re-open a starved listing. Cleared only by a successful `Readmit`.
    pub admission_stopped: bool,
}

/// One PERP position (§3.2): the product half of a pool obligation, keyed
/// `(business, obligation)` — the same pair that keys `s.biz_obligations`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerpPosition {
    /// The listing — `Obligation.product` and the `PerpMarket` key.
    pub market: ProductId,
    /// The underlier contract bound at open; immutable for the position's life (§7.4).
    pub contract: u32,
    /// Long or short.
    pub side: FillSide,
    /// The fill price paid at open: `fills.entry(side, mark)` at the head mark consumed.
    pub entry: Amount,
    /// `locked × leverage` at open, floored once. Frozen.
    pub notional: Amount,
    /// The leverage admitted at (≤ `record.admitted_leverage`).
    pub leverage: u32,
    /// The frozen liquidation boundary (§4.3): a long is liquidatable at `mark <= boundary`,
    /// a short at `mark >= boundary`. Recomputed only by a restructure.
    pub boundary: Amount,
    /// The head height the position's current terms opened at — the accrual base for
    /// `rules.hold_bps`.
    pub opened: u64,
    /// The listing rules version pinned at open — the `Obligation.policy_version` twin.
    pub rules_version: u32,
    /// Accrued charges against `returned` (§3.2's P6 home): explicit accruals folded in at
    /// restructure; the `hold_bps` part is computed lazily from `opened`.
    pub accrued: Amount,
    /// Flagged for settlement by a mark scan whose bound ran out (§3.3's dedup guard): the
    /// position settles on liquidation terms whoever asks — a close cannot escape the
    /// boundary price by racing a user verb (§4.2.2).
    pub settling: bool,
}

// ===============================================================================================
// The calls the block carries
// ===============================================================================================

/// What an account may ask the PERP product for (§2). Every variant is refuse-before-mutate in
/// the product handler before any pool call is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PerpUserCall {
    /// Open `margin × leverage` of exposure on `market` for `margin` MINE. `expect` is the
    /// caller's quoted fill — the `max_slippage_bps` guard rides it; `None` takes the head
    /// mark blind.
    Open {
        /// The listing.
        market: ProductId,
        /// Long or short.
        side: FillSide,
        /// The margin to escrow.
        margin: Amount,
        /// The leverage asked for.
        leverage: u32,
        /// The fill the order was quoted at.
        expect: Option<Amount>,
    },
    /// Restructure upward (§4.2.3): keep `entry`, add margin and notional.
    Increase {
        /// The obligation restructured.
        obligation: u64,
        /// Margin added on top of `locked`.
        add_margin: Amount,
        /// Notional added on top of `notional`.
        add_notional: Amount,
    },
    /// Restructure downward (§4.2.3): keep `entry`, reduce to the kept amounts.
    Reduce {
        /// The obligation restructured.
        obligation: u64,
        /// Margin re-escrowed.
        keep_margin: Amount,
        /// Notional kept.
        keep_notional: Amount,
    },
    /// Close the whole position at the exit fill; `expect` is `Open`'s slippage guard.
    Close {
        /// The obligation to close.
        obligation: u64,
        /// The exit fill the order was quoted at.
        expect: Option<Amount>,
    },
}

/// What the chain's own rules ask the PERP product for — the authority surface (§7.2, §6.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PerpCall {
    /// Admit a leveraged listing: the §8 battery must pass, then the pool registers the
    /// `ProductEntry` and this layer writes the `PerpMarket` leaf in the same transition.
    AdmitListing {
        /// The business pool — the first listing pins it for every later one.
        business: BusinessId,
        /// The product id the listing takes; `ProductId(NDF_UNDERLIER_ID)` for the launch
        /// listing (§2).
        product: ProductId,
        /// The underlier manifest — every [OPEN] value explicit.
        manifest: NdfManifest,
        /// The product-layer open values.
        rules: PerpRules,
        /// The authority's hash of the manifest and admission record — stored on the
        /// `ProductEntry` for provenance; the kernel does no hashing of its own.
        rules_hash: [u8; 32],
    },
    /// Admit a leveraged SPOT-underlier listing (D-307): references an active delivered SPOT
    /// pair (`EDGE/MINE`, `RAKE/MINE`, `MYTH/MINE`, `PERP/MINE`), perpetual (`contract = 0`).
    AdmitSpotListing {
        /// The business pool (canonically `PERP_BUSINESS_ID`).
        business: BusinessId,
        /// The product id the listing takes.
        product: ProductId,
        /// The delivered spot asset paired with MINE.
        asset: SpotAsset,
        /// The listing manifest — every value explicit.
        manifest: NdfManifest,
        /// The product-layer rules.
        rules: PerpRules,
        /// Authority provenance hash stored on `ProductEntry`.
        rules_hash: [u8; 32],
    },
    /// Re-admit a degraded listing: a fresh `admission_passed` over a fresh record, exactly
    /// as for initial admission (§6.5).
    Readmit {
        /// The listing.
        product: ProductId,
    },
}

/// Builds the `UnderlierSpec` matching `mkt.source` (`Ndf` or `Spot(asset)`).
fn spec_of(mkt: &PerpMarket, s: &State) -> UnderlierSpec {
    match mkt.source {
        PerpUnderlier::Ndf => UnderlierSpec::ndf(&mkt.manifest, s),
        PerpUnderlier::Spot(asset) => UnderlierSpec::spot(asset, &mkt.manifest, s),
    }
}

// ===============================================================================================
// §4.1 — the observation layer, made proven state
// ===============================================================================================

/// Whether the last `k` tracked samples equal the first `k` entries of `prices` — the
/// `Observer.suffix_matches` alignment the kernel's append-and-front-drain keeps.
fn suffix_matches(samples: &VecDeque<DailySample>, prices: &[Amount], k: u64) -> bool {
    let n = samples.len();
    samples
        .iter()
        .skip(n - k as usize)
        .map(|s| s.price)
        .eq(prices[..k as usize].iter().cloned())
}

/// The head's `Fwd*` effects only — the kinds the head segment can carry (`underlier.rs`'s
/// `head_forward_effect`): `FwdDay`, `FwdSettled`, `FwdListed`, `FwdStepped`, `FwdDeepened`,
/// `FwdFaulted` and the bank's `FwdTraded { None }`.
fn head_forward_effects(head_fx: &[Effect]) -> Vec<Effect> {
    head_fx
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::FwdDay { .. }
                    | Effect::FwdSettled { .. }
                    | Effect::FwdListed { .. }
                    | Effect::FwdStepped { .. }
                    | Effect::FwdDeepened { .. }
                    | Effect::FwdFaulted { .. }
            ) || matches!(e, Effect::FwdTraded { account: None, .. })
        })
        .cloned()
        .collect()
}

/// The `HeadPrices` window a manifest declares: its transform's `window` when it reads head
/// quotes, zero otherwise — the `Observer.head_window` equivalent.
fn head_window_of(manifest: &NdfManifest) -> usize {
    match manifest.transform {
        crate::underlier::MarkTransform::WindowedStat {
            source: crate::underlier::SampleSource::HeadPrices,
            window,
            ..
        } => window as usize,
        _ => 0,
    }
}

/// Clamps a spot-backed PERP mark to `±clamp_bps` around `reference` (`P0-2` daily clamp).
pub fn clamp_spot_mark(raw: Amount, reference: Amount, clamp_bps: u16) -> Amount {
    if clamp_bps == 0 || reference == 0 {
        return raw;
    }
    let delta = part(reference, u32::from(clamp_bps));
    raw.clamp(
        reference.saturating_sub(delta).max(1),
        reference.saturating_add(delta),
    )
}

fn merge_windows(s: &State, mkt: &mut PerpMarket, head_fx: &[Effect]) {
    if let PerpUnderlier::Spot(asset) = mkt.source {
        let live_price = s
            .spot_pools
            .get(&asset)
            .filter(|p| p.active)
            .and_then(crate::spot::spot_price);
        if let Some(raw_price) = live_price {
            let clamp_bps = s.params.perp_mark_daily_clamp_bps;
            if !mkt.seen {
                mkt.seen = true;
                mkt.samples.push(DailySample {
                    day: s.day,
                    price: raw_price,
                    height: s.height,
                    gap_filled: false,
                });
            } else if mkt.samples.last().is_none_or(|last| last.day < s.day) {
                let prev = mkt.samples.last().map_or(raw_price, |d| d.price);
                let clamped = clamp_spot_mark(raw_price, prev, clamp_bps);
                mkt.samples.push(DailySample {
                    day: s.day,
                    price: clamped,
                    height: s.height,
                    gap_filled: false,
                });
                while mkt.samples.len() > 30 {
                    mkt.samples.remove(0);
                }
            }
            let head_window = head_window_of(&mkt.manifest);
            if head_window > 0 {
                let anchor = mkt.samples.last().map_or(raw_price, |d| d.price);
                let clamped_head = clamp_spot_mark(raw_price, anchor, clamp_bps);
                mkt.head_quotes.push(HeadQuote {
                    height: s.height,
                    price: clamped_head,
                });
                while mkt.head_quotes.len() > head_window {
                    mkt.head_quotes.remove(0);
                }
            }
        }
        return;
    }
    let events = head_forward_effects(head_fx);
    let f = &s.forward;
    // `Observer::observe`'s `samples` maintenance, verbatim over the leaf's VecDeque-shaped
    // windows (underlier.rs:704-795).
    if !mkt.seen {
        mkt.seen = true;
        mkt.samples = f
            .prices
            .iter()
            .enumerate()
            .map(|(i, &price)| DailySample {
                day: f.day.saturating_sub(f.prices.len() as u64 - i as u64),
                price,
                height: s.height,
                gap_filled: true,
            })
            .collect();
    } else {
        let mut samples: VecDeque<DailySample> = mkt.samples.iter().cloned().collect();
        if events.iter().any(|e| matches!(e, Effect::FwdListed { .. })) {
            samples.clear();
        }
        if let Some(Effect::FwdDay { day: was, .. }) =
            events.iter().find(|e| matches!(e, Effect::FwdDay { .. }))
        {
            let was = *was;
            let window = s.params.forward.window_days as u64;
            let new_len = f.prices.len() as u64;
            let pushed = 1 + (f.day - 1 - was).min(window);
            let appended = pushed.min(new_len);
            let keep = new_len - appended;
            let mut k = (samples.len() as u64).min(keep);
            while k > 0 && !suffix_matches(&samples, &f.prices, k) {
                k -= 1;
            }
            while samples.len() as u64 > k {
                samples.pop_front();
            }
            for i in (k..keep).rev() {
                samples.push_front(DailySample {
                    day: (was + pushed).saturating_sub(new_len - i),
                    price: f.prices[i as usize],
                    height: s.height,
                    gap_filled: true,
                });
            }
            for i in keep..new_len {
                let j = pushed + i - new_len;
                samples.push_back(DailySample {
                    day: was + j,
                    price: f.prices[i as usize],
                    height: s.height,
                    gap_filled: j > 0,
                });
            }
        } else {
            let new_len = f.prices.len() as u64;
            let mut k = (samples.len() as u64).min(new_len);
            while k > 0 && !suffix_matches(&samples, &f.prices, k) {
                k -= 1;
            }
            while samples.len() as u64 > k {
                samples.pop_front();
            }
            for i in k..new_len {
                let day = samples
                    .back()
                    .map(|s| s.day + 1)
                    .unwrap_or_else(|| f.day.saturating_sub(new_len - i));
                samples.push_back(DailySample {
                    day,
                    price: f.prices[i as usize],
                    height: s.height,
                    gap_filled: true,
                });
            }
        }
        debug_assert_eq!(samples.len(), f.prices.len());
        mkt.samples = samples.into_iter().collect();
    }

    let head_window = head_window_of(&mkt.manifest);
    if head_window > 0 && s.forward_live() {
        let price = s.forward_price();
        mkt.head_quotes.push(HeadQuote {
            height: s.height,
            price,
        });
        while mkt.head_quotes.len() > head_window {
            mkt.head_quotes.remove(0);
        }
    }
}

/// The listing's `NdfObservation` rebuilt from `s` and the market's persisted windows — the
/// same authoritative set `Observer::observe` produces, minus its in-memory `latest`
/// (§4.1's table: every forward row, the standing `Settled` records, the derived reads).
fn observation_of(s: &State, mkt: &PerpMarket, events: Vec<Effect>) -> NdfObservation {
    if let PerpUnderlier::Spot(asset) = mkt.source {
        let pool = s.spot_pools.get(&asset);
        let raw_live_price = pool.filter(|p| p.active).and_then(crate::spot::spot_price);
        let live = raw_live_price.is_some();
        let reference = mkt
            .samples
            .last()
            .map(|d| d.price)
            .or(raw_live_price)
            .unwrap_or(0);
        let live_price = raw_live_price
            .map(|p| clamp_spot_mark(p, reference, s.params.perp_mark_daily_clamp_bps));
        return NdfObservation {
            height: s.height,
            contract: 0,
            open: live,
            day: s.day,
            opened_day: 0,
            started: live,
            floor: 0,
            set: 0,
            listed: reference,
            pool_buy: 0,
            pool_sell: 0,
            pot: 0,
            sets: 0,
            pool_in: pool.map_or(0, |p| p.mine_reserve),
            owed: 0,
            day_units: 0,
            day_mine: 0,
            prices: mkt.samples.iter().map(|d| d.price).collect(),
            samples: mkt.samples.clone(),
            head_quotes: mkt.head_quotes.clone(),
            last_price: 0,
            last_floor: 0,
            last_set: 0,
            depth_due: 0,
            depth_slice: 0,
            step_due: false,
            step_days: 0,
            steps: 0,
            doubled: false,
            bank: crate::state::FwdBank::default(),
            ending_done: false,
            settled: Vec::new(),
            events: Vec::new(),
            live,
            live_price,
            reference,
            underlier: spot_underlier_state(s, asset),
        };
    }
    let f = &s.forward;
    let live = s.forward_live();
    NdfObservation {
        height: s.height,
        contract: f.contract,
        open: f.open,
        day: f.day,
        opened_day: f.opened_day,
        started: f.started,
        floor: f.floor,
        set: f.set,
        listed: f.listed,
        pool_buy: f.pool_buy,
        pool_sell: f.pool_sell,
        pot: f.pot,
        sets: f.sets,
        pool_in: f.pool_in,
        owed: f.owed,
        day_units: f.day_units,
        day_mine: f.day_mine,
        prices: f.prices.clone(),
        samples: mkt.samples.clone(),
        head_quotes: mkt.head_quotes.clone(),
        last_price: f.last_price,
        last_floor: f.last_floor,
        last_set: f.last_set,
        depth_due: f.depth_due,
        depth_slice: f.depth_slice,
        step_due: f.step_due,
        step_days: f.step_days,
        steps: f.steps,
        doubled: f.doubled,
        bank: f.bank,
        ending_done: s.ending.done,
        settled: s.settled.iter().map(|(&c, &r)| (c, r)).collect(),
        events,
        live,
        live_price: live.then(|| s.forward_price()),
        reference: s.forward_reference(),
        underlier: underlier_state(s),
    }
}

// ===============================================================================================
// §4.3–4.4 — the margin equation, the boundary, the settle envelope
// ===============================================================================================

/// The frozen liquidation boundary (§4.3): `distance_bps = BPS/L − buffer`, floored; a long's
/// boundary sits `distance` below `entry`, a short's `distance` above. `None` when the
/// distance is not positive — admission bounds leverage below that point already. The shape
/// is the selected convention's: only `LinearReturn` has one, and it is the §4.3 distance
/// form derived from `pnl`'s linear return and the `buffer_bps` maintenance requirement.
fn boundary_of(
    entry: Amount,
    side: FillSide,
    leverage: u32,
    buffer_bps: u32,
    conv: PayoutConvention,
) -> Option<Amount> {
    match conv {
        PayoutConvention::LinearReturn => {
            let distance = (BPS / leverage as Amount).checked_sub(buffer_bps as Amount)?;
            let factor = match side {
                FillSide::Long => BPS - distance,
                FillSide::Short => BPS + distance,
            };
            Some(mul_div(entry, factor, BPS))
        }
    }
}

/// The position's P&L magnitude at `price` under `conv`: whether it is a profit, and the
/// magnitude — `notional × |price − entry| / entry`, floored once, for `LinearReturn`.
fn pnl(
    conv: PayoutConvention,
    side: FillSide,
    notional: Amount,
    entry: Amount,
    price: Amount,
) -> (bool, Amount) {
    match conv {
        PayoutConvention::LinearReturn => {
            let profit = match side {
                FillSide::Long => price > entry,
                FillSide::Short => price < entry,
            };
            let mag =
                checked_mul_div(notional, entry.abs_diff(price), entry).unwrap_or(Amount::MAX);
            (profit, mag)
        }
    }
}

/// The terminal `returned` (§4.4): `clamp(locked + pnl(exit) − accrued, 0, locked + worst)` —
/// written with saturating arithmetic so a gap beyond the worst case still clamps at zero.
fn settle_return(
    conv: PayoutConvention,
    locked: Amount,
    worst: Amount,
    accrued: Amount,
    pos: &PerpPosition,
    exit: Amount,
) -> Amount {
    let (profit, mag) = pnl(conv, pos.side, pos.notional, pos.entry, exit);
    let raw = if profit {
        locked.saturating_add(mag)
    } else {
        locked.saturating_sub(mag)
    };
    raw.saturating_sub(accrued)
        .min(locked.saturating_add(worst))
}

/// A position's theoretical maximum win (§4.4) under `conv`: `notional` times the span to the
/// units' cap — `quote_cap − entry` for a long, `entry − quote_floor` (absent reading as
/// zero) for a short — floored once. `None` when the product does not fit an `Amount`.
fn theoretical_max(
    conv: PayoutConvention,
    spec: &UnderlierSpec,
    entry: Amount,
    side: FillSide,
    notional: Amount,
) -> Option<Amount> {
    match conv {
        PayoutConvention::LinearReturn => {
            let span = match side {
                FillSide::Long => spec.units.quote_cap.saturating_sub(entry),
                FillSide::Short => entry.saturating_sub(spec.units.quote_floor.unwrap_or(0)),
            };
            checked_mul_div(notional, span, entry)
        }
    }
}

/// The `worst` an `AcceptTerms` charges (§4.2.1/§4.4) under `conv`: the theoretical maximum,
/// capped by `liability_bound` (`MaxWinPerPosition` or D-224's `ProportionalMaxWin`).
fn worst_of(
    conv: PayoutConvention,
    spec: &UnderlierSpec,
    entry: Amount,
    side: FillSide,
    notional: Amount,
) -> Option<Amount> {
    if entry == 0 {
        return None;
    }
    match spec.budgets.liability_bound {
        LiabilityBound::MaxWinPerPosition(cap) => {
            // For real-size longs, `theoretical_max` to `PRICE_MOST` overflows `u128`; the
            // finite per-position cap strictly bounds the liability.
            let t = theoretical_max(conv, spec, entry, side, notional).unwrap_or(Amount::MAX);
            Some(t.min(cap))
        }
        LiabilityBound::ProportionalMaxWin {
            max_move_bps,
            max_win,
        } => {
            let t = theoretical_max(conv, spec, entry, side, notional).unwrap_or(Amount::MAX);
            Some(t.min(part(notional, max_move_bps)).min(max_win))
        }
        _ => theoretical_max(conv, spec, entry, side, notional),
    }
}

/// Entry spread charged at open (D-224 P1/P2): `floor(notional * entry_bps / 10_000)`.
fn entry_spread(spec: &UnderlierSpec, notional: Amount) -> Amount {
    part(notional, spec.fills.entry_bps)
}

/// Exit spread charged on a voluntary fill-priced exit (D-224 P1/P2):
/// `floor(notional * exit_bps / 10_000)`.
fn exit_spread(spec: &UnderlierSpec, notional: Amount) -> Amount {
    part(notional, spec.fills.exit_bps)
}

/// The accrued charges a position's `returned` bears at `height` (§3.2's P6 home): the
/// leaf's `accrued` plus the lazily-evaluated `hold_bps` charge since `opened`, floored once.
fn accrued_of(mkt: &PerpMarket, pos: &PerpPosition, locked: Amount, height: u64) -> Amount {
    add(
        pos.accrued,
        part(locked, mkt.rules.hold_bps)
            .saturating_mul(height.saturating_sub(pos.opened) as Amount),
    )
}

/// The §5.4 fee legs a settle emits under `conv`: `payee_bps` of `locked` to the declared
/// payee and `vault_bps` of `locked` to the pool's vault, each capped so
/// `returned + Σfees ≤ locked + worst` — and vault legs (`payee: None`) additionally capped
/// to remaining forfeited escrow so profitable or small-loss closes never violate RAKE's
/// escrow-only vault leg rule (`biz::settle`).
fn fee_legs(
    conv: PayoutConvention,
    mkt: &PerpMarket,
    locked: Amount,
    worst: Amount,
    returned: Amount,
    free_backing: Amount,
) -> Vec<FeeLeg> {
    let _ = conv;
    let mut room = add(locked, worst).saturating_sub(returned);
    let mut escrow_left = locked.saturating_sub(returned);
    let mut legs = Vec::new();
    if let Some(payee) = mkt.rules.payee {
        // Fable V4.2 R19: payee legs require funded cash (`escrow_left + free_backing`). Cap
        // against available cash so winners' closes never revert with `PoolNotFunded` on a
        // zero-bankroll or queued PERP vault.
        let cash_room = add(escrow_left, free_backing);
        let amount = part(locked, mkt.rules.payee_bps).min(room).min(cash_room);
        if amount > 0 {
            room -= amount;
            escrow_left = escrow_left.saturating_sub(amount);
            legs.push(FeeLeg {
                payee: Some(payee),
                amount,
            });
        }
    }
    if mkt.rules.vault_bps > 0 && room > 0 && escrow_left > 0 {
        let amount = part(locked, mkt.rules.vault_bps).min(room).min(escrow_left);
        if amount > 0 {
            legs.push(FeeLeg {
                payee: None,
                amount,
            });
        }
    }
    legs
}

// ===============================================================================================
// The joins
// ===============================================================================================

/// The `(business, obligation)` of the position `obligation` names — the perp position leaf
/// it joins, found in the one PERP pool's namespace (§2: `business` is implied).
fn find_position(s: &State, obligation: u64) -> Option<(BusinessId, PerpPosition)> {
    s.perp_positions
        .iter()
        .find(|((_, n), _)| *n == obligation)
        .map(|((b, _), pos)| (*b, *pos))
}

/// The index key a position carries (§3.3).
fn open_key(pos: &PerpPosition, obligation: u64) -> OpenKey {
    (
        pos.market,
        pos.contract,
        side_bit(pos.side),
        pos.boundary,
        obligation,
    )
}

/// Write the position's index row, or remove it — the index is the liquidation queue (§3.3).
fn index_write(s: &mut State, pos: &PerpPosition, obligation: u64) {
    s.perp_open.insert(open_key(pos, obligation), ());
}

/// Remove `pos`'s index row.
fn index_remove(s: &mut State, pos: &PerpPosition, obligation: u64) {
    s.perp_open.remove(&open_key(pos, obligation));
}

/// The listing's selected payout convention — `None` while P5 is unruled. Every pricing
/// path refuses on `None`; there is no default (OPEN-DECISIONS.md P5 `[OPEN]`).
fn conv_of(mkt: &PerpMarket) -> Option<PayoutConvention> {
    mkt.rules.payout
}

/// Whether the listing's declared P1 selection is what the pool's live manifest would
/// execute — `issuance_rule.{timing,basis}` must equal the declaration. This gates only
/// the paths that admit or re-accept exposure (open, restructure, re-admission): an
/// amendment that moves the rule stops new exposure until the listing is re-admitted
/// under a matching declaration, while an obligation already accepted terminates on the
/// pool's own terms regardless — the live rule is never read on an exit path.
fn issuance_ok(s: &State, mkt: &PerpMarket) -> bool {
    let (Some(sel), Some(pool)) = (mkt.rules.issuance, s.biz_pools.get(&mkt.business)) else {
        return false;
    };
    let rule = &pool.manifest.issuance_rule;
    sel.timing == rule.timing && sel.basis == rule.basis
}

/// One position's full termination (§4.2.2/§7.1): `SettleActivity` on the pool terms, then the
/// product leaf, the index row and the market aggregates out — one transition either way.
#[allow(clippy::too_many_arguments)]
fn terminate(
    s: &mut State,
    mkt: &mut PerpMarket,
    b: BusinessId,
    obligation: u64,
    exit: Amount,
    exit_spread_mode: ExitSpread,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    // P5/P1 before anything moves: an unselected listing settles nothing. Only the
    // declaration's presence is checked — termination honours an obligation the pool
    // already accepted, so a later amendment of the pool's live issuance rule cannot
    // strand it; the live rule gates admission, never an exit.
    let Some(conv) = conv_of(mkt) else {
        return Err(Refusal::PerpShut);
    };
    if mkt.rules.issuance.is_none() {
        return Err(Refusal::PerpShut);
    }
    let ob = s
        .biz_obligations
        .get(&(b, obligation))
        .copied()
        .ok_or(Refusal::ObligationSettled)?;
    let pos = s
        .perp_positions
        .get(&(b, obligation))
        .copied()
        .ok_or(Refusal::ObligationSettled)?;
    let accrued = accrued_of(mkt, &pos, ob.locked, s.height);
    let returned = settle_return(conv, ob.locked, ob.worst, accrued, &pos, exit);
    let free_backing = s
        .biz_pools
        .get(&b)
        .map_or(0, |p| p.backing.saturating_sub(p.queue_debt));
    let fees = fee_legs(conv, mkt, ob.locked, ob.worst, returned, free_backing);
    let spec = spec_of(mkt, s);
    let spread_fee = match exit_spread_mode {
        ExitSpread::Charged => add(ob.basis, exit_spread(&spec, pos.notional)),
        ExitSpread::None => ob.basis,
    };
    // V5.1: actual protocol fees paid to the vault = entry spread + exit spread + funding paid + vault fee legs.
    let pre_accrued_return = settle_return(conv, ob.locked, ob.worst, 0, &pos, exit);
    let funding_paid = pre_accrued_return.saturating_sub(returned);
    let vault_fee: Amount = fees
        .iter()
        .filter(|l| l.payee.is_none())
        .fold(0, |acc, l| add(acc, l.amount));
    let settled_basis = add(add(spread_fee, funding_paid), vault_fee);
    biz::settle_with_basis(
        s,
        b,
        item,
        obligation,
        returned,
        &fees,
        None,
        settled_basis,
        fx,
    )?;
    index_remove(s, &pos, obligation);
    s.perp_positions.remove(&(b, obligation));
    match pos.side {
        FillSide::Long => mkt.oi_long = sub(mkt.oi_long, pos.notional),
        FillSide::Short => mkt.oi_short = sub(mkt.oi_short, pos.notional),
    }
    mkt.worst_sum = sub(mkt.worst_sum, ob.worst);
    mkt.positions = mkt.positions.saturating_sub(1);
    fx.push(Effect::PerpSettled {
        business: b,
        obligation,
        market: pos.market,
        contract: pos.contract,
        side: pos.side,
        entry: pos.entry,
        exit,
        returned,
    });
    Ok(())
}

/// One obligation's open: the pool's `accept` and the product leaf/index/aggregates in the
/// same transition (§4.2.1 steps 5–6). Every refusal runs before this is called.
#[allow(clippy::too_many_arguments)]
fn open_position(
    s: &mut State,
    mkt: &mut PerpMarket,
    product: ProductId,
    b: BusinessId,
    who: AccountId,
    side: FillSide,
    entry: Amount,
    notional: Amount,
    leverage: u32,
    boundary: Amount,
    margin: Amount,
    worst: Amount,
    basis: Amount,
    accrued: Amount,
    contract: u32,
) -> Result<u64, Refusal> {
    let terms = AcceptTerms {
        locked: margin,
        worst,
        // P1/P2 (D-224): under ExpectedCost, `basis` is the round-trip spread charged on
        // this notional; under SettledLoss, `biz::settle` ignores `basis` and reads realized loss.
        basis,
        basis_frac: 0,
        // B3's settlement-odds class: a leveraged obligation is a long-odds claim — its
        // `worst` can exceed its `locked` — so every PERP obligation prices at
        // `long_obligation_bps`, which the pool manifest declares beside `obligation_bps`.
        long: true,
    };
    let id = biz::accept(s, b, who, product, terms)?;
    let rules_version = s
        .biz_obligations
        .get(&(b, id))
        .map(|ob| ob.policy_version)
        .unwrap_or(0);
    let pos = PerpPosition {
        market: product,
        contract,
        side,
        entry,
        notional,
        leverage,
        boundary,
        opened: s.height,
        rules_version,
        accrued,
        settling: false,
    };
    s.perp_positions.insert((b, id), pos);
    index_write(s, &pos, id);
    match side {
        FillSide::Long => mkt.oi_long = add(mkt.oi_long, notional),
        FillSide::Short => mkt.oi_short = add(mkt.oi_short, notional),
    }
    mkt.worst_sum = add(mkt.worst_sum, worst);
    mkt.positions = mkt.positions.saturating_add(1);
    Ok(id)
}

/// Write `mkt` back under `product`.
fn put_market(s: &mut State, product: ProductId, mkt: PerpMarket) {
    s.perp_markets.insert(product, mkt);
}

// ===============================================================================================
// §4.2 — the user verbs
// ===============================================================================================

/// The account's active MINE/USDC launch position, if any.
pub fn launch_position(s: &State, who: AccountId) -> Option<(u64, &PerpPosition, Amount)> {
    s.perp_positions
        .iter()
        .find_map(|(&(business, id), position)| {
            if business != crate::PERP_BUSINESS_ID || position.market != ProductId(1) {
                return None;
            }
            let escrow = s.biz_obligations.get(&(business, id))?;
            (escrow.account == who).then_some((id, position, escrow.locked))
        })
}

/// The `Open` verb (§4.2.1): listing gates, the head mark, the slippage guard, the margin and
/// budget bounds, then the pool's `accept` and the product leaf in one transition.
fn open(
    s: &mut State,
    who: AccountId,
    market: ProductId,
    side: FillSide,
    margin: Amount,
    leverage: u32,
    expect: Option<Amount>,
) -> Result<(), Refusal> {
    let Some(mkt) = s.perp_markets.get(&market).cloned() else {
        return Err(Refusal::NoSuchProduct);
    };
    if mkt.state != ListingState::Active {
        return Err(Refusal::PerpShut);
    }
    // P5/P1 before any price is read: an unselected listing opens nothing, and an open is
    // new exposure — the declared pair must equal the pool's live issuance rule.
    let Some(conv) = conv_of(&mkt) else {
        return Err(Refusal::PerpShut);
    };
    if !issuance_ok(s, &mkt)
        || s.biz_pools.get(&mkt.business).is_none_or(|p| {
            !d224_bounds_ok(&s.params, mkt.source, &mkt.manifest, &mkt.rules, &p.manifest)
        })
    {
        return Err(Refusal::PerpShut);
    }
    let spec = spec_of(&mkt, s);
    // New positions bind the contract that is live now — a stale pointer means the market's
    // clock has not rolled yet and the listing is not `Active` here either. Continuous G3
    // depth must also hold at open time.
    if (mkt.source == PerpUnderlier::Ndf && mkt.live_contract != s.forward.contract)
        || !spec.accepts_new_positions(s)
        || !crate::underlier::g3_depth(&spec, s)
    {
        return Err(Refusal::PerpShut);
    }
    let obs = observation_of(s, &mkt, Vec::new());
    let Some(m) = spec.risk_mark(&obs, s.height) else {
        return Err(Refusal::PerpShut);
    };
    let entry = spec.fills.entry(side, m.price);
    // The fill-vs-quote bound (§4.2.1 step 2): `|fill − expect| ≤ expect × max_slippage_bps`.
    if let Some(e) = expect {
        if entry.abs_diff(e) > part(e, spec.fills.max_slippage_bps) {
            return Err(Refusal::PerpTerms);
        }
    }
    if leverage == 0 || leverage > mkt.record.admitted_leverage || entry == 0 {
        return Err(Refusal::PerpTerms);
    }
    // Fable V4.2 R15: enforce <= 2x leverage unconditionally pre-Big-Bang under settled profile.
    if !s.ending.done
        && (s.quoting_vault.enabled || s.params.forward.cap_gross_payout_at_twice_margin)
        && leverage > 2
    {
        return Err(Refusal::PerpTerms);
    }
    let notional = margin
        .checked_mul(leverage as Amount)
        .ok_or(Refusal::PerpTerms)?;
    if margin < mkt.rules.min_position_margin
        || margin > spec.budgets.max_position_margin
        || notional > spec.budgets.max_position_notional
    {
        return Err(Refusal::PerpTerms);
    }
    // The launch market's 200k MINE per-side budget and 50 MINE minimum margin bound
    // this lookup to at most 8,000 open positions across both sides.
    if s.params.forward.cap_gross_payout_at_twice_margin
        && mkt.source == PerpUnderlier::Ndf
        && mkt.manifest.liquidation_buffer_bps == LAUNCH_MAINTENANCE_BPS
        && (notional > LAUNCH_POSITION_CAP || launch_position(s, who).is_some())
    {
        return Err(Refusal::PerpTerms);
    }
    let oi_side = match side {
        FillSide::Long => mkt.oi_long,
        FillSide::Short => mkt.oi_short,
    };
    if add(oi_side, notional) > spec.budgets.market_budget {
        return Err(Refusal::PerpTerms);
    }
    if s.params.perp_oi_cap_bps_of_depth > 0 {
        let mut depth_oi_cap = match mkt.source {
            PerpUnderlier::Ndf => {
                let depth = add(add(s.forward.maker, s.forward.pot), s.forward.bank.mine)
                    .max(s.forward.pool_in)
                    .max(s.params.forward.depth_least);
                part(depth, s.params.perp_oi_cap_bps_of_depth as u32)
            }
            PerpUnderlier::Spot(asset) => {
                let reserve = s.spot_pools.get(&asset).map_or(0, |p| p.mine_reserve);
                let raw = part(reserve, s.params.perp_oi_cap_bps_of_depth as u32);
                // Fable V4.2 R18: floor spot-PERP OI cap at 250 MINE once pool >= 5,000 MINE.
                if reserve >= SPOT_PERP_OI_FLOOR_MIN_RESERVE {
                    raw.max(SPOT_PERP_OI_FLOOR)
                } else {
                    raw
                }
            }
        };
        if s.rules_version >= 2 {
            depth_oi_cap = depth_oi_cap.max(V2_PERP_DEPTH_OI_FLOOR);
        }
        if add(add(mkt.oi_long, mkt.oi_short), notional) > depth_oi_cap {
            return Err(Refusal::PerpTerms);
        }
    }
    let Some(worst) = worst_of(conv, &spec, entry, side, notional) else {
        return Err(Refusal::PerpTerms);
    };
    if add(mkt.worst_sum, worst) > spec.budgets.max_liability {
        return Err(Refusal::PerpTerms);
    }
    let Some(boundary) = boundary_of(
        entry,
        side,
        leverage,
        mkt.record.liquidation_buffer_bps,
        conv,
    ) else {
        return Err(Refusal::PerpTerms);
    };
    let basis = match mkt.rules.issuance.map(|i| i.basis) {
        Some(IssuanceBasis::ExpectedCost | IssuanceBasis::CumulativeCurve) => {
            entry_spread(&spec, notional)
        }
        _ => margin,
    };
    let mut mkt = mkt;
    let contract = mkt.live_contract;
    let business = mkt.business;
    open_position(
        s, &mut mkt, market, business, who, side, entry, notional, leverage, boundary, margin,
        worst, basis, 0, contract,
    )?;
    put_market(s, market, mkt);
    Ok(())
}

/// The `Close` verb (§4.2.2): a flagged position settles on liquidation terms at the
/// liquidation mark source; a live one at the exit fill over the head mark — an absent mark
/// refuses the verb only, the clock still owns termination.
fn close(
    s: &mut State,
    who: AccountId,
    obligation: u64,
    expect: Option<Amount>,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some((b, pos)) = find_position(s, obligation) else {
        return Err(Refusal::ObligationSettled);
    };
    let ob = s
        .biz_obligations
        .get(&(b, obligation))
        .copied()
        .ok_or(Refusal::ObligationSettled)?;
    if ob.account != who {
        return Err(Refusal::NotAllowed);
    }
    let mut mkt = s
        .perp_markets
        .get(&pos.market)
        .cloned()
        .ok_or(Refusal::NoSuchProduct)?;
    // P5/P1 before any price is read: an unselected listing settles nothing. The live
    // issuance rule does not gate a close — an accepted obligation is terminal work, not
    // new exposure, so an amendment since its open cannot strand it.
    if conv_of(&mkt).is_none() || mkt.rules.issuance.is_none() {
        return Err(Refusal::PerpShut);
    }
    let spec = spec_of(&mkt, s);
    let obs = observation_of(s, &mkt, Vec::new());
    let mark = spec.risk_mark(&obs, s.height);
    let (exit, exit_spread_mode) = if spec.contract_settled(&obs, pos.contract) {
        // R1: a position whose contract settled pays at the kernel's fixing only — a user
        // close cannot re-price terminal work at a live mark (§7.3).
        match spec.fixing(&obs, pos.contract) {
            Some(fix) => (fix, ExitSpread::None),
            None => return Err(Refusal::PerpShut),
        }
    } else if pos.settling {
        // The liquidation settlement (§4.2.2 step 2, §4.5): the observed mark unadjusted —
        // or under `LiquidateAtLastMark` the frozen `last_mark`; a suspended market with no
        // mark refuses the verb only.
        match mark.map(|m| m.price).or(match spec.mark.stale_liq_policy {
            StaleLiqPolicy::LiquidateAtLastMark => mkt.last_mark.map(|m| m.price),
            StaleLiqPolicy::SuspendLiquidation => None,
        }) {
            Some(at) => (at, ExitSpread::None),
            None => return Err(Refusal::PerpShut),
        }
    } else {
        let Some(m) = mark else {
            return Err(Refusal::PerpShut);
        };
        let fill = spec.fills.exit(pos.side, m.price);
        if let Some(e) = expect {
            if fill.abs_diff(e) > part(e, spec.fills.max_slippage_bps) {
                return Err(Refusal::PerpTerms);
            }
        }
        (fill, ExitSpread::Charged)
    };
    terminate(s, &mut mkt, b, obligation, exit, exit_spread_mode, item, fx)?;
    put_market(s, pos.market, mkt);
    Ok(())
}

/// The restructure pair (§4.2.3): one transaction carrying an intermediate `SettleActivity`
/// and a re-`accept`, atomic by a probe on the exact post-settle state — if the pair cannot
/// land whole, the verb refuses with the pool's own refusal and no leaf moves.
fn restructure(
    s: &mut State,
    who: AccountId,
    obligation: u64,
    plan: Restructure,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some((b, pos)) = find_position(s, obligation) else {
        return Err(Refusal::ObligationSettled);
    };
    let ob = s
        .biz_obligations
        .get(&(b, obligation))
        .copied()
        .ok_or(Refusal::ObligationSettled)?;
    if ob.account != who {
        return Err(Refusal::NotAllowed);
    }
    let mut mkt = s
        .perp_markets
        .get(&pos.market)
        .cloned()
        .ok_or(Refusal::NoSuchProduct)?;
    // A flagged or terminal-contract position cannot restructure: its settlement is the
    // clock's or the fixing's (R1), never a fresh pair of terms.
    if pos.settling {
        return Err(Refusal::PerpShut);
    }
    // P5 (D-224 amended): Increase is disabled unless the listing explicitly enables it.
    if matches!(plan, Restructure::Increase { .. }) && !mkt.rules.allow_increase {
        return Err(Refusal::PerpShut);
    }
    let spec = spec_of(&mkt, s);
    let obs = observation_of(s, &mkt, Vec::new());
    if spec.contract_settled(&obs, pos.contract) {
        return Err(Refusal::PerpShut);
    }
    // Issue 05: restructuring re-accepts an obligation and cannot bypass a degraded,
    // admission-stopped, below-depth, stale-contract, or past-cutoff listing.
    if mkt.state != ListingState::Active
        || (mkt.source == PerpUnderlier::Ndf && mkt.live_contract != s.forward.contract)
        || !spec.accepts_new_positions(s)
        || !crate::underlier::g3_depth(&spec, s)
    {
        return Err(Refusal::PerpShut);
    }
    // P5/P1 before any price is read: an unselected listing restructures nothing, and a
    // restructure re-accepts the obligation under fresh terms — new exposure, so the live
    // issuance rule gates it.
    let Some(conv) = conv_of(&mkt) else {
        return Err(Refusal::PerpShut);
    };
    if !issuance_ok(s, &mkt)
        || s.biz_pools.get(&mkt.business).is_none_or(|p| {
            !d224_bounds_ok(&s.params, mkt.source, &mkt.manifest, &mkt.rules, &p.manifest)
        })
    {
        return Err(Refusal::PerpShut);
    }
    let accrued = accrued_of(&mkt, &pos, ob.locked, s.height);

    // The kept leg's terms, computed from the frozen `entry` — never repriced (§4.2.3).
    let (returned, locked_new, notional_new) = match plan {
        Restructure::Increase {
            add_margin,
            add_notional,
        } => {
            if spec.risk_mark(&obs, s.height).is_none() {
                return Err(Refusal::PerpShut);
            }
            let locked_new = ob
                .locked
                .checked_add(add_margin)
                .ok_or(Refusal::PerpTerms)?;
            let notional_new = pos
                .notional
                .checked_add(add_notional)
                .ok_or(Refusal::PerpTerms)?;
            (ob.locked, locked_new, notional_new)
        }
        Restructure::Reduce {
            keep_margin,
            keep_notional,
        } => {
            if keep_notional >= pos.notional || keep_margin > ob.locked {
                return Err(Refusal::PerpTerms);
            }
            let Some(m) = spec.risk_mark(&obs, s.height) else {
                return Err(Refusal::PerpShut);
            };
            let exit_fill = spec.fills.exit(pos.side, m.price);
            let (profit, mag) = pnl(conv, pos.side, pos.notional, pos.entry, exit_fill);
            // `floor(pnl × closed / notional)` — the closed fraction's P&L, signed.
            let realised =
                checked_mul_div(mag, pos.notional - keep_notional, pos.notional).unwrap_or(mag);
            let returned = if profit {
                ob.locked.saturating_add(realised)
            } else {
                ob.locked.saturating_sub(realised)
            };
            (returned, keep_margin, keep_notional)
        }
    };
    // `returned ≥ keep_margin`, checked before dispatch (§4.2.3) — else the re-accept cannot
    // fund the kept leg.
    if returned < locked_new {
        return Err(Refusal::PerpTerms);
    }
    let leverage_new = if locked_new == 0 || notional_new % locked_new != 0 {
        return Err(Refusal::PerpTerms);
    } else {
        notional_new / locked_new
    };
    let leverage_new = u32::try_from(leverage_new).unwrap_or(u32::MAX);
    if leverage_new == 0 || leverage_new > mkt.record.admitted_leverage {
        return Err(Refusal::PerpTerms);
    }
    if locked_new < mkt.rules.min_position_margin
        || locked_new > spec.budgets.max_position_margin
        || notional_new > spec.budgets.max_position_notional
    {
        return Err(Refusal::PerpTerms);
    }
    // Issue 05: enforce side `market_budget` replacing old notional (not double-counting).
    let oi_side = match pos.side {
        FillSide::Long => mkt.oi_long,
        FillSide::Short => mkt.oi_short,
    };
    if add(sub(oi_side, pos.notional), notional_new) > spec.budgets.market_budget {
        return Err(Refusal::PerpTerms);
    }
    let Some(worst_new) = worst_of(conv, &spec, pos.entry, pos.side, notional_new) else {
        return Err(Refusal::PerpTerms);
    };
    if add(sub(mkt.worst_sum, ob.worst), worst_new) > spec.budgets.max_liability {
        return Err(Refusal::PerpTerms);
    }
    let Some(boundary_new) = boundary_of(
        pos.entry,
        pos.side,
        leverage_new,
        mkt.record.liquidation_buffer_bps,
        conv,
    ) else {
        return Err(Refusal::PerpTerms);
    };
    let returned = returned.min(add(ob.locked, ob.worst));
    // P1/P2 (D-224 amended): settle only the spread actually charged on the closed portion
    // (prorated unminted entry spread + exit spread on the closed slice), and carry only the
    // remaining unminted entry spread on the kept slice so neither Reduce churn nor a later
    // spread-free exit can ever over-mint.
    let (settled_basis, basis_new) = if ob.issuance_rule.timing == IssuanceTiming::AtAccept {
        (0, 0)
    } else {
        match (&plan, ob.issuance_rule.basis) {
            (
                Restructure::Reduce { keep_notional, .. },
                IssuanceBasis::ExpectedCost | IssuanceBasis::CumulativeCurve,
            ) => {
                let closed_notional = sub(pos.notional, *keep_notional);
                let kept_basis =
                    checked_mul_div(ob.basis, *keep_notional, pos.notional).unwrap_or(0);
                let closed_entry_basis = sub(ob.basis, kept_basis);
                let settled = add(closed_entry_basis, exit_spread(&spec, closed_notional));
                (settled, kept_basis)
            }
            (
                Restructure::Increase { .. },
                IssuanceBasis::ExpectedCost | IssuanceBasis::CumulativeCurve,
            ) => (0, ob.basis),
            _ => (ob.basis, 0),
        }
    };
    let terms_new = AcceptTerms {
        locked: locked_new,
        worst: worst_new,
        basis: basis_new,
        basis_frac: 0,
        long: true,
    };
    // Refuse-before-mutate without cloning `State`: verify both the fee-free settle and the
    // subsequent re-accept against the exact post-settle pool ledger and account balances.
    biz::check_restructure_pair(s, b, who, obligation, returned, pos.market, terms_new)?;
    biz::settle_with_basis(
        s,
        b,
        item,
        obligation,
        returned,
        &[],
        None,
        settled_basis,
        fx,
    )?;
    index_remove(s, &pos, obligation);
    s.perp_positions.remove(&(b, obligation));
    let id = biz::accept_restructured(s, b, who, pos.market, terms_new, ob.worst)?;
    let rules_version = s
        .biz_obligations
        .get(&(b, id))
        .map(|o| o.policy_version)
        .unwrap_or(0);
    let pos_new = PerpPosition {
        market: pos.market,
        contract: pos.contract,
        side: pos.side,
        entry: pos.entry,
        notional: notional_new,
        leverage: leverage_new,
        boundary: boundary_new,
        opened: s.height,
        rules_version,
        accrued,
        settling: false,
    };
    s.perp_positions.insert((b, id), pos_new);
    index_write(s, &pos_new, id);
    match pos.side {
        FillSide::Long => mkt.oi_long = add(sub(mkt.oi_long, pos.notional), notional_new),
        FillSide::Short => mkt.oi_short = add(sub(mkt.oi_short, pos.notional), notional_new),
    }
    mkt.worst_sum = add(sub(mkt.worst_sum, ob.worst), worst_new);
    put_market(s, pos.market, mkt);
    Ok(())
}

/// The restructure the verb asked for.
enum Restructure {
    /// `Increase { add_margin, add_notional }`.
    Increase {
        add_margin: Amount,
        add_notional: Amount,
    },
    /// `Reduce { keep_margin, keep_notional }`.
    Reduce {
        keep_margin: Amount,
        keep_notional: Amount,
    },
}

/// `TxBody::Perp`'s dispatch (`apply::carry_out`): the account the transaction acts for, its
/// item index, and one of the §4.2 verbs — every refusal before any pool call.
pub(crate) fn tx(
    s: &mut State,
    who: AccountId,
    call: &PerpUserCall,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match call {
        PerpUserCall::Open {
            market,
            side,
            margin,
            leverage,
            expect,
        } => open(s, who, *market, *side, *margin, *leverage, *expect),
        PerpUserCall::Increase {
            obligation,
            add_margin,
            add_notional,
        } => restructure(
            s,
            who,
            *obligation,
            Restructure::Increase {
                add_margin: *add_margin,
                add_notional: *add_notional,
            },
            item,
            fx,
        ),
        PerpUserCall::Reduce {
            obligation,
            keep_margin,
            keep_notional,
        } => restructure(
            s,
            who,
            *obligation,
            Restructure::Reduce {
                keep_margin: *keep_margin,
                keep_notional: *keep_notional,
            },
            item,
            fx,
        ),
        PerpUserCall::Close { obligation, expect } => close(s, who, *obligation, *expect, item, fx),
    }
}

// ===============================================================================================
// §7.2/§6.5 — the chain's own verbs
// ===============================================================================================

/// `ChainInput::Perp`'s dispatch (`apply::chain`): listing admission and re-admission through
/// the §8 battery; the `AdmitProduct` registration lands in the same transition.
pub(crate) fn admin(
    s: &mut State,
    item: u32,
    call: &PerpCall,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match call {
        PerpCall::AdmitListing {
            business,
            product,
            manifest,
            rules,
            rules_hash,
        } => admit(
            s,
            *business,
            *product,
            PerpUnderlier::Ndf,
            manifest,
            rules,
            *rules_hash,
            item,
            fx,
        ),
        PerpCall::AdmitSpotListing {
            business,
            product,
            asset,
            manifest,
            rules,
            rules_hash,
        } => admit(
            s,
            *business,
            *product,
            PerpUnderlier::Spot(*asset),
            manifest,
            rules,
            *rules_hash,
            item,
            fx,
        ),
        PerpCall::Readmit { product } => readmit(s, *product, item, fx),
    }
}

/// A listing's admission (§7.2, extended in D-307 for SPOT underliers): every gate of
/// `check_admission` must pass; the pool's `AdmitProduct` registers the entry and the market leaf
/// is written — all or nothing.
#[allow(clippy::too_many_arguments)]
fn admit(
    s: &mut State,
    business: BusinessId,
    product: ProductId,
    source: PerpUnderlier,
    manifest: &NdfManifest,
    rules: &PerpRules,
    rules_hash: [u8; 32],
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.perp_markets.contains_key(&product) {
        return Err(Refusal::PoolAdmission);
    }
    let Some(pool) = s.biz_pools.get(&business) else {
        return Err(Refusal::NoSuchPool);
    };
    // The product serves the one PERP pool (§2): every later listing names the first's.
    if s.perp_markets.iter().any(|(_, m)| m.business != business) {
        return Err(Refusal::PoolAdmission);
    }
    // P5/P1 (OPEN-DECISIONS.md): a listing the owner has not ruled on is never admitted —
    // no payout convention and no issuance selection means no economics to honour, and no
    // default is invented. The declared issuance pair must also be the pool manifest's own
    // `issuance_rule.{timing,basis}`: the listing acknowledges the economics it trades
    // under rather than letting the frozen-acceptance-basis behaviour choose silently.
    if rules.payout.is_none() {
        return Err(Refusal::PoolAdmission);
    }
    let Some(sel) = rules.issuance else {
        return Err(Refusal::PoolAdmission);
    };
    {
        let rule = &pool.manifest.issuance_rule;
        if sel.timing != rule.timing || sel.basis != rule.basis {
            return Err(Refusal::PoolAdmission);
        }
    }
    if rules.payee_bps > 0 && rules.payee.is_none() {
        return Err(Refusal::BadParam);
    }
    // Pre-Big-Bang leverage ceiling (`01-liquidity-bootstrap` #5): <= 2× until Big Bang.
    if !s.ending.done
        && (s.quoting_vault.enabled || s.params.forward.cap_gross_payout_at_twice_margin)
        && manifest.max_leverage > 2
    {
        return Err(Refusal::BadParam);
    }
    // Protocol vault listing gate: when the shared vault is active, every listed PERP market
    // must be registered with its per-market inventory cap.
    if s.quoting_vault.enabled {
        crate::quoting_vault::ensure_can_deploy(
            s,
            crate::quoting_vault::QuotedMarket::Perp(product),
            0,
        )?;
    }
    // D-224 (as amended): enforce launch bounds on the listing manifest, product rules, and
    // hosting pool manifest (including any queued amendment) at admission rather than leaving
    // them to fixtures alone.
    if !d224_bounds_ok(&s.params, source, manifest, rules, &pool.manifest)
        || pool
            .pending_amend
            .as_ref()
            .is_some_and(|(_, next)| !d224_bounds_ok(&s.params, source, manifest, rules, next))
    {
        return Err(Refusal::PoolAdmission);
    }
    let spec = match source {
        PerpUnderlier::Ndf => UnderlierSpec::ndf(manifest, s),
        PerpUnderlier::Spot(asset) => UnderlierSpec::spot(asset, manifest, s),
    };
    let underlier = match source {
        PerpUnderlier::Ndf => NDF_UNDERLIER_ID,
        PerpUnderlier::Spot(asset) => spot_underlier_id(asset),
    };
    // G8: `committed` is the sum of other listings' `market_budget` on this pool.
    let committed: Amount = s
        .perp_markets
        .values()
        .filter(|m| m.business == business)
        .fold(0, |acc, m| add(acc, m.manifest.market_budget));
    if !admission_passed(&spec, s, committed) {
        return Err(Refusal::PoolAdmission);
    }
    // The product entry — open, deferred-funded claims, the authority's rules hash (§5.1).
    biz::admin(
        s,
        business,
        item,
        biz::PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product,
                claim_style: ClaimStyle::DeferredFunded,
                open: true,
                rules_hash,
                attribution: AttributionFormat::Settlement,
            },
        },
        fx,
    )?;
    let mut mkt = PerpMarket {
        business,
        underlier,
        source,
        manifest: *manifest,
        record: spec.admission,
        rules: *rules,
        state: ListingState::Degraded,
        live_contract: spec.admission.admitted_contract,
        last_mark: None,
        seen: false,
        samples: Vec::new(),
        head_quotes: Vec::new(),
        oi_long: 0,
        oi_short: 0,
        worst_sum: 0,
        positions: 0,
        starved: 0,
        admission_stopped: false,
    };
    // The tracker adopts the standing windows at admission — the leaf begins with exactly
    // the observation state the gates measured.
    merge_windows(s, &mut mkt, &[]);
    let obs = observation_of(s, &mkt, Vec::new());
    mkt.last_mark = spec.risk_mark(&obs, s.height);
    mkt.state = spec.listing_state(&obs, mkt.live_contract);
    put_market(s, product, mkt);
    fx.push(Effect::PerpAdmitted { business, product });
    Ok(())
}

/// A degraded listing's re-admission (§6.5): a fresh `admission_passed`, the record it
/// measures refreshed on the leaf, `starved` cleared.
fn readmit(
    s: &mut State,
    product: ProductId,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let _ = item;
    let Some(mut mkt) = s.perp_markets.get(&product).cloned() else {
        return Err(Refusal::NoSuchProduct);
    };
    if mkt.state != ListingState::Degraded {
        return Err(Refusal::PoolNotActive);
    }
    // Re-admission is under the same terms admission required: a pool amendment that moved
    // the issuance rule leaves the listing un-admittable until the terms match again.
    if conv_of(&mkt).is_none() || !issuance_ok(s, &mkt) {
        return Err(Refusal::PoolAdmission);
    }
    let spec = spec_of(&mkt, s);
    let Some(pool) = s.biz_pools.get(&mkt.business) else {
        return Err(Refusal::NoSuchPool);
    };
    if !d224_bounds_ok(&s.params, mkt.source, &mkt.manifest, &mkt.rules, &pool.manifest)
        || pool.pending_amend.as_ref().is_some_and(|(_, next)| {
            !d224_bounds_ok(&s.params, mkt.source, &mkt.manifest, &mkt.rules, next)
        })
    {
        return Err(Refusal::PoolAdmission);
    }
    let committed: Amount = s
        .perp_markets
        .iter()
        .filter(|(p, m)| **p != product && m.business == mkt.business)
        .fold(0, |acc, (_, m)| add(acc, m.manifest.market_budget));
    if !admission_passed(&spec, s, committed) {
        return Err(Refusal::PoolAdmission);
    }
    // Roll the pointer the same rule the clock keeps (§7.4): only while no bound positions
    // remain, and only onto the underlier's own current contract.
    if mkt.source == PerpUnderlier::Ndf
        && underlier_state(s) == UnderlierState::Open
        && mkt.live_contract != s.forward.contract
        && !s
            .perp_open
            .iter()
            .any(|((m, c, ..), _)| *m == product && *c == mkt.live_contract)
    {
        mkt.live_contract = s.forward.contract;
    }
    mkt.record = spec.admission;
    mkt.starved = 0;
    mkt.admission_stopped = false;
    let obs = observation_of(s, &mkt, Vec::new());
    mkt.state = spec.listing_state(&obs, mkt.live_contract);
    let business = mkt.business;
    put_market(s, product, mkt);
    fx.push(Effect::PerpAdmitted { business, product });
    Ok(())
}

// ===============================================================================================
// §7.1 — the product clock
// ===============================================================================================

/// The head-segment work (§7.1): per live market in `ProductId` order — merge the head's
/// `Fwd*` effects into the persisted windows, take the mark, run the liquidation and expiry
/// drains inside `max_liquidations_per_block`, keep `starved`, apply the admission stop.
/// `fx` carries the head segment's effects so far; this block's perp effects append to it.
pub(crate) fn clock(s: &mut State, fx: &mut Vec<Effect>) {
    if s.perp_markets.is_empty() {
        return;
    }
    let head_fx = fx.clone();
    let products: Vec<ProductId> = s.perp_markets.keys().copied().collect();
    for product in products {
        let mut mkt = s.perp_markets.get(&product).cloned().unwrap();
        merge_windows(s, &mut mkt, &head_fx);
        let spec = spec_of(&mkt, s);
        let events = head_forward_effects(&head_fx);
        let obs = observation_of(s, &mkt, events);
        let mark = spec.risk_mark(&obs, s.height);
        if mark.is_some() {
            mkt.last_mark = mark;
        }
        // §7.4: `live_contract` moves forward only while no bound positions remain.
        if mkt.source == PerpUnderlier::Ndf
            && obs.underlier == UnderlierState::Open
            && mkt.live_contract != obs.contract
            && !s
                .perp_open
                .iter()
                .any(|((m, c, ..), _)| *m == product && *c == mkt.live_contract)
        {
            mkt.live_contract = obs.contract;
        }
        // Continuous G3 depth check (Issue 05 / PERP-PRODUCT §8): below `min_depth` degrades
        // the listing so opens/restructures refuse while drains continue.
        let base = spec.listing_state(&obs, mkt.live_contract);
        let base = if base == ListingState::Active && !crate::underlier::g3_depth(&spec, s) {
            ListingState::Degraded
        } else {
            base
        };
        mkt.state = if mkt.admission_stopped && base == ListingState::Active {
            ListingState::Degraded
        } else {
            base
        };
        let mut remaining = mkt.manifest.max_liquidations_per_block;
        let mut undone = 0u32;

        let business = mkt.business;
        // The liquidation scan (§3.3/§6.4) + P12 cutoff force-close: only while the bound
        // contract is unsettled — a settled contract's positions are the expiry drain's,
        // priced at the fixing (R1).
        let live_settled = spec.contract_settled(&obs, mkt.live_contract);
        if !live_settled {
            let cutoff_forced = mkt.rules.force_close_at_cutoff
                && spec.bound_expiry_day(s, mkt.live_contract).is_some()
                && !spec.accepts_new_positions(s);
            let liq_mark = mark.map(|m| m.price).or(match spec.mark.stale_liq_policy {
                StaleLiqPolicy::LiquidateAtLastMark => mkt.last_mark.map(|m| m.price),
                StaleLiqPolicy::SuspendLiquidation => None,
            });
            if let Some(at) = liq_mark {
                // Candidates in settle order: longs by descending boundary (worst first),
                // then shorts by ascending boundary — flagged/cutoff positions ride the same order.
                let mut order: Vec<u64> = Vec::new();
                for side in [0u8, 1u8] {
                    let mut entries: Vec<(Amount, u64)> = s
                        .perp_open
                        .iter()
                        .filter(|((m, c, sb, ..), _)| {
                            *m == product && *c == mkt.live_contract && *sb == side
                        })
                        .filter_map(|((_, _, _, boundary, ob_id), _)| {
                            let pos = s.perp_positions.get(&(mkt.business, *ob_id))?;
                            if cutoff_forced
                                || pos.settling
                                || (side == 0 && *boundary >= at)
                                || (side == 1 && *boundary <= at)
                            {
                                Some((*boundary, *ob_id))
                            } else {
                                None
                            }
                        })
                        .collect();
                    if side == 0 {
                        entries.sort_by(|a, b| b.cmp(a));
                    } else {
                        entries.sort();
                    }
                    order.extend(entries.into_iter().map(|(_, ob)| ob));
                }
                for obligation in order.iter() {
                    if remaining > 0 {
                        remaining = remaining.saturating_sub(1);
                        // A settle that cannot land is undone work like any other: it
                        // counts toward `starved`, never vanishes.
                        if terminate(
                            s,
                            &mut mkt,
                            business,
                            *obligation,
                            at,
                            ExitSpread::None,
                            CLOCK_ITEM,
                            fx,
                        )
                        .is_err()
                        {
                            undone = undone.saturating_add(1);
                        }
                    } else {
                        if let Some(pos) = s.perp_positions.get_mut(&(business, *obligation)) {
                            pos.settling = true;
                        }
                        undone = undone.saturating_add(1);
                    }
                }
            }
        }

        // The expiry drain (§7.1 step 4): every settled contract's `(market, contract)`
        // prefix drains in index order, each at `spec.fixing` — the kernel's settled price.
        let contracts: Vec<u32> = {
            let mut seen: Vec<u32> = Vec::new();
            for (m, c, ..) in s.perp_open.keys() {
                if *m == product && !seen.contains(c) {
                    seen.push(*c);
                }
            }
            seen.sort_unstable();
            seen
        };
        for contract in contracts {
            if !spec.contract_settled(&obs, contract) {
                continue;
            }
            let keys: Vec<u64> = s
                .perp_open
                .iter()
                .filter(|((m, c, ..), _)| *m == product && *c == contract)
                .map(|((_, _, _, _, ob), _)| *ob)
                .collect();
            if keys.is_empty() {
                continue;
            }
            let Some(fixing) = spec.fixing(&obs, contract) else {
                // Bound positions with no kernel fixing to settle at is undone terminal
                // work: it starves the listing rather than silently waiting forever.
                undone = undone.saturating_add(keys.len() as u32);
                continue;
            };
            for obligation in keys {
                if remaining > 0 {
                    remaining = remaining.saturating_sub(1);
                    if terminate(
                        s,
                        &mut mkt,
                        business,
                        obligation,
                        fixing,
                        ExitSpread::None,
                        CLOCK_ITEM,
                        fx,
                    )
                    .is_err()
                    {
                        undone = undone.saturating_add(1);
                    }
                } else {
                    undone = undone.saturating_add(1);
                }
            }
        }

        // §6.4–6.5 & P11 (D-224 amended): `starved` counts heads that ended with work undone;
        // at the trigger the listing latches degraded — opens refuse while drains keep running.
        // Once the backlog drains completely (`undone == 0` and no remaining settling or
        // expired-contract positions), the latch auto-clears so recovery needs no manual call.
        let has_settling_backlog = s.perp_positions.iter().any(|((b, _), pos)| {
            *b == business
                && pos.market == product
                && (pos.settling || spec.contract_settled(&obs, pos.contract))
        });
        if undone > 0 {
            mkt.starved = mkt.starved.saturating_add(1);
        } else {
            mkt.starved = 0;
            if mkt.admission_stopped && !has_settling_backlog {
                mkt.admission_stopped = false;
            }
        }
        if mkt.starved >= mkt.rules.admission_stop_trigger && mkt.rules.admission_stop_trigger > 0 {
            mkt.admission_stopped = true;
        }
        mkt.state = if mkt.admission_stopped && base == ListingState::Active {
            ListingState::Degraded
        } else {
            base
        };
        put_market(s, product, mkt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biz::{Rate, TierEdge};

    fn tiered_mid(rate: Rate) -> ShareRule {
        ShareRule::Tiered(vec![
            TierEdge {
                from: 0,
                rate: Rate { num: 0, den: 1 },
            },
            TierEdge {
                from: D224_TIER2_FROM,
                rate,
            },
            TierEdge {
                from: D224_TIER3_FROM,
                rate: Rate { num: 1, den: 1 },
            },
        ])
    }

    #[test]
    fn d224_share_ok_exact_at_u128_max_boundaries() {
        // Odd denominator `u128::MAX`: `u128::MAX / 2` is strictly < 50% (allowed),
        // while `u128::MAX / 2 + 1` and `u128::MAX` exceed 50% (must refuse without overflow).
        assert!(d224_share_ok(&tiered_mid(Rate {
            num: u128::MAX / 2,
            den: u128::MAX,
        })));
        assert!(!d224_share_ok(&tiered_mid(Rate {
            num: u128::MAX / 2 + 1,
            den: u128::MAX,
        })));
        assert!(!d224_share_ok(&tiered_mid(Rate {
            num: u128::MAX,
            den: u128::MAX,
        })));

        // Even denominator `u128::MAX - 1`: exact 50% is allowed; 50% + 1 ulp is refused.
        let even_den = u128::MAX - 1;
        assert!(d224_share_ok(&tiered_mid(Rate {
            num: even_den / 2,
            den: even_den,
        })));
        assert!(!d224_share_ok(&tiered_mid(Rate {
            num: even_den / 2 + 1,
            den: even_den,
        })));

        // Zero denominator is never accepted.
        assert!(!d224_share_ok(&ShareRule::Flat(Rate { num: 0, den: 0 })));
        assert!(!d224_share_ok(&tiered_mid(Rate { num: 0, den: 0 })));
    }
}
