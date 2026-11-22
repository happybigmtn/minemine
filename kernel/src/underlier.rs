//! The underlier reference interface (`docs/build/UNDERLIER.md`): the record every leveraged
//! listing binds to, the read of the kernel's authoritative observation set the listing feeds
//! on, the closed set of risk-mark transforms, the underlier and listing lifecycle maps, and
//! the admission gates a listing passes before leverage is offered.
//!
//! This module only reads. The underlier — today the MINE/USDC launch-price NDF of
//! `crate::forward` — is written by `crate::apply` and nothing here. No path below reaches the
//! forward's pot, the maker's inventory, the bank's funds, `RuleAccount::MarketReserve`,
//! casino backing, EDGE or staker vaults: that is §9's segregation, asserted by construction
//! (§10 G9) — the interface takes `&State` and returns values, and there is no write path.
//!
//! **The observation point (§4.1).** An observation is the state at the head of a block —
//! after `forward::clock` and `forward::end` and before any item of the block — never
//! anything a transaction of the block moved. `Observer::observe` takes a `State` captured
//! at that point and the block's effects. `Observer::observe_block` produces that point
//! itself by applying the block with its items stripped: the head segment is a function of
//! the state and the block's height, time and seed, never of its items, and the only
//! `Fwd*` effects a head can carry are the clock-emitted kinds. Item-driven `FwdTraded`
//! (account trades) and `FwdPaid` are not head effects and are ignored here.
//!
//! **Staleness and dedup (§4.1).** `(height, source)` identifies an observation; only a
//! strictly newer head updates the tracker, so replaying a block cannot apply a mark update
//! twice. An observation whose height is more than `max_obs_age_blocks` behind the head the
//! mark is evaluated at is absent, not stale-usable — the filter applies to the head
//! observation itself and to every sample a windowed stat reads.
//!
//! **Rounding.** The kernel's way — down, once. `BandedLive`'s band, entry and exit prices
//! and the G5 gap bound all divide once and floor; a windowed mean is `forward::mean`, the
//! kernel's own floored mean with its floor boundary; a median is the lower middle of the
//! sorted window, an actual sample, never interpolated.

use crate::effect::Effect;
use crate::forward;
use crate::input::BlockInputs;
use crate::num::{checked_mul_div, part, Amount, BPS};
use crate::params::PRICE_ONE;
use crate::spot;
use crate::state::{FwdBank, Settled, State};
use crate::types::{BusinessId, SpotAsset};
use std::collections::VecDeque;

// ===============================================================================================
// §3 — the record
// ===============================================================================================

/// What the underlier is (§2; extended in D-307 for delivered SPOT AMM pairs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlierKind {
    /// A non-deliverable forward with a kernel-settled fixing — the MINE/USDC NDF of
    /// `crate::forward`.
    Ndf,
    /// A delivered drop-token/MINE spot AMM (`crate::spot`): EDGE/MINE, RAKE/MINE, MYTH/MINE,
    /// PERP/MINE. Perpetual (`contract = 0`), priced at `PRICE_ONE` scale (`10^18`).
    Spot(SpotAsset),
    /// A prediction market; must supply a deterministic native outcome and a cancellation
    /// rule at admission. None exists yet.
    Prediction,
}

/// The contract/outcome series a listing reads (§3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesBinding {
    /// The forward's contract sequence: the open `Forward.contract` and its successors
    /// until the end of incubation. `first` is the earliest contract the listing may bind
    /// positions to — the contract current at admission.
    ForwardSequence {
        /// The first admissible contract number.
        first: u32,
    },
    /// A perpetual delivered spot AMM pair (`spot.rs`, D-307): never expires (`contract = 0`).
    SpotPerpetual {
        /// The drop token paired with MINE.
        asset: SpotAsset,
    },
    /// A named prediction outcome series; the market's own manifest gives the binding,
    /// the outcome space and the void rule.
    PredictionSeries {
        /// The series' identity inside the prediction market.
        series_id: u32,
    },
}

/// The asset and unit every payout is made in (§3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettlementAsset {
    /// MINE at 10^-18, the kernel `Amount` convention.
    Mine,
}

/// Quote and settlement units (§3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitsSpec {
    /// What one unit of the quote means, as a rational denominator pair — for the NDF the
    /// price reads `10^-12` USDC per MINE.
    pub quote_unit_num: Amount,
    /// The denominator of `quote_unit_num`.
    pub quote_unit_den: Amount,
    /// The asset every payout is made in.
    pub settlement_asset: SettlementAsset,
    /// The contract's current floor: a moving observation, recorded at admission (§4).
    pub quote_floor: Option<Amount>,
    /// `forward::PRICE_MOST`: caps every recorded price.
    pub quote_cap: Amount,
}

/// How a listing's windowed stats treat the samples `close_days` fills across a block gap
/// (§4.1). The samples are real kernel closes either way, but a windowed stat over
/// gap-filled samples is a claim about one quote repeated; the manifest says which reading
/// it uses. [OPEN]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapSamples {
    /// Gap-filled samples count as observed closes.
    CountAsObserved,
    /// Gap-filled samples are not samples of the source at all.
    Exclude,
}

/// The authoritative observation set and its validity bounds (§4, §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservationSpec {
    /// An observation more than this many blocks behind the current head is absent,
    /// never stale-usable. [OPEN]
    pub max_obs_age_blocks: u64,
    /// The reading windowed stats take of `close_days` fills. [OPEN]
    pub gap_samples: GapSamples,
}

/// One underlier's standing record, written at admission and immutable while any listing
/// or position bound to it is open (§3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnderlierSpec {
    /// Stable identity. `1` is the MINE/USDC launch-price NDF; `0` is never valid.
    pub underlier_id: u32,
    /// What the underlier is.
    pub kind: UnderlierKind,
    /// The contract/outcome series observations are read from (§3.1).
    pub series: SeriesBinding,
    /// Quote and settlement units (§3.2).
    pub units: UnitsSpec,
    /// The authoritative observation set and its validity bounds (§4).
    pub observations: ObservationSpec,
    /// The live risk-mark contract (§6).
    pub mark: MarkSpec,
    /// Entry/exit pricing and slippage (§7).
    pub fills: FillSpec,
    /// Expiry, terminal fixing, void and inactive behaviour (§8).
    pub lifecycle: LifecycleSpec,
    /// Maximum liability and exposure budgets (§9).
    pub budgets: BudgetSpec,
    /// The admission-gate record standing when leverage was enabled (§10).
    pub admission: AdmissionRecord,
}

// ===============================================================================================
// §6 — the mark contract
// ===============================================================================================

/// Which authoritative series a `WindowedStat` reads (§6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleSource {
    /// `forward.prices`: closed daily samples, at most `window_days` of them, oldest
    /// first — the kernel's own window.
    DailyCloses,
    /// Head-of-block live quotes, one per observed live head.
    HeadPrices,
}

/// A statistic over a sample series (§6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stat {
    /// Plain mean, rounded down once.
    Mean,
    /// The lower middle of the sorted window — an actual sample, never interpolated.
    Median,
}

/// The closed set of risk-mark transforms (§6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkTransform {
    /// `mark = live price` — the head-of-block `forward_price()`, valid only while
    /// `forward_live()`.
    Identity,
    /// `mark = forward_reference()` — the last closed day, or `listed` before the first.
    Reference,
    /// `mark =` the live price clamped to within `band_bps` of the reference.
    BandedLive {
        /// The clamp distance from the reference, in basis points of it.
        band_bps: u32,
    },
    /// `mark = stat` over the last `window` samples of `source`, after the listing's
    /// staleness and gap rules have filtered the series.
    WindowedStat {
        /// The authoritative series the stat reads.
        source: SampleSource,
        /// The most recent samples counted.
        window: u32,
        /// The statistic applied.
        stat: Stat,
    },
}

/// What margin enforcement does while the mark is absent (§6). New opens refuse either
/// way. [OPEN]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleLiqPolicy {
    /// Liquidate at the last published mark.
    LiquidateAtLastMark,
    /// Suspend liquidation until a mark returns.
    SuspendLiquidation,
}

/// The live risk-mark contract (§6): exactly one transform and its parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkSpec {
    /// The transform.
    pub transform: MarkTransform,
    /// What margin enforcement does with no mark. [OPEN]
    pub stale_liq_policy: StaleLiqPolicy,
    /// The most liquidations evaluated per block. [OPEN]
    pub max_liquidations_per_block: u32,
}

/// A risk mark (§5): the listing's authoritative price, derived, published with the height
/// of the observation it was computed from — the dedup key for mark updates (§4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    /// The mark's value in quote units (`10^-12` USDC per MINE for the NDF).
    pub price: Amount,
    /// The height of the head observation the mark consumed.
    pub height: u64,
}

// ===============================================================================================
// §7 — fills
// ===============================================================================================

/// Which side of a leveraged position a fill prices (§7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillSide {
    /// Pays the ask side of the spread.
    Long,
    /// Receives the bid side of the spread.
    Short,
}

/// Entry/exit pricing and slippage (§7). Every value is a manifest field — never the
/// underlier's own `swap_fee_bps`. Fills themselves are the next lane's; this is the
/// pricing rule they consume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FillSpec {
    /// `entry = mark × (1 + entry_bps / 10_000)` for a long, mirrored for a short. [OPEN]
    pub entry_bps: u32,
    /// `exit = mark × (1 − exit_bps / 10_000)`, mirrored. [OPEN]
    pub exit_bps: u32,
    /// The bound on `|fill − mark quoted at order time|` past which the order refuses.
    /// [OPEN]
    pub max_slippage_bps: u32,
}

impl FillSpec {
    /// The entry price of `side` at `mark` (§7), rounded down once.
    pub fn entry(&self, side: FillSide, mark: Amount) -> Amount {
        match side {
            FillSide::Long => mark.saturating_add(part(mark, self.entry_bps)),
            FillSide::Short => mark.saturating_sub(part(mark, self.entry_bps)),
        }
    }

    /// The exit price of `side` at `mark` (§7), mirrored, rounded down once.
    pub fn exit(&self, side: FillSide, mark: Amount) -> Amount {
        match side {
            FillSide::Long => mark.saturating_sub(part(mark, self.exit_bps)),
            FillSide::Short => mark.saturating_add(part(mark, self.exit_bps)),
        }
    }
}

// ===============================================================================================
// §8 — lifecycle
// ===============================================================================================

/// The underlier's own state, mapped from the forward's lifecycle (§8.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlierState {
    /// `forward_live()` is true: a contract is open with a formed pool.
    Open,
    /// `open == false`, the last `FwdSettled` landed and no successor `FwdListed` has —
    /// or the contract is listed but its pool cannot form (a listing retrying daily, per
    /// the L3 precedent). Also the state before the first contract ever lists.
    BetweenContracts,
    /// `forward::end` has run: the final `FwdSettled` landed and no successor can ever
    /// list.
    Terminal,
}

/// Where a terminal fixing or a `FixAt` void settlement is read: a kernel record, never
/// recomputed (§5, §8.3; `docs/build/NDF-FIXING-FINDING.md` rule 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixingSource {
    /// `Settled.price` / `FwdSettled.price` of the bound contract — the NDF's `S`.
    SettledContract,
    /// Perpetual spot AMM underlier: no contract expiry fixing (exits price at live mark / fill).
    Perpetual,
}

/// What a position pays when a series voids (§8.3). [OPEN per underlier]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoidSettlement {
    /// Every position is refunded what it posted.
    Refund,
    /// Every position settles at the fixing `source` names.
    FixAt {
        /// The kernel-native record the fixing is read from.
        source: FixingSource,
    },
}

/// Expiry, terminal fixing, void and inactive behaviour (§8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleSpec {
    /// How long before a bound expiry the listing stops accepting positions (§8.3); for
    /// the NDF the unit is forward-days, the contract's own. [OPEN]
    pub expiry_admission_cutoff: u64,
    /// The terminal fixing's source.
    pub fixing: FixingSource,
    /// The underlier's native void rule where one exists — `None` for the NDF, which has
    /// no void path: a listed contract always settles. [OPEN per underlier]
    pub void_settlement: Option<VoidSettlement>,
}

/// A listing's lifecycle state, per bound contract (§8.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListingState {
    /// Mark present, underlier `Open`, bound contract unsettled.
    Active,
    /// Mark absent or underlier inactive: opens refuse; liquidation behaviour is the
    /// listing's `stale_liq_policy`.
    Degraded,
    /// The bound contract's `FwdSettled` landed: positions settle at the fixing.
    Settled,
    /// The series ended (`forward::end` ran).
    Terminated,
    /// The underlier's native void rule fired — reachable only where a kind has one; the
    /// NDF never voids.
    Void,
}

/// The underlier's state at a head, mapped per §8.1.
pub fn underlier_state(s: &State) -> UnderlierState {
    if s.forward_live() {
        UnderlierState::Open
    } else if s.ending.done {
        UnderlierState::Terminal
    } else {
        UnderlierState::BetweenContracts
    }
}

/// Stable `underlier_id` for a delivered SPOT pair (disjoint from `0` and `NDF_UNDERLIER_ID = 1`).
pub fn spot_underlier_id(asset: SpotAsset) -> u32 {
    match asset {
        SpotAsset::Edge => 2,
        SpotAsset::Biz(crate::types::business_ids::RAKE) => 3,
        SpotAsset::Biz(crate::types::business_ids::MYTH) => 4,
        SpotAsset::Biz(crate::types::business_ids::PERP) => 5,
        SpotAsset::Biz(BusinessId(n)) => 100u32.saturating_add(n),
    }
}

/// The state of a delivered SPOT AMM underlier at head `s`.
pub fn spot_underlier_state(s: &State, asset: SpotAsset) -> UnderlierState {
    match s.spot_pools.get(&asset) {
        Some(p) if p.active && p.mine_reserve > 0 && p.token_reserve > 0 => UnderlierState::Open,
        _ => UnderlierState::BetweenContracts,
    }
}

/// Upper quote cap for SPOT underliers at `PRICE_ONE` scale (1 billion MINE per drop token).
pub const SPOT_PRICE_MOST: Amount = 1_000_000_000 * PRICE_ONE;

// ===============================================================================================
// §9 — budgets
// ===============================================================================================

/// The mechanism bounding a listing's worst-case liability (§9) — required: a linear
/// leveraged payout is not self-bounding. [OPEN]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiabilityBound {
    /// Each position's winnings are capped at this MINE amount.
    MaxWinPerPosition(Amount),
    /// Open interest is capped at this amount.
    MaxOpenInterest(Amount),
    /// The payout shape itself bounds the liability.
    BoundedPayout,
    /// Proportional-plus-cap bound (D-224 amended P5/P8):
    /// `worst = min(theoretical_max, floor(notional * max_move_bps / 10_000), max_win)`.
    ProportionalMaxWin {
        /// Maximum favourable move covered as basis points of notional (e.g. 4_000 = 40%).
        max_move_bps: u32,
        /// Absolute MINE cap per position.
        max_win: Amount,
    },
}

/// Maximum liability and exposure budgets (§9). Every value is [OPEN].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetSpec {
    /// The most the listing may owe on open interest at the worst admissible outcome.
    pub max_liability: Amount,
    /// The mechanism that bounds it.
    pub liability_bound: LiabilityBound,
    /// The house backing reserved to this listing: its MINE cap on aggregate exposure.
    /// Open interest is refused past it; it is never a liquidation queue.
    pub market_budget: Amount,
    /// The house's bound across all listings; `Σ market_budget ≤ aggregate_budget` is an
    /// admission invariant.
    pub aggregate_budget: Amount,
    /// The most leverage offered — the reviewed launch configuration, bounded by the
    /// `LEVERAGE_CEILING` product ceiling and never defaulted to it (§10 G10).
    pub max_leverage: u32,
    /// The most margin one position may post.
    pub max_position_margin: Amount,
    /// The most notional one position may open.
    pub max_position_notional: Amount,
}

// ===============================================================================================
// §10 — admission
// ===============================================================================================

/// `underlier_id` of the MINE/USDC launch-price NDF (§3.1).
pub const NDF_UNDERLIER_ID: u32 = 1;
/// The product's leverage ceiling (§10 G10): a bound, never a default.
pub const LEVERAGE_CEILING: u32 = 100;

/// The admission-gate record standing when leverage was enabled (§10): the thresholds the
/// manifest set and the measurements the gates made. Re-checked when the inputs move — G3
/// continuously.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionRecord {
    /// The head height the record was written at.
    pub admitted_at: u64,
    /// The forward contract current at admission — the series' anchor (`ForwardSequence`
    /// `first`).
    pub admitted_contract: u32,
    /// G3: the least `forward.pool_in` depth the listing may run at. [OPEN]
    pub min_depth: Amount,
    /// G4: the mark move the manipulation cost is priced for, in basis points. [OPEN]
    pub gate_bps: u32,
    /// G4: the least manipulation cost the gate accepts. [OPEN]
    pub min_manip_cost: Amount,
    /// G4: the cost to move the chosen mark by `gate_bps` over its window, estimated from
    /// live state at admission by the FORWARD-BUILD §6 method.
    pub manip_cost_estimate: Amount,
    /// G5: the declared worst mark gap `g`, in basis points. [OPEN]
    pub worst_mark_gap_bps: u32,
    /// G5: the liquidation buffer `b` — the distance before wipe-out at which liquidation
    /// engages, in basis points at scale. [OPEN]
    pub liquidation_buffer_bps: u32,
    /// G10: the leverage the listing was admitted at — the least of `LEVERAGE_CEILING`,
    /// the G5 gap bound and the reviewed `budgets.max_leverage`.
    pub admitted_leverage: u32,
}

/// An admission gate of §10.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// G1: identity, series, units resolve to exactly one kernel-native market.
    Binding,
    /// G2: the authoritative set can feed the declared mark.
    Observation,
    /// G3: backing depth at or above `min_depth`.
    Depth,
    /// G4: manipulation cost estimate above `min_manip_cost`.
    ManipulationCost,
    /// G5: offered leverage inside the gap bound.
    GapBound,
    /// G6: the terminal fixing is the kernel record, never recomputed.
    FixingAgreement,
    /// G7: lifecycle complete — bound expiry, cutoff, void rule where one exists, and no
    /// admission to a Terminal series.
    Lifecycle,
    /// G8: budgets recorded and checkable.
    Budgets,
    /// G9: segregation, asserted by construction.
    Segregation,
    /// G10: admitted leverage is the least of ceiling, gap bound and reviewed config.
    Leverage,
}

/// One gate's re-check result (§10): the gate and what it measured where it produces a
/// figure — G3's depth, G4's cost estimate, G5's bound, G10's admitted leverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateReport {
    /// The gate evaluated.
    pub gate: Gate,
    /// Whether it passed.
    pub passed: bool,
    /// The measured figure, where the gate produces one; zero otherwise.
    pub measured: Amount,
}

// ===============================================================================================
// §4 — the observation layer
// ===============================================================================================

/// One closed daily sample of the NDF's `prices` window, with the day it covers and how
/// it landed (§4, §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DailySample {
    /// The forward-day the sample covers. Exact for samples the tracker saw pushed;
    /// best-effort for the window adopted when tracking began.
    pub day: u64,
    /// Its price: a day's VWAP, or the pool quote as the last block left it.
    pub price: Amount,
    /// The head height the sample was first observed at.
    pub height: u64,
    /// Whether a block gap filled this sample — the day it covers had no block, and
    /// `close_days` carried the pool quote forward. An entry the tracker cannot vouch
    /// for — pushed at a head it skipped — is marked gap-filled too.
    pub gap_filled: bool,
}

/// One head-of-block live quote (§4: `head_price` inputs, valid iff `forward_live()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadQuote {
    /// The head height it stood at.
    pub height: u64,
    /// The pool quote at that head.
    pub price: Amount,
}

/// The NDF's authoritative observation set read at one head (§4): every row of the table,
/// the head's `Fwd*` effects, and the derived reads the mark consumes — `live`,
/// `live_price` and `reference` computed by the kernel's own `forward_live`,
/// `forward_price` and `forward_reference`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NdfObservation {
    /// The height of the observed head — the observation's dedup and staleness key.
    pub height: u64,
    /// `forward.contract`: the contract the head sees.
    pub contract: u32,
    /// `forward.open`: the kernel's open flag.
    pub open: bool,
    /// `forward.day`: the forward-day index of the head.
    pub day: u64,
    /// `forward.opened_day`: the day the current contract listed.
    pub opened_day: u64,
    /// `forward.started`: whether the forward has begun.
    pub started: bool,
    /// `forward.floor`: the current floor.
    pub floor: Amount,
    /// `forward.set`: the launch-price guess — the contract's set size.
    pub set: Amount,
    /// `forward.listed`: the pre-first-close reference.
    pub listed: Amount,
    /// `forward.pool_buy`.
    pub pool_buy: Amount,
    /// `forward.pool_sell`.
    pub pool_sell: Amount,
    /// `forward.pot`: collateral held — segregated; a read, never a path (§9).
    pub pot: Amount,
    /// `forward.sets`: sets backing live shares.
    pub sets: Amount,
    /// `forward.pool_in`: the maker's committed depth — G3's measure.
    pub pool_in: Amount,
    /// `forward.owed`.
    pub owed: Amount,
    /// `forward.day_units`, `forward.day_mine`: the open day's two sums — partial-day
    /// data, not a price.
    pub day_units: Amount,
    /// See `day_units`.
    pub day_mine: Amount,
    /// `forward.prices`: the kernel's own closed samples, at most `window_days`, oldest
    /// first, each ≥ floor.
    pub prices: Vec<Amount>,
    /// `prices` classified by the tracker: the day each covers and whether a block gap
    /// filled it — the series `DailyCloses` marks read under `gap_samples`.
    pub samples: Vec<DailySample>,
    /// The head-of-block live quotes the tracker holds for `HeadPrices` marks, oldest
    /// first, at most the declared `window`.
    pub head_quotes: Vec<HeadQuote>,
    /// `forward.last_price`, `forward.last_floor`, `forward.last_set`: the previous
    /// contract's settlement terms — after the first `FwdSettled`.
    pub last_price: Amount,
    /// See `last_price`.
    pub last_floor: Amount,
    /// See `last_price`.
    pub last_set: Amount,
    /// `forward.depth_due`, `forward.depth_slice`, `forward.step_due`: the maker's
    /// refill and the floor-step schedule.
    pub depth_due: Amount,
    /// See `depth_due`.
    pub depth_slice: Amount,
    /// See `depth_due`.
    pub step_due: bool,
    /// `forward.step_days`, `forward.steps`, `forward.doubled`.
    pub step_days: u32,
    /// See `step_days`.
    pub steps: u32,
    /// See `step_days`.
    pub doubled: bool,
    /// `forward.bank`: the forward's own bank.
    pub bank: FwdBank,
    /// `s.ending.done`: whether the end of incubation ran.
    pub ending_done: bool,
    /// The settled records standing — `Settled{price, floor, set, buy, sell, owed, pot}`
    /// per contract, from `FwdSettled` until paid out.
    pub settled: Vec<(u32, Settled)>,
    /// The head's `Fwd*` effects: `FwdDay`, `FwdSettled`, `FwdListed`, `FwdStepped`,
    /// `FwdDeepened`, `FwdFaulted` and the bank's `FwdTraded { None }` — the kinds the
    /// head segment can carry.
    pub events: Vec<Effect>,
    /// `forward_live()` at the head.
    pub live: bool,
    /// `forward_price()` at the head, or `None` while the pool is empty — `price_of`
    /// returns the floor there and that is no live price, never a quote of floor.
    pub live_price: Option<Amount>,
    /// `forward_reference()` at the head: the last closed day, or `listed`.
    pub reference: Amount,
    /// The underlier's §8.1 state at the head.
    pub underlier: UnderlierState,
}

/// The observation layer's tracker (§4.1): the rolling record behind the §4 set —
/// monotonic dedup, the `close_days` fill classification `gap_samples` reads, and the
/// `HeadPrices` sample window. One per listing: the gap rule and the head-quote window
/// are manifest fields.
///
/// The contract is one `observe` call per head, in order. A skipped head can
/// misclassify samples: entries the tracker cannot vouch a `FwdDay` for are marked
/// gap-filled — the reading `Exclude` gives anything it cannot vouch for.
#[derive(Clone, Debug)]
pub struct Observer {
    /// How many `HeadPrices` samples the listing's mark reads; zero when it never does.
    head_window: usize,
    /// The newest head applied — `(height, source)` dedup is monotonic over it.
    last_height: u64,
    /// Whether any head has been applied yet.
    seen: bool,
    /// Mirror of `forward.prices` with day and gap classification, oldest first.
    samples: VecDeque<DailySample>,
    /// The `head_window` newest live head-of-block quotes, oldest first.
    head_quotes: VecDeque<HeadQuote>,
    /// The newest observation.
    latest: Option<NdfObservation>,
}

/// Whether an effect is a `Fwd*` kind the head segment can carry: everything the
/// forward's clock, `end` and the bank emit. Item-driven `FwdTraded { account: Some }`
/// and `FwdPaid` are not head effects.
fn head_forward_effect(e: &Effect) -> bool {
    match e {
        Effect::FwdDay { .. }
        | Effect::FwdSettled { .. }
        | Effect::FwdListed { .. }
        | Effect::FwdStepped { .. }
        | Effect::FwdDeepened { .. }
        | Effect::FwdFaulted { .. } => true,
        Effect::FwdTraded { account, .. } => account.is_none(),
        _ => false,
    }
}

impl Observer {
    /// A tracker for `spec`'s reading of the underlier (§4.1): the `HeadPrices` window
    /// its mark declares. The `gap_samples` rule applies at mark evaluation, not here —
    /// the tracker vouches samples, the listing reads them.
    pub fn for_listing(spec: &UnderlierSpec) -> Observer {
        let head_window = match spec.mark.transform {
            MarkTransform::WindowedStat {
                source: SampleSource::HeadPrices,
                window,
                ..
            } => window as usize,
            _ => 0,
        };
        Observer {
            head_window,
            last_height: 0,
            seen: false,
            samples: VecDeque::new(),
            head_quotes: VecDeque::new(),
            latest: None,
        }
    }

    /// The newest head observation, if any has landed.
    pub fn latest(&self) -> Option<&NdfObservation> {
        self.latest.as_ref()
    }

    /// The listing's mark over the newest observation (§6); see
    /// `UnderlierSpec::risk_mark`.
    pub fn mark(&self, spec: &UnderlierSpec, at_height: u64) -> Option<Mark> {
        spec.risk_mark(self.latest.as_ref()?, at_height)
    }

    /// Whether the last `k` tracked samples equal the first `k` entries of `prices` —
    /// the alignment the kernel's append-and-front-drain keeps.
    fn suffix_matches(&self, prices: &[Amount], k: u64) -> bool {
        let n = self.samples.len();
        self.samples
            .iter()
            .skip(n - k as usize)
            .map(|s| s.price)
            .eq(prices[..k as usize].iter().cloned())
    }

    /// Observe the head-of-block state of the block `inputs` on `before`, and apply the
    /// real block afterwards — the way a block-driven consumer reads the §4.1 point.
    ///
    /// The head is `before` after the block's clock segment, before any item; it is
    /// computed by applying `inputs` with its items stripped — the head segment is a
    /// function of the state, the height, the time and the seed, never of the items.
    /// Returns `None` when `inputs.height` is not strictly newer than the last observed
    /// head (replay cannot apply a mark update twice).
    pub fn observe_block(
        &mut self,
        before: &State,
        inputs: &BlockInputs,
    ) -> Option<&NdfObservation> {
        let mut head_inputs = inputs.clone();
        head_inputs.items = Vec::new();
        let mut head = before.clone();
        let effects = crate::apply::step(&mut head, &head_inputs);
        self.observe(&head, &effects)
    }

    /// Read the authoritative set at `head` — which must be a head-of-block state, as
    /// `observe_block` produces or as a consumer inside `apply` sees — together with the
    /// block's effects. Updates the rolling record and returns the observation, or
    /// `None` when `head.height` is not strictly newer than the last observed head.
    pub fn observe(&mut self, head: &State, head_fx: &[Effect]) -> Option<&NdfObservation> {
        if self.seen && head.height <= self.last_height {
            return None;
        }
        self.last_height = head.height;
        let f = &head.forward;

        let events: Vec<Effect> = head_fx
            .iter()
            .filter(|e| head_forward_effect(e))
            .cloned()
            .collect();

        // The `prices` mirror. `close_days` pushes one close for the day `was` that just
        // ended — announced by its `FwdDay` — then `min(passed - 1, window_days)` fills
        // for days no block landed in; a relist clears the window entirely; and heads
        // the tracker skipped change it in ways it cannot vouch.
        if !self.seen {
            self.seen = true;
            // The window standing when tracking began: the tracker cannot vouch how any
            // of it landed — a real close or a gap fill — so it marks it all unvouched.
            // `Exclude` then waits for closes it watched (absent over a fabricated one);
            // `CountAsObserved` counts them either way.
            self.samples = f
                .prices
                .iter()
                .enumerate()
                .map(|(i, &price)| DailySample {
                    day: f.day.saturating_sub(f.prices.len() as u64 - i as u64),
                    price,
                    height: head.height,
                    gap_filled: true,
                })
                .collect();
        } else {
            if events.iter().any(|e| matches!(e, Effect::FwdListed { .. })) {
                self.samples.clear();
            }
            if let Some(Effect::FwdDay { day: was, .. }) =
                events.iter().find(|e| matches!(e, Effect::FwdDay { .. }))
            {
                let was = *was;
                let window = head.params.forward.window_days as u64;
                let new_len = f.prices.len() as u64;
                // `pushed` = the close of day `was` plus the block-gap fills, per
                // `close_days`; the kernel keeps the newest `window_days` of the
                // combined window, so the last `appended` entries are the pushed ones
                // and the first `keep` are pre-push survivors — a suffix of the mirror.
                let pushed = 1 + (f.day - 1 - was).min(window);
                let appended = pushed.min(new_len);
                let keep = new_len - appended;
                let mut k = (self.samples.len() as u64).min(keep);
                while k > 0 && !self.suffix_matches(&f.prices, k) {
                    k -= 1;
                }
                while self.samples.len() as u64 > k {
                    self.samples.pop_front();
                }
                // Survivors the tracker cannot vouch — heads it skipped — are filled in
                // as unvouched, the reading `Exclude` gives anything unvouched.
                for i in (k..keep).rev() {
                    self.samples.push_front(DailySample {
                        day: (was + pushed).saturating_sub(new_len - i),
                        price: f.prices[i as usize],
                        height: head.height,
                        gap_filled: true,
                    });
                }
                for i in keep..new_len {
                    let j = pushed + i - new_len;
                    self.samples.push_back(DailySample {
                        day: was + j,
                        price: f.prices[i as usize],
                        height: head.height,
                        gap_filled: j > 0,
                    });
                }
            } else {
                // No `FwdDay`: the window can only have changed through heads the
                // tracker skipped. Realign on the longest matching suffix and mark the
                // unexplained tail unvouched.
                let new_len = f.prices.len() as u64;
                let mut k = (self.samples.len() as u64).min(new_len);
                while k > 0 && !self.suffix_matches(&f.prices, k) {
                    k -= 1;
                }
                while self.samples.len() as u64 > k {
                    self.samples.pop_front();
                }
                for i in k..new_len {
                    let day = self
                        .samples
                        .back()
                        .map(|s| s.day + 1)
                        .unwrap_or_else(|| f.day.saturating_sub(new_len - i));
                    self.samples.push_back(DailySample {
                        day,
                        price: f.prices[i as usize],
                        height: head.height,
                        gap_filled: true,
                    });
                }
            }
            debug_assert_eq!(self.samples.len(), f.prices.len());
        }

        let live = head.forward_live();
        let live_price = live.then(|| head.forward_price());
        if self.head_window > 0 {
            if let Some(price) = live_price {
                self.head_quotes.push_back(HeadQuote {
                    height: head.height,
                    price,
                });
                while self.head_quotes.len() > self.head_window {
                    self.head_quotes.pop_front();
                }
            }
        }

        let underlier = underlier_state(head);
        self.latest = Some(NdfObservation {
            height: head.height,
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
            samples: self.samples.iter().cloned().collect(),
            head_quotes: self.head_quotes.iter().cloned().collect(),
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
            ending_done: head.ending.done,
            settled: head.settled.iter().map(|(&c, &r)| (c, r)).collect(),
            events,
            live,
            live_price,
            reference: head.forward_reference(),
            underlier,
        });
        self.latest.as_ref()
    }
}

// ===============================================================================================
// §6 — the mark engine
// ===============================================================================================

impl UnderlierSpec {
    /// The listing's risk mark evaluated at head `at_height` over the newest observation
    /// (§6): a pure function of the §4 authoritative set — nothing in-flight inside a
    /// block moves it, and two evaluators given the same observation compute the same
    /// mark.
    ///
    /// Absent is a value: the mark is `None` when there is no observation, when the
    /// observation is stale (more than `max_obs_age_blocks` behind `at_height`), when the
    /// underlier is inactive (§8), or when the transform's inputs are missing — an
    /// unquoted pool gives no live price, an empty filtered window gives no stat. Stale
    /// data is never usable: every sampled observation is filtered by the same age rule
    /// before the transform sees it.
    pub fn risk_mark(&self, obs: &NdfObservation, at_height: u64) -> Option<Mark> {
        if obs.underlier != UnderlierState::Open {
            return None;
        }
        if at_height.saturating_sub(obs.height) > self.observations.max_obs_age_blocks {
            return None;
        }
        let max_age = self.observations.max_obs_age_blocks;
        let fresh = |height: u64| at_height.saturating_sub(height) <= max_age;
        let price = match self.mark.transform {
            MarkTransform::Identity => obs.live_price?,
            MarkTransform::Reference => obs.reference,
            MarkTransform::BandedLive { band_bps } => {
                // The live quote, clamped to within `band_bps` of the reference — the
                // band floored once (`part`), the bounds saturated.
                let band = part(obs.reference, band_bps);
                let lo = obs.reference.saturating_sub(band);
                let hi = obs.reference.saturating_add(band);
                obs.live_price?.clamp(lo, hi)
            }
            MarkTransform::WindowedStat {
                source,
                window,
                stat,
            } => {
                if window == 0 {
                    return None;
                }
                let series: Vec<Amount> = match source {
                    SampleSource::DailyCloses => obs
                        .samples
                        .iter()
                        .filter(|s| fresh(s.height))
                        .filter(|s| {
                            self.observations.gap_samples == GapSamples::CountAsObserved
                                || !s.gap_filled
                        })
                        .map(|s| s.price)
                        .collect(),
                    SampleSource::HeadPrices => obs
                        .head_quotes
                        .iter()
                        .filter(|q| fresh(q.height))
                        .map(|q| q.price)
                        .collect(),
                };
                let windowed: Vec<Amount> = series
                    .iter()
                    .rev()
                    .take(window as usize)
                    .rev()
                    .cloned()
                    .collect();
                match stat {
                    Stat::Mean => {
                        if windowed.is_empty() {
                            return None;
                        }
                        // The kernel's own mean — floored once, each sample floor-bound.
                        forward::mean(&windowed, obs.floor, 0)
                    }
                    Stat::Median => {
                        if windowed.is_empty() {
                            return None;
                        }
                        let mut sorted = windowed;
                        sorted.sort_unstable();
                        sorted[(sorted.len() - 1) / 2]
                    }
                }
            }
        };
        Some(Mark {
            price,
            height: obs.height,
        })
    }

    /// The NDF's terminal fixing for `contract` (§5, §8.3): the kernel's record —
    /// `Settled.price` while the record stands, the `FwdSettled` of the observed head as
    /// it landed, or the `last_price` the forward keeps once it has paid out — never
    /// recomputed (finding doc rule 2).
    pub fn fixing(&self, obs: &NdfObservation, contract: u32) -> Option<Amount> {
        if contract == 0 {
            return None;
        }
        if let Some((_, r)) = obs.settled.iter().find(|(c, _)| *c == contract) {
            return Some(r.price);
        }
        for e in &obs.events {
            if let Effect::FwdSettled {
                contract: c, price, ..
            } = e
            {
                if *c == contract {
                    return Some(*price);
                }
            }
        }
        // The record is gone once the last position is paid; the forward keeps the terms
        // of the most recently settled contract — the current one while none is open,
        // the previous one after a successor listed.
        let last_settled = if obs.open {
            obs.contract.saturating_sub(1)
        } else {
            obs.contract
        };
        if contract == last_settled && obs.last_price > 0 {
            return Some(obs.last_price);
        }
        None
    }

    /// Whether `contract` is settled — its `FwdSettled` landed, whether or not the
    /// record still stands to pay positions (§8.2). Perpetual SPOT underliers never settle.
    pub fn contract_settled(&self, obs: &NdfObservation, contract: u32) -> bool {
        if matches!(self.kind, UnderlierKind::Spot(_)) {
            return false;
        }
        contract > 0 && (contract < obs.contract || (!obs.open && contract == obs.contract))
    }

    /// The listing's lifecycle state for positions bound to `contract` (§8.2): the
    /// transitions are `Active → Degraded → Active`, `Active → Settled` at the bound
    /// contract's `FwdSettled`, `* → Terminated` when the series ends, and `* → Void`
    /// only where the underlier has a native void rule — the NDF has none.
    pub fn listing_state(&self, obs: &NdfObservation, contract: u32) -> ListingState {
        match obs.underlier {
            UnderlierState::Terminal => ListingState::Terminated,
            _ => {
                if self.contract_settled(obs, contract) {
                    ListingState::Settled
                } else if obs.underlier != UnderlierState::Open
                    || self.risk_mark(obs, obs.height).is_none()
                {
                    ListingState::Degraded
                } else {
                    ListingState::Active
                }
            }
        }
    }

    /// The forward-day a bound contract expires on, where known (§8.3): for a staged
    /// contract `opened_day + life_days`; under the real rule the incubation's last
    /// day. `None` for a contract not open or for a perpetual SPOT underlier.
    pub fn bound_expiry_day(&self, s: &State, contract: u32) -> Option<u64> {
        if matches!(self.kind, UnderlierKind::Spot(_)) {
            return None;
        }
        let f = &s.forward;
        if contract != f.contract || !f.open {
            return None;
        }
        let p = &s.params.forward;
        if p.life_days > 0 {
            Some(f.opened_day + p.life_days)
        } else {
            Some(f.day + s.forward_days_left())
        }
    }

    /// Whether the listing may accept a position bound to the current contract at this
    /// state (§8.3): for NDF, the underlier is `Open` and more than `expiry_admission_cutoff`
    /// days remain; for SPOT, the spot pool is active and seeded with both assets.
    pub fn accepts_new_positions(&self, s: &State) -> bool {
        if let UnderlierKind::Spot(asset) = self.kind {
            return spot_underlier_state(s, asset) == UnderlierState::Open;
        }
        let Some(expiry) = self.bound_expiry_day(s, s.forward.contract) else {
            return false;
        };
        underlier_state(s) == UnderlierState::Open
            && expiry > s.forward.day + self.lifecycle.expiry_admission_cutoff
    }
}

// ===============================================================================================
// §10 — the admission gates
// ===============================================================================================

/// The [OPEN] gate thresholds a manifest sets (§10, §12): the values `AdmissionRecord`
/// stands on. Everything else in the record is measured by the gates themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionInputs {
    /// G3: the least `forward.pool_in` depth. [OPEN]
    pub min_depth: Amount,
    /// G4: the mark move the manipulation cost is priced for, in basis points. [OPEN]
    pub gate_bps: u32,
    /// G4: the least manipulation cost the gate accepts. [OPEN]
    pub min_manip_cost: Amount,
    /// G5: the declared worst mark gap `g`, in basis points. [OPEN]
    pub worst_mark_gap_bps: u32,
    /// G5: the liquidation buffer `b`, in basis points at scale. [OPEN]
    pub liquidation_buffer_bps: u32,
    /// The reviewed launch configuration for `budgets.max_leverage` — never the ceiling
    /// by default.
    pub max_leverage: u32,
}

/// Every [OPEN] value of an NDF listing's manifest (§12): the tests and the integration
/// owner set these explicitly; nothing here is a chosen default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NdfManifest {
    /// `ForwardSequence { first }`: the earliest contract the listing may bind to.
    pub first_contract: u32,
    /// §4.1: staleness bound.
    pub max_obs_age_blocks: u64,
    /// §4.1: the gap-sample reading.
    pub gap_samples: GapSamples,
    /// §6: the mark transform.
    pub transform: MarkTransform,
    /// §6: the stale-mark liquidation policy.
    pub stale_liq_policy: StaleLiqPolicy,
    /// §6: liquidation work bound per block.
    pub max_liquidations_per_block: u32,
    /// §7: the entry spread.
    pub entry_bps: u32,
    /// §7: the exit spread.
    pub exit_bps: u32,
    /// §7: the fill-vs-mark bound.
    pub max_slippage_bps: u32,
    /// §8.3: the cutoff before a bound expiry, in forward-days for the NDF.
    pub expiry_admission_cutoff: u64,
    /// §9: the most the listing may owe.
    pub max_liability: Amount,
    /// §9: the mechanism bounding it.
    pub liability_bound: LiabilityBound,
    /// §9: the listing's MINE backing cap.
    pub market_budget: Amount,
    /// §9: the house's aggregate bound.
    pub aggregate_budget: Amount,
    /// §9/§10: the reviewed leverage — bounded by the 100× ceiling, never a default.
    pub max_leverage: u32,
    /// §9: per-position margin cap.
    pub max_position_margin: Amount,
    /// §9: per-position notional cap.
    pub max_position_notional: Amount,
    /// §10 G3: the least pool depth.
    pub min_depth: Amount,
    /// §10 G4: the mark move the cost is priced for.
    pub gate_bps: u32,
    /// §10 G4: the least manipulation cost accepted.
    pub min_manip_cost: Amount,
    /// §10 G5: the declared worst mark gap.
    pub worst_mark_gap_bps: u32,
    /// §10 G5: the liquidation buffer at scale.
    pub liquidation_buffer_bps: u32,
}

impl UnderlierSpec {
    /// The NDF's spec record for `manifest`, standing at head `s` (§3): identity 1, kind
    /// `Ndf`, a `ForwardSequence` binding, the kernel's own units, and the admission
    /// record the gates would write now.
    pub fn ndf(manifest: &NdfManifest, s: &State) -> UnderlierSpec {
        UnderlierSpec {
            underlier_id: NDF_UNDERLIER_ID,
            kind: UnderlierKind::Ndf,
            series: SeriesBinding::ForwardSequence {
                first: manifest.first_contract,
            },
            units: UnitsSpec {
                quote_unit_num: 1,
                quote_unit_den: 1_000_000_000_000,
                settlement_asset: SettlementAsset::Mine,
                quote_floor: Some(s.forward.floor),
                quote_cap: forward::PRICE_MOST,
            },
            observations: ObservationSpec {
                max_obs_age_blocks: manifest.max_obs_age_blocks,
                gap_samples: manifest.gap_samples,
            },
            mark: MarkSpec {
                transform: manifest.transform,
                stale_liq_policy: manifest.stale_liq_policy,
                max_liquidations_per_block: manifest.max_liquidations_per_block,
            },
            fills: FillSpec {
                entry_bps: manifest.entry_bps,
                exit_bps: manifest.exit_bps,
                max_slippage_bps: manifest.max_slippage_bps,
            },
            lifecycle: LifecycleSpec {
                expiry_admission_cutoff: manifest.expiry_admission_cutoff,
                fixing: FixingSource::SettledContract,
                void_settlement: None,
            },
            budgets: BudgetSpec {
                max_liability: manifest.max_liability,
                liability_bound: manifest.liability_bound,
                market_budget: manifest.market_budget,
                aggregate_budget: manifest.aggregate_budget,
                max_leverage: manifest.max_leverage,
                max_position_margin: manifest.max_position_margin,
                max_position_notional: manifest.max_position_notional,
            },
            admission: admission_record(manifest, s),
        }
    }

    /// A delivered SPOT pair's spec record for `manifest`, standing at head `s` (D-307):
    /// perpetual (`contract = 0`), priced in MINE per drop token at `PRICE_ONE` (`10^18`) scale,
    /// with continuous G3 depth and G4 manipulation-cost bounds measured against `spot_pool.mine_reserve`.
    pub fn spot(asset: SpotAsset, manifest: &NdfManifest, s: &State) -> UnderlierSpec {
        UnderlierSpec {
            underlier_id: spot_underlier_id(asset),
            kind: UnderlierKind::Spot(asset),
            series: SeriesBinding::SpotPerpetual { asset },
            units: UnitsSpec {
                quote_unit_num: 1,
                quote_unit_den: PRICE_ONE,
                settlement_asset: SettlementAsset::Mine,
                quote_floor: None,
                quote_cap: SPOT_PRICE_MOST,
            },
            observations: ObservationSpec {
                max_obs_age_blocks: manifest.max_obs_age_blocks,
                gap_samples: manifest.gap_samples,
            },
            mark: MarkSpec {
                transform: manifest.transform,
                stale_liq_policy: manifest.stale_liq_policy,
                max_liquidations_per_block: manifest.max_liquidations_per_block,
            },
            fills: FillSpec {
                entry_bps: manifest.entry_bps,
                exit_bps: manifest.exit_bps,
                max_slippage_bps: manifest.max_slippage_bps,
            },
            lifecycle: LifecycleSpec {
                expiry_admission_cutoff: manifest.expiry_admission_cutoff,
                fixing: FixingSource::Perpetual,
                void_settlement: None,
            },
            budgets: BudgetSpec {
                max_liability: manifest.max_liability,
                liability_bound: manifest.liability_bound,
                market_budget: manifest.market_budget,
                aggregate_budget: manifest.aggregate_budget,
                max_leverage: manifest.max_leverage,
                max_position_margin: manifest.max_position_margin,
                max_position_notional: manifest.max_position_notional,
            },
            admission: spot_admission_record(asset, manifest, s),
        }
    }
}

/// The record the §10 gates write for a SPOT listing at head `s`.
pub fn spot_admission_record(asset: SpotAsset, m: &NdfManifest, s: &State) -> AdmissionRecord {
    AdmissionRecord {
        admitted_at: s.height,
        admitted_contract: 0,
        min_depth: m.min_depth,
        gate_bps: m.gate_bps,
        min_manip_cost: m.min_manip_cost,
        manip_cost_estimate: manip_cost_for_spot(asset, m.transform, s, m.gate_bps),
        worst_mark_gap_bps: m.worst_mark_gap_bps,
        liquidation_buffer_bps: m.liquidation_buffer_bps,
        admitted_leverage: LEVERAGE_CEILING
            .min(gap_bound_leverage(
                m.worst_mark_gap_bps,
                m.liquidation_buffer_bps,
            ))
            .min(m.max_leverage),
    }
}

/// The record the §10 gates write for `m` at head `s` (§3): the manifest's thresholds
/// plus the measurements — the live manipulation-cost estimate and the admitted leverage,
/// the least of the ceiling, the gap bound and the reviewed configuration.
pub fn admission_record(m: &NdfManifest, s: &State) -> AdmissionRecord {
    AdmissionRecord {
        admitted_at: s.height,
        admitted_contract: s.forward.contract,
        min_depth: m.min_depth,
        gate_bps: m.gate_bps,
        min_manip_cost: m.min_manip_cost,
        manip_cost_estimate: manip_cost_of(m.transform, s, m.gate_bps),
        worst_mark_gap_bps: m.worst_mark_gap_bps,
        liquidation_buffer_bps: m.liquidation_buffer_bps,
        admitted_leverage: LEVERAGE_CEILING
            .min(gap_bound_leverage(
                m.worst_mark_gap_bps,
                m.liquidation_buffer_bps,
            ))
            .min(m.max_leverage),
    }
}

/// The FORWARD-BUILD §6.3 estimate for a VWAP-flavoured mark: to move a windowed mean
/// over `days` daily samples by `move_bps`, washes must move the days' VWAPs by a total
/// of `days × move_bps`; a wash that moves a day's price by a share trades about
/// `2 × pool_in` of volume per unit of that share and pays both fees —
/// `4 · pool_in · days · move_bps · fee_bps / 10^8` in all. Overflow fails closed: an
/// estimate that cannot be computed is zero, and the gate fails.
fn wash_cost(pool_in: Amount, days: u64, move_bps: u32, fee_bps: u32) -> Amount {
    let factor = (days as Amount)
        .saturating_mul(move_bps as Amount)
        .saturating_mul(fee_bps as Amount)
        .saturating_mul(4);
    checked_mul_div(pool_in, factor, 100_000_000).unwrap_or(0)
}

/// The FORWARD-BUILD §6.4 estimate for a held-quote mark: pushing the pool quote by
/// `move_bps` posts about `pool_in × move_bps / 10_000` of position, and the attacker's
/// cost is that capital plus the round-trip spread — `posted × (1 + 2·fee_bps/10_000)`.
/// Fails closed on overflow.
fn held_quote_cost(pool_in: Amount, move_bps: u32, fee_bps: u32) -> Amount {
    let posted = checked_mul_div(pool_in, move_bps as Amount, BPS).unwrap_or(0);
    checked_mul_div(posted, BPS as Amount + 2 * fee_bps as Amount, BPS as Amount).unwrap_or(0)
}

/// The §10 G4 estimate for `transform` at head `s`, re-derived per mark transform
/// (FORWARD-BUILD §6.3–6.5): wash fees for VWAP-flavoured marks, position-plus-spread
/// for held-quote marks.
fn manip_cost_of(transform: MarkTransform, s: &State, gate_bps: u32) -> Amount {
    let pool = s.forward.pool_in;
    if pool == 0 {
        return 0;
    }
    let fee = s.params.swap_fee_bps;
    match transform {
        MarkTransform::Identity => held_quote_cost(pool, gate_bps, fee),
        // The mark cannot move more than `band_bps` from the reference in one step;
        // the priced move is the clamped one.
        MarkTransform::BandedLive { band_bps } => {
            held_quote_cost(pool, gate_bps.min(band_bps), fee)
        }
        // The reference is the last closed day: moving it by `gate_bps` is one day's
        // wash, priced by §6.3's method.
        MarkTransform::Reference => wash_cost(pool, 1, gate_bps, fee),
        MarkTransform::WindowedStat {
            source,
            window,
            stat,
            ..
        } => match (source, stat) {
            (SampleSource::DailyCloses, Stat::Mean) => {
                wash_cost(pool, window.max(1) as u64, gate_bps, fee)
            }
            // A median moves only once more than half its samples move.
            (SampleSource::DailyCloses, Stat::Median) => {
                wash_cost(pool, window.max(1) as u64 / 2 + 1, gate_bps, fee)
            }
            (SampleSource::HeadPrices, _) => held_quote_cost(pool, gate_bps, fee),
        },
    }
}

/// The §10 G4 estimate for `transform` over a SPOT pair's passive AMM reserves at head `s`.
fn manip_cost_for_spot(
    asset: SpotAsset,
    transform: MarkTransform,
    s: &State,
    gate_bps: u32,
) -> Amount {
    let Some(pool) = s.spot_pools.get(&asset) else {
        return 0;
    };
    if !pool.active || pool.mine_reserve == 0 || pool.token_reserve == 0 {
        return 0;
    }
    let depth = pool.mine_reserve;
    let fee = pool.fee_bps;
    match transform {
        MarkTransform::Identity => held_quote_cost(depth, gate_bps, fee),
        MarkTransform::BandedLive { band_bps } => {
            held_quote_cost(depth, gate_bps.min(band_bps), fee)
        }
        MarkTransform::Reference => wash_cost(depth, 1, gate_bps, fee),
        MarkTransform::WindowedStat {
            source,
            window,
            stat,
            ..
        } => match (source, stat) {
            (SampleSource::DailyCloses, Stat::Mean) => {
                wash_cost(depth, window.max(1) as u64, gate_bps, fee)
            }
            (SampleSource::DailyCloses, Stat::Median) => {
                wash_cost(depth, window.max(1) as u64 / 2 + 1, gate_bps, fee)
            }
            (SampleSource::HeadPrices, _) => held_quote_cost(depth, gate_bps, fee),
        },
    }
}

/// The §10 G5 gap bound: at leverage `L` the liquidation distance is `BPS/L` before the
/// buffer `b`, and it must exceed the declared worst gap `g` — `BPS/L − b > g`, so the
/// most leverage the bound admits is `L < BPS/(g+b)`, the integer `(BPS−1)/(g+b)`. A
/// bound of zero admits no leverage at all.
pub fn gap_bound_leverage(worst_mark_gap_bps: u32, buffer_bps: u32) -> u32 {
    let need = worst_mark_gap_bps as u64 + buffer_bps as u64;
    if need == 0 {
        return LEVERAGE_CEILING;
    }
    ((BPS as u64 - 1) / need) as u32
}

/// The leverage §10 G10 admits for `spec`: the least of `LEVERAGE_CEILING`, the G5 gap
/// bound and the reviewed `budgets.max_leverage`.
pub fn admitted_leverage(spec: &UnderlierSpec) -> u32 {
    LEVERAGE_CEILING
        .min(gap_bound_leverage(
            spec.admission.worst_mark_gap_bps,
            spec.admission.liquidation_buffer_bps,
        ))
        .min(spec.budgets.max_leverage)
}

/// The §10 G4 manipulation-cost estimate of `spec`'s declared mark at head `s`.
pub fn manip_cost_estimate(spec: &UnderlierSpec, s: &State) -> Amount {
    match spec.kind {
        UnderlierKind::Ndf => manip_cost_of(spec.mark.transform, s, spec.admission.gate_bps),
        UnderlierKind::Spot(asset) => {
            manip_cost_for_spot(asset, spec.mark.transform, s, spec.admission.gate_bps)
        }
        UnderlierKind::Prediction => 0,
    }
}

/// G1 (§10): the binding resolves to exactly one kernel-native market with units fixed —
/// for the NDF, identity `1`, `ForwardSequence` into the live contract sequence; for a SPOT
/// pair, `spot_underlier_id(asset)`, `SpotPerpetual`, and an active seeded spot pool.
pub fn g1_binding(spec: &UnderlierSpec, s: &State) -> bool {
    if spec.underlier_id == 0 || spec.units.quote_unit_num == 0 || spec.units.quote_unit_den == 0 {
        return false;
    }
    match (spec.kind, spec.series) {
        (UnderlierKind::Ndf, SeriesBinding::ForwardSequence { first }) => {
            spec.underlier_id == NDF_UNDERLIER_ID
                && first >= 1
                && s.params.forward.on()
                && spec.units.settlement_asset == SettlementAsset::Mine
                && spec.units.quote_unit_num == 1
                && spec.units.quote_unit_den == 1_000_000_000_000
                && spec.units.quote_cap == forward::PRICE_MOST
        }
        (UnderlierKind::Spot(a), SeriesBinding::SpotPerpetual { asset }) => {
            a == asset
                && spec.underlier_id == spot_underlier_id(asset)
                && s.spot_pools
                    .get(&asset)
                    .is_some_and(|p| p.active && spot::spot_price(p).is_some())
                && spec.units.settlement_asset == SettlementAsset::Mine
                && spec.units.quote_unit_num == 1
                && spec.units.quote_unit_den == PRICE_ONE
                && spec.units.quote_cap == SPOT_PRICE_MOST
        }
        _ => false,
    }
}

/// G2 (§10): the authoritative set exists and is provable at the cadence the mark
/// contract needs — `kf` for NDF, `kS` for SPOT pairs.
pub fn g2_observation(spec: &UnderlierSpec, s: &State) -> bool {
    if spec.observations.max_obs_age_blocks == 0 {
        return false;
    }
    match spec.kind {
        UnderlierKind::Ndf => {
            if !s.params.forward.on() {
                return false;
            }
            match spec.mark.transform {
                MarkTransform::WindowedStat {
                    source: SampleSource::DailyCloses,
                    window,
                    ..
                } => window > 0 && window <= s.params.forward.window_days,
                MarkTransform::WindowedStat {
                    source: SampleSource::HeadPrices,
                    window,
                    ..
                } => window > 0,
                _ => true,
            }
        }
        UnderlierKind::Spot(asset) => {
            if !s
                .spot_pools
                .get(&asset)
                .is_some_and(|p| p.active && p.mine_reserve > 0 && p.token_reserve > 0)
            {
                return false;
            }
            match spec.mark.transform {
                MarkTransform::WindowedStat { window, .. } => window > 0 && window <= 30,
                _ => true,
            }
        }
        UnderlierKind::Prediction => false,
    }
}

/// G3 (§10): the underlier's backing depth — `forward.pool_in` for NDF or `spot_pool.mine_reserve`
/// for SPOT — at or above `min_depth`. Re-checked continuously, not just at admission.
pub fn g3_depth(spec: &UnderlierSpec, s: &State) -> bool {
    let depth = match spec.kind {
        UnderlierKind::Ndf => s.forward.pool_in,
        UnderlierKind::Spot(asset) => s
            .spot_pools
            .get(&asset)
            .filter(|p| p.active)
            .map_or(0, |p| p.mine_reserve),
        UnderlierKind::Prediction => 0,
    };
    depth >= spec.admission.min_depth
}

/// G4 (§10): the measured cost to move the declared mark by `gate_bps` over its window,
/// estimated from live state by the FORWARD-BUILD §6 method, exceeds `min_manip_cost`.
pub fn g4_manipulation_cost(spec: &UnderlierSpec, s: &State) -> bool {
    manip_cost_estimate(spec, s) >= spec.admission.min_manip_cost
}

/// G5 (§10): the offered `budgets.max_leverage` satisfies the gap bound — at `L` the
/// liquidation distance `BPS/L − b` must exceed the declared worst mark gap `g`.
pub fn g5_gap(spec: &UnderlierSpec) -> bool {
    let bound = gap_bound_leverage(
        spec.admission.worst_mark_gap_bps,
        spec.admission.liquidation_buffer_bps,
    );
    bound > 0 && spec.budgets.max_leverage <= bound
}

/// G6 (§10): the terminal fixing is the kernel record — `SettledContract` for NDF, or
/// `Perpetual` for SPOT AMM underliers.
pub fn g6_fixing(spec: &UnderlierSpec) -> bool {
    match spec.kind {
        UnderlierKind::Ndf => spec.lifecycle.fixing == FixingSource::SettledContract,
        UnderlierKind::Spot(_) => spec.lifecycle.fixing == FixingSource::Perpetual,
        UnderlierKind::Prediction => false,
    }
}

/// G7 (§10): lifecycle complete — a defined `expiry_admission_cutoff` for expiring NDFs,
/// active spot pool for perpetual SPOTs, and no listing admitted to a `Terminal` series.
pub fn g7_lifecycle(spec: &UnderlierSpec, s: &State) -> bool {
    match spec.kind {
        UnderlierKind::Ndf => {
            underlier_state(s) != UnderlierState::Terminal
                && spec.lifecycle.expiry_admission_cutoff >= 1
        }
        UnderlierKind::Spot(asset) => spot_underlier_state(s, asset) == UnderlierState::Open,
        UnderlierKind::Prediction => {
            spec.lifecycle.expiry_admission_cutoff >= 1 && spec.lifecycle.void_settlement.is_some()
        }
    }
}

/// G8 (§10): budgets recorded and checkable — the listing's cap inside the aggregate,
/// `committed` other listings' caps plus this one inside it too, leverage within the
/// product ceiling, position caps consistent, and the declared liability fundable.
pub fn g8_budgets(spec: &UnderlierSpec, committed: Amount) -> bool {
    let b = &spec.budgets;
    b.market_budget > 0
        && b.market_budget <= b.aggregate_budget
        && b.market_budget.saturating_add(committed) <= b.aggregate_budget
        && b.max_leverage >= 1
        && b.max_leverage <= LEVERAGE_CEILING
        && b.max_position_margin <= b.market_budget
        && b.max_position_notional >= b.max_position_margin
        && b.max_liability <= b.market_budget
}

/// G9 (§10): segregation — asserted by construction. This module takes `&State` and
/// returns values; no path reaches `forward.pot`, maker inventory, bank funds,
/// `RuleAccount::MarketReserve`, casino backing or EDGE/staker vaults.
pub fn g9_segregation(spec: &UnderlierSpec) -> bool {
    let _ = spec;
    true
}

/// G10 (§10): `admitted_leverage` is the least of `LEVERAGE_CEILING`, the G5 gap bound
/// and the reviewed `budgets.max_leverage` — 100× is the ceiling, never a default.
pub fn g10_leverage(spec: &UnderlierSpec) -> bool {
    let admitted = admitted_leverage(spec);
    admitted >= 1
        && spec.budgets.max_leverage <= LEVERAGE_CEILING
        && spec.admission.admitted_leverage == admitted
}

/// Every gate's re-check for `spec` standing at head `s`, with `committed` other
/// listings' market budgets for G8's `Σ market_budget ≤ aggregate_budget` (§10). The
/// record is re-checked when the inputs move — G3 continuously.
pub fn check_admission(spec: &UnderlierSpec, s: &State, committed: Amount) -> Vec<GateReport> {
    vec![
        GateReport {
            gate: Gate::Binding,
            passed: g1_binding(spec, s),
            measured: 0,
        },
        GateReport {
            gate: Gate::Observation,
            passed: g2_observation(spec, s),
            measured: 0,
        },
        GateReport {
            gate: Gate::Depth,
            passed: g3_depth(spec, s),
            measured: match spec.kind {
                UnderlierKind::Ndf => s.forward.pool_in,
                UnderlierKind::Spot(asset) => s
                    .spot_pools
                    .get(&asset)
                    .filter(|p| p.active)
                    .map_or(0, |p| p.mine_reserve),
                UnderlierKind::Prediction => 0,
            },
        },
        GateReport {
            gate: Gate::ManipulationCost,
            passed: g4_manipulation_cost(spec, s),
            measured: manip_cost_estimate(spec, s),
        },
        GateReport {
            gate: Gate::GapBound,
            passed: g5_gap(spec),
            measured: gap_bound_leverage(
                spec.admission.worst_mark_gap_bps,
                spec.admission.liquidation_buffer_bps,
            ) as Amount,
        },
        GateReport {
            gate: Gate::FixingAgreement,
            passed: g6_fixing(spec),
            measured: 0,
        },
        GateReport {
            gate: Gate::Lifecycle,
            passed: g7_lifecycle(spec, s),
            measured: 0,
        },
        GateReport {
            gate: Gate::Budgets,
            passed: g8_budgets(spec, committed),
            measured: 0,
        },
        GateReport {
            gate: Gate::Segregation,
            passed: g9_segregation(spec),
            measured: 0,
        },
        GateReport {
            gate: Gate::Leverage,
            passed: g10_leverage(spec),
            measured: admitted_leverage(spec) as Amount,
        },
    ]
}

/// Whether every gate passed — the predicate §10 asks of a listing.
pub fn admission_passed(spec: &UnderlierSpec, s: &State, committed: Amount) -> bool {
    check_admission(spec, s, committed).iter().all(|r| r.passed)
}
