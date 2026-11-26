//! Shared bankruptcy-remote house vault primitives (`docs/build/BANKRUPTCY-REMOTE.md`; D-305).
//!
//! Both the EDGE casino house (`house.rs`) and the NDF/TRADE house (`forward.rs`) use this module
//! to enforce the six Papertrade-style bankruptcy-remote guarantees:
//!
//! 1. **Segregated backing:** the vault holds only its own ring-fenced MINE; it never borrows and
//!    never touches any other account, house, treasury, team, investor, or liquidity pool.
//! 2. **Player's own money first:** locked stake or margin always returns immediately and in full
//!    up to `returned.min(stake)`; only profit above principal is subject to vault backing.
//! 3. **Liabilities never exceed assets:** profit the backing cannot pay immediately is recorded
//!    in a strict FIFO claims queue (`Map<u64, Queued>`), and every unit of future income (player
//!    losses, fees, voluntary funding) drains the queue oldest-first before growing free backing
//!    (`queue_debt > 0 => backing == 0` at every block boundary).
//! 4. **Exposure caps:** worst-case payouts are checked against capacity and reserved up front.
//! 5. **Income waterfall:** holders, LPs, and sweeps receive nothing while `queue_debt > 0`.
//! 6. **Irreversible wind-down:** `Active -> WindingDown -> Retired`. Retirement is allowed even
//!    with unpaid queued claims; no reset can erase a queued claim, and late funding still drains
//!    the queue in strict FIFO order.

use crate::effect::Refusal;
use crate::num::{add, mul_div, part, sub, Amount};
use crate::state::Queued;
use crate::store::Map;
use crate::types::AccountId;

/// Papertrade Contract Set 2 insolvency ramp duration: 3 days (`72h` = `259,200,000 ms`).
pub const INSOLVENCY_RAMP_MS: u64 = 259_200_000;

/// Steady-state accrual multiplier in basis points (`10,000` = `1.00x`).
pub const ACCRUAL_BASE_BPS: u32 = 10_000;

/// Day-0 bootstrap ceiling at `tracked_lp == 0` in basis points (`20,000` = `2.00x`).
pub const ACCRUAL_BOOTSTRAP_MAX_BPS: u32 = 20_000;

/// Maximum underwater insolvency accrual multiplier in basis points (`20,000` = `2.00x`, V5.1).
pub const ACCRUAL_UNDERWATER_MAX_BPS: u32 = 20_000;

/// Rules v2 insolvency ramp duration: 24 hours (`86,400,000 ms`, PRRP-151).
pub const INSOLVENCY_RAMP_V2_MS: u64 = 86_400_000;

/// Rules v2 Day-0 bootstrap ceiling at `tracked_lp == 0` in basis points (`30,000` = `3.00x`, PRRP-151).
pub const ACCRUAL_BOOTSTRAP_MAX_BPS_V2: u32 = 30_000;

/// Rules v2 maximum underwater insolvency accrual multiplier in basis points (`40,000` = `4.00x`, PRRP-151).
pub const ACCRUAL_UNDERWATER_MAX_BPS_V2: u32 = 40_000;

/// Adaptive crowd-scaled capacity floor cold-start Day-0 seed (`5,000 MINE`, V4.2 R4).
pub const ADAPTIVE_K_MIN_COLD_START: Amount = 5_000 * crate::params::MINE;

/// Lower bound of adaptive crowd-scaled `effective_k_min` (`2,500 MINE`, V4.2 R4).
pub const ADAPTIVE_K_MIN_FLOOR: Amount = 2_500 * crate::params::MINE;

/// Upper bound of adaptive crowd-scaled `effective_k_min` (`250,000 MINE`, V4.2 R4).
pub const ADAPTIVE_K_MIN_CEIL: Amount = 250_000 * crate::params::MINE;

/// Queue-age threshold (`12h`) after which `effective_k_min` throttles by `50%` while `queue_debt > 0`.
pub const QUEUE_THROTTLE_AGE_MS: u64 = 12 * 3_600_000;

/// Lower bound (Day-0 starting value) of adaptive ratcheting `effective_lp_target` (`100,000 MINE`, V4.2 R4).
pub const ADAPTIVE_LP_TARGET_MIN: Amount = 100_000 * crate::params::MINE;

/// Upper bound of adaptive ratcheting `effective_lp_target` (`5,000,000 MINE`, V4.2 R4).
pub const ADAPTIVE_LP_TARGET_MAX: Amount = 5_000_000 * crate::params::MINE;

/// Deterministic integer exponential moving average step over a `window_days` window:
/// `((window_days - 1) * prev + today) / window_days` in exact 256-bit arithmetic
/// (initializing to `today` when `prev == 0`).
pub fn update_ema(prev: Amount, today: Amount, window_days: u128) -> Amount {
    if window_days <= 1 || prev == 0 {
        return today;
    }
    let num = crate::num::add_wide(crate::num::mul_wide(prev, window_days - 1), (0, today));
    crate::num::div_rem_wide(num.0, num.1, window_days).map_or(prev, |(q, _)| q)
}

/// Crowd-scaled adaptive capacity floor `effective_k_min` (V4.2 R4):
/// `clamp(5 * ema7_daily_gross_wins, 2_500 MINE, 250_000 MINE)`, using Day-0 cold-start
/// seed `base_k_min` (`5,000 MINE` in settled) while `ema7_daily_gross_wins == 0`.
/// When `queue_debt > 0` and queue age exceeds `12h`, halves `effective_k_min` gently so
/// long-shot exposure cannot deepen a stalled FIFO queue.
pub fn adaptive_k_min(
    base_k_min: Amount,
    ema7_daily_gross_wins: Amount,
    queue_debt: Amount,
    insolvent_since_ms: Option<u64>,
    now_ms: u64,
) -> Amount {
    let raw = if ema7_daily_gross_wins == 0 {
        if base_k_min > 0 {
            base_k_min
        } else {
            ADAPTIVE_K_MIN_COLD_START
        }
    } else {
        ema7_daily_gross_wins
            .saturating_mul(5)
            .clamp(ADAPTIVE_K_MIN_FLOOR, ADAPTIVE_K_MIN_CEIL)
    };
    if queue_debt > 0
        && insolvent_since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) > QUEUE_THROTTLE_AGE_MS)
    {
        (raw / 2).max(1)
    } else {
        raw
    }
}

/// Crowd-scaled upward-only ratcheting `effective_lp_target` (V4.2 R4):
/// `clamp(max(prev_ratcheted, 10 * ema30_daily_gross_wins), min(100_000 MINE, max_lp_target), max_lp_target)`.
/// Returns `0` when `max_lp_target == 0` (adaptive zero-bankroll mode disabled).
pub fn adaptive_lp_target(
    max_lp_target: Amount,
    prev_ratcheted: Amount,
    ema30_daily_gross_wins: Amount,
) -> Amount {
    if max_lp_target == 0 {
        return 0;
    }
    let min_target = ADAPTIVE_LP_TARGET_MIN.min(max_lp_target);
    let ceil_target = max_lp_target.min(ADAPTIVE_LP_TARGET_MAX);
    let from_ema = ema30_daily_gross_wins.saturating_mul(10);
    prev_ratcheted
        .max(from_ema)
        .clamp(min_target.min(ceil_target), ceil_target)
}

/// Papertrade Contract Set 2 auxiliary solvency state paired with a [`Vault`].
///
/// Kept as a separate struct so legacy NDF callers and Kani proofs on [`Vault`] remain unchanged
/// while `EDGE` (`HouseBank`) and `PERP` (`PoolLedger`) share exact three-bucket accounting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PapertradeState {
    /// Loss/funding proceeds parked while `queue_debt > 0`, earmarked strictly to drain the FIFO
    /// payout queue oldest-first via `harvest`, released to `backing` only when `queue_debt == 0`.
    pub side_bucket: Amount,
    /// Block timestamp (ms) when `tracked_lp` first went strictly negative (`< 0`); clears to
    /// `None` as soon as `tracked_lp >= 0`.
    pub insolvent_since_ms: Option<u64>,
}

/// Exact signed `tracked_lp = (backing + side_bucket) as i128 - queue_debt as i128`.
pub fn tracked_lp(backing: Amount, side_bucket: Amount, queue_debt: Amount) -> i128 {
    let assets = add(backing, side_bucket);
    let assets_i = i128::try_from(assets).unwrap_or(i128::MAX);
    let debt_i = i128::try_from(queue_debt).unwrap_or(i128::MAX);
    assets_i.saturating_sub(debt_i)
}

/// Synchronizes `insolvent_since_ms` with signed `tracked`: starts at `now_ms` when `tracked < 0`
/// and clears to `None` as soon as `tracked >= 0`.
pub fn sync_insolvency_clock(tracked: i128, insolvent_since_ms: &mut Option<u64>, now_ms: u64) {
    if tracked < 0 {
        if insolvent_since_ms.is_none() {
            *insolvent_since_ms = Some(now_ms);
        }
    } else {
        *insolvent_since_ms = None;
    }
}

/// Concave insolvency ramp in basis points (`10_000` = `1.00x` up to `20_000` = `2.00x` over
/// [`INSOLVENCY_RAMP_MS`] = 3 days, V5.1 calibration):
/// `u = min(1, elapsed_ms / 3d)` in `10_000` bps fixed-point,
/// `m_bps = 10_000 + u * (20_000 - u) / 10_000`, strictly capped at [`ACCRUAL_UNDERWATER_MAX_BPS`].
pub fn insolvency_ramp_bps(insolvent_since_ms: Option<u64>, now_ms: u64) -> u32 {
    let Some(since) = insolvent_since_ms else {
        return ACCRUAL_BASE_BPS;
    };
    let elapsed = now_ms.saturating_sub(since);
    let u: u128 = if elapsed >= INSOLVENCY_RAMP_MS {
        10_000
    } else {
        u128::from(elapsed) * 10_000 / u128::from(INSOLVENCY_RAMP_MS)
    };
    let boost = (u * (20_000 - u)) / 10_000;
    (ACCRUAL_BASE_BPS + boost as u32).min(ACCRUAL_UNDERWATER_MAX_BPS)
}

/// Combined zero-bankroll bootstrap & insolvency accrual multiplier in basis points (`10_000` = `1x`
/// to `20_000` = `2.00x`, V5.1 calibration):
/// - `lp_target == 0` or `tracked_lp >= lp_target`: `10_000` (`1.00x`, steady-state).
/// - `0 <= tracked_lp < lp_target`: linear decay from `20_000` (`2.00x`) at `0` to `10_000`
///   (`1.00x`) at `lp_target`.
/// - `tracked_lp < 0`: capped at `20_000` (`2.00x`) so pre-graduation boost never creates
///   positive-EV arb against the GraduationTreasury SPOT pool (`2.0 * 99 bps * 0.75 = 148.5 < 200 bps`).
pub fn bootstrap_accrual_bps(
    tracked_lp: i128,
    lp_target: Amount,
    insolvent_since_ms: Option<u64>,
    now_ms: u64,
) -> u32 {
    if lp_target == 0 {
        return ACCRUAL_BASE_BPS;
    }
    if tracked_lp < 0 {
        return insolvency_ramp_bps(insolvent_since_ms, now_ms)
            .clamp(ACCRUAL_BOOTSTRAP_MAX_BPS, ACCRUAL_UNDERWATER_MAX_BPS);
    }
    let cur = tracked_lp as u128;
    if cur >= lp_target {
        return ACCRUAL_BASE_BPS;
    }
    let deficit = lp_target - cur;
    let extra = mul_div(10_000, deficit, lp_target) as u32;
    (ACCRUAL_BASE_BPS + extra).min(ACCRUAL_BOOTSTRAP_MAX_BPS)
}

/// Exact piecewise-weighted refill basis for an ordinary-MINE loss `loss` refilling a pool from
/// `tracked_before` toward `lp_target`:
/// - `g_below0` (portion curing negative `tracked_before < 0`): weighted by underwater
///   [`bootstrap_accrual_bps`] (`2x..5x`).
/// - `g_bootstrap` (portion in `[0, lp_target)`): weighted by exact linear-ramp midpoint
///   (`2x -> 1x`).
/// - `g_above` (portion at or above `lp_target`): weighted at `1.00x`.
pub fn refill_weighted_basis(
    tracked_before: i128,
    loss: Amount,
    lp_target: Amount,
    insolvent_since_ms: Option<u64>,
    now_ms: u64,
) -> Amount {
    if loss == 0 {
        return 0;
    }
    if lp_target == 0 {
        return loss;
    }
    let g_below0 = if tracked_before < 0 {
        loss.min(tracked_before.unsigned_abs())
    } else {
        0
    };
    let w_below0 = if g_below0 > 0 {
        let m = bootstrap_accrual_bps(-1, lp_target, insolvent_since_ms, now_ms);
        part(g_below0, m)
    } else {
        0
    };
    let rem = loss - g_below0;
    let pos_start = if tracked_before < 0 {
        0
    } else {
        tracked_before as u128
    };
    let g_boot = if rem > 0 && pos_start < lp_target {
        rem.min(lp_target - pos_start)
    } else {
        0
    };
    let w_boot = if g_boot > 0 {
        let mid = pos_start + g_boot / 2;
        let m = bootstrap_accrual_bps(mid as i128, lp_target, None, now_ms);
        part(g_boot, m)
    } else {
        0
    };
    let g_above = rem - g_boot;
    add(add(w_below0, w_boot), g_above)
}

/// Rules v2 concave insolvency ramp in basis points (`30_000` = `3.00x` immediately up to
/// `40_000` = `4.00x` over [`INSOLVENCY_RAMP_V2_MS`] = 24h while `tracked_lp < 0`, PRRP-151):
/// `u = min(10_000, elapsed_ms * 10_000 / 24h)`,
/// `m_bps = 30_000 + u * (20_000 - u) / 10_000`, strictly capped at [`ACCRUAL_UNDERWATER_MAX_BPS_V2`].
pub fn insolvency_ramp_bps_v2(insolvent_since_ms: Option<u64>, now_ms: u64) -> u32 {
    let Some(since) = insolvent_since_ms else {
        return ACCRUAL_BOOTSTRAP_MAX_BPS_V2;
    };
    let elapsed = now_ms.saturating_sub(since);
    let u: u128 = if elapsed >= INSOLVENCY_RAMP_V2_MS {
        10_000
    } else {
        u128::from(elapsed) * 10_000 / u128::from(INSOLVENCY_RAMP_V2_MS)
    };
    let boost = (u * (20_000 - u)) / 10_000;
    (ACCRUAL_BOOTSTRAP_MAX_BPS_V2 + boost as u32).min(ACCRUAL_UNDERWATER_MAX_BPS_V2)
}

/// Rules v2 combined zero-bankroll bootstrap & insolvency accrual multiplier in basis points
/// (`10_000` = `1.00x` up to `40_000` = `4.00x`, PRRP-151):
/// - `lp_target == 0` or `tracked_lp >= lp_target`: `10_000` (`1.00x`, steady-state).
/// - `0 <= tracked_lp < lp_target`: linear ramp from `30_000` (`3.00x`) at `tracked_lp == 0`
///   down to `10_000` (`1.00x`) at `tracked_lp == lp_target`.
/// - `tracked_lp < 0`: starts at `30_000` (`3.00x`) immediately and ramps concavely up to
///   `40_000` (`4.00x`) over 24h ([`INSOLVENCY_RAMP_V2_MS`]).
pub fn bootstrap_accrual_bps_v2(
    tracked_lp: i128,
    lp_target: Amount,
    insolvent_since_ms: Option<u64>,
    now_ms: u64,
) -> u32 {
    if lp_target == 0 {
        return ACCRUAL_BASE_BPS;
    }
    if tracked_lp < 0 {
        return insolvency_ramp_bps_v2(insolvent_since_ms, now_ms)
            .clamp(ACCRUAL_BOOTSTRAP_MAX_BPS_V2, ACCRUAL_UNDERWATER_MAX_BPS_V2);
    }
    let cur = tracked_lp as u128;
    if cur >= lp_target {
        return ACCRUAL_BASE_BPS;
    }
    let deficit = lp_target - cur;
    let span = u128::from(ACCRUAL_BOOTSTRAP_MAX_BPS_V2 - ACCRUAL_BASE_BPS);
    let extra = mul_div(span, deficit, lp_target) as u32;
    (ACCRUAL_BASE_BPS + extra).min(ACCRUAL_BOOTSTRAP_MAX_BPS_V2)
}

/// Version-aware bootstrap & insolvency accrual multiplier: dispatches to [`bootstrap_accrual_bps_v2`]
/// when `rules_version >= 2` and preserves [`bootstrap_accrual_bps`] bit-for-bit for `rules_version < 2`.
pub fn bootstrap_accrual_bps_for_version(
    rules_version: u32,
    tracked_lp: i128,
    lp_target: Amount,
    insolvent_since_ms: Option<u64>,
    now_ms: u64,
) -> u32 {
    if rules_version >= 2 {
        bootstrap_accrual_bps_v2(tracked_lp, lp_target, insolvent_since_ms, now_ms)
    } else {
        bootstrap_accrual_bps(tracked_lp, lp_target, insolvent_since_ms, now_ms)
    }
}

/// Exact rules-v2 piecewise-weighted refill basis using [`bootstrap_accrual_bps_v2`].
pub fn refill_weighted_basis_v2(
    tracked_before: i128,
    loss: Amount,
    lp_target: Amount,
    insolvent_since_ms: Option<u64>,
    now_ms: u64,
) -> Amount {
    if loss == 0 {
        return 0;
    }
    if lp_target == 0 {
        return loss;
    }
    let g_below0 = if tracked_before < 0 {
        loss.min(tracked_before.unsigned_abs())
    } else {
        0
    };
    let w_below0 = if g_below0 > 0 {
        let m = bootstrap_accrual_bps_v2(-1, lp_target, insolvent_since_ms, now_ms);
        part(g_below0, m)
    } else {
        0
    };
    let rem = loss - g_below0;
    let pos_start = if tracked_before < 0 {
        0
    } else {
        tracked_before as u128
    };
    let g_boot = if rem > 0 && pos_start < lp_target {
        rem.min(lp_target - pos_start)
    } else {
        0
    };
    let w_boot = if g_boot > 0 {
        let mid = pos_start + g_boot / 2;
        let m = bootstrap_accrual_bps_v2(mid as i128, lp_target, None, now_ms);
        part(g_boot, m)
    } else {
        0
    };
    let g_above = rem - g_boot;
    add(add(w_below0, w_boot), g_above)
}

/// Lifecycle state of a bankruptcy-remote house vault.
///
/// Transitions are strictly monotonic and irreversible:
/// `Active -> WindingDown -> Retired`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum VaultStatus {
    /// Accepting new risk (bets, trades, obligations) and settling existing ones normally.
    #[default]
    Active,
    /// No new risk accepted; existing open positions still settle, stakes/margins return in full,
    /// and income drains queued claims in strict FIFO order.
    WindingDown,
    /// Terminal retired state. Open claims remain permanently recorded and payable in strict FIFO
    /// order if any backing arrives; no reset can erase a queued claim.
    Retired,
}

impl VaultStatus {
    /// Canonical single-byte wire tag (`0 = Active`, `1 = WindingDown`, `2 = Retired`).
    pub const fn as_u8(self) -> u8 {
        match self {
            VaultStatus::Active => 0,
            VaultStatus::WindingDown => 1,
            VaultStatus::Retired => 2,
        }
    }

    /// Reconstructs a status from its canonical single-byte tag.
    pub const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(VaultStatus::Active),
            1 => Some(VaultStatus::WindingDown),
            2 => Some(VaultStatus::Retired),
            _ => None,
        }
    }

    /// Canonical lowercase name for JSON views and indexers.
    pub const fn as_str(self) -> &'static str {
        match self {
            VaultStatus::Active => "active",
            VaultStatus::WindingDown => "winding_down",
            VaultStatus::Retired => "retired",
        }
    }

    /// Whether the vault accepts new exposure.
    pub const fn is_active(self) -> bool {
        matches!(self, VaultStatus::Active)
    }
}

/// Core state of a ring-fenced, bankruptcy-remote house vault.
///
/// Conservation identity (when all backing lives inside the vault):
/// `backing + paid + distributed == allocation + income`, and `queue_debt > 0 => backing == 0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vault {
    /// Genesis allocation plus any voluntary external funding.
    pub allocation: Amount,
    /// Free liquid MINE available to pay winners (always `0` while `queue_debt > 0`).
    pub backing: Amount,
    /// Cumulative income credited to the vault (player losses, trading fees).
    pub income: Amount,
    /// Cumulative profit paid to winners (immediately or via the FIFO queue).
    pub paid: Amount,
    /// Cumulative MINE distributed to holders/LPs or swept after the queue was clear.
    pub distributed: Amount,
    /// Worst-case profit exposure reserved up front against open obligations/books.
    pub reserved: Amount,
    /// Total unpaid profit waiting in the public FIFO claims queue (liability, not cash).
    pub queue_debt: Amount,
    /// Oldest live FIFO queue entry number.
    pub queue_head: u64,
    /// Next FIFO queue entry number to assign (one past the last entry).
    pub queue_tail: u64,
    /// Irreversible lifecycle status.
    pub status: VaultStatus,
}

/// Exact breakdown returned by [`Vault::settle_stake_first`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settlement {
    /// Principal returned immediately from the player's own locked stake/margin (`returned.min(stake)`).
    pub stake_returned: Amount,
    /// Profit paid immediately out of free vault backing.
    pub profit_paid: Amount,
    /// Profit shortfall appended to the FIFO claims queue.
    pub profit_queued: Amount,
    /// Forfeited stake credited to vault income (`stake.saturating_sub(returned)`).
    pub house_won: Amount,
    /// Total MINE drained from `house_won` into older FIFO queue entries during this settlement.
    pub queue_drained: Amount,
}

/// Read-only bankruptcy-remote telemetry shared across gateways, dashboards, and the indexer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultSnapshot {
    /// Free liquid backing MINE held by the vault.
    pub backing: Amount,
    /// Worst-case exposure currently reserved against open risk.
    pub reserved: Amount,
    /// Number of live entries waiting in the FIFO claims queue.
    pub queue_len: u64,
    /// Total unpaid MINE owed across all queued claims.
    pub queue_debt: Amount,
    /// Oldest waiting claim (entry number and record), if the queue is non-empty.
    pub next_to_pay: Option<(u64, Queued)>,
    /// Current lifecycle status.
    pub status: VaultStatus,
}

impl Vault {
    /// Constructs a new active vault funded with `allocation`.
    pub const fn new(allocation: Amount) -> Self {
        Self {
            allocation,
            backing: allocation,
            income: 0,
            paid: 0,
            distributed: 0,
            reserved: 0,
            queue_debt: 0,
            queue_head: 0,
            queue_tail: 0,
            status: VaultStatus::Active,
        }
    }

    /// Net equity: free backing less queued liabilities, floored at zero.
    pub const fn equity(&self) -> Amount {
        self.backing.saturating_sub(self.queue_debt)
    }

    /// Risk capacity `K = max(k_min, equity)` used to size exposure caps.
    pub fn capacity(&self, k_min: Amount) -> Amount {
        self.equity().max(k_min)
    }

    /// Number of waiting claims in `[queue_head, queue_tail)`.
    pub const fn queue_len(&self) -> u64 {
        self.queue_tail.saturating_sub(self.queue_head)
    }

    /// Whether new risk may be admitted (`Active` only).
    pub const fn may_admit(&self) -> bool {
        self.status.is_active()
    }

    /// Income waterfall gate: holders/LPs/sweeps may earn ONLY after the FIFO queue is clear.
    pub const fn may_distribute(&self) -> bool {
        self.queue_debt == 0
    }

    /// Checks per-item and aggregate exposure caps against `capacity` before reserving `added`.
    ///
    /// A `bps` of `0` means no cap for that dimension; `bps` up to `10_000` caps at `part(capacity, bps)`.
    pub fn check_reserve(
        &self,
        capacity: Amount,
        added: Amount,
        item_bps: u32,
        open_bps: u32,
        refusal: Refusal,
    ) -> Result<(), Refusal> {
        if item_bps > 0 && added > part(capacity, item_bps) {
            return Err(refusal);
        }
        let next_reserved = self.reserved.checked_add(added).ok_or(refusal)?;
        if open_bps > 0 && next_reserved > part(capacity, open_bps) {
            return Err(refusal);
        }
        Ok(())
    }

    /// Reserves `worst` exposure up front.
    pub fn reserve(&mut self, worst: Amount) {
        self.reserved = add(self.reserved, worst);
    }

    /// Releases `worst` reserved exposure when an obligation settles or is refunded.
    pub fn release(&mut self, worst: Amount) {
        self.reserved = sub(self.reserved, worst);
    }

    /// Drains free backing into the FIFO claims queue, oldest entry first (partial head payments
    /// allowed), calling `on_pay(entry, account, amount)` for each payment made.
    ///
    /// Returns the total MINE paid to waiting claimants. Upon return, either `queue_debt == 0` or
    /// `backing == 0`.
    pub fn harvest(
        &mut self,
        queue: &mut Map<u64, Queued>,
        mut on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        let mut drained: Amount = 0;
        while self.queue_debt > 0 && self.backing > 0 {
            let entry = self.queue_head;
            let Some(mut q) = queue.get(&entry).copied() else {
                // Defensive guard: reachable only if state was corrupted outside the kernel.
                if self.queue_head < self.queue_tail {
                    self.queue_head += 1;
                    continue;
                }
                break;
            };
            let pay = q.owed.min(self.backing);
            self.backing = sub(self.backing, pay);
            self.paid = add(self.paid, pay);
            self.queue_debt = sub(self.queue_debt, pay);
            q.owed -= pay;
            drained = add(drained, pay);
            if q.owed == 0 {
                queue.remove(&entry);
                self.queue_head += 1;
            } else {
                queue.insert(entry, q);
            }
            on_pay(entry, q.account, pay);
        }
        drained
    }

    /// Credits house income (forfeited stakes, trading fees) to backing and immediately harvests
    /// queued claims FIFO before any free backing accumulates.
    pub fn credit_income(
        &mut self,
        amount: Amount,
        queue: &mut Map<u64, Queued>,
        on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        if amount == 0 {
            return 0;
        }
        self.income = add(self.income, amount);
        self.backing = add(self.backing, amount);
        self.harvest(queue, on_pay)
    }

    /// Credits voluntary external backing (`allocation += amount`, `backing += amount`) and
    /// immediately harvests queued claims FIFO. Works in `Active`, `WindingDown`, and `Retired`.
    pub fn fund(
        &mut self,
        amount: Amount,
        queue: &mut Map<u64, Queued>,
        on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        if amount == 0 {
            return 0;
        }
        self.allocation = add(self.allocation, amount);
        self.backing = add(self.backing, amount);
        self.harvest(queue, on_pay)
    }

    /// Settles winning `profit` above principal: paid from `backing` only when the queue is clear;
    /// any shortfall (or all of `profit` while claims wait) is appended to the FIFO queue.
    ///
    /// Returns `(paid_now, queued)`.
    pub fn settle_profit(
        &mut self,
        account: AccountId,
        origin: u64,
        profit: Amount,
        queue: &mut Map<u64, Queued>,
    ) -> (Amount, Amount) {
        if profit == 0 {
            return (0, 0);
        }
        let paid = if self.queue_debt == 0 {
            let p = profit.min(self.backing);
            self.backing = sub(self.backing, p);
            self.paid = add(self.paid, p);
            p
        } else {
            0
        };
        let queued = profit - paid;
        if queued > 0 {
            let entry = self.queue_tail;
            self.queue_tail += 1;
            self.queue_debt = add(self.queue_debt, queued);
            queue.insert(
                entry,
                Queued {
                    account,
                    owed: queued,
                    round: origin,
                },
            );
        }
        (paid, queued)
    }

    /// Canonical Papertrade-style settlement:
    /// 1. Player's own money first: `stake_returned = returned.min(stake)`.
    /// 2. If `returned < stake`, forfeited principal enters vault income and drains the FIFO queue.
    /// 3. If `returned > stake`, profit pays from backing only if the queue is clear, else queues FIFO.
    pub fn settle_stake_first(
        &mut self,
        account: AccountId,
        origin: u64,
        stake: Amount,
        returned: Amount,
        queue: &mut Map<u64, Queued>,
        on_queue_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Settlement {
        let stake_returned = returned.min(stake);
        if returned < stake {
            let house_won = stake - returned;
            let queue_drained = self.credit_income(house_won, queue, on_queue_pay);
            Settlement {
                stake_returned,
                profit_paid: 0,
                profit_queued: 0,
                house_won,
                queue_drained,
            }
        } else {
            let profit = returned - stake;
            let (profit_paid, profit_queued) = self.settle_profit(account, origin, profit, queue);
            Settlement {
                stake_returned,
                profit_paid,
                profit_queued,
                house_won: 0,
                queue_drained: 0,
            }
        }
    }

    /// Moves `amount` from free backing to `distributed` ONLY when the FIFO queue is clear.
    ///
    /// Returns `true` if `amount` was committed, or `false` if blocked by queued claims or
    /// insufficient backing.
    pub fn distribute(&mut self, amount: Amount) -> bool {
        if amount == 0 || !self.may_distribute() || amount > self.backing {
            return false;
        }
        self.backing = sub(self.backing, amount);
        self.distributed = add(self.distributed, amount);
        true
    }

    /// Transitions `Active -> WindingDown`. Irreversible; preserves all open obligations and queued
    /// claims untouched.
    pub fn wind_down(&mut self, refusal: Refusal) -> Result<(), Refusal> {
        if self.status != VaultStatus::Active {
            return Err(refusal);
        }
        self.status = VaultStatus::WindingDown;
        Ok(())
    }

    /// Transitions `WindingDown -> Retired` once no open positions remain (`reserved == 0` and
    /// `no_open_items`). Allowed even while `queue_debt > 0`; queued claims are never erased.
    pub fn retire(&mut self, no_open_items: bool, refusal: Refusal) -> Result<(), Refusal> {
        if self.status != VaultStatus::WindingDown || !no_open_items || self.reserved != 0 {
            return Err(refusal);
        }
        self.status = VaultStatus::Retired;
        Ok(())
    }

    /// Exact vault conservation identity: `backing + paid + distributed == allocation + income`.
    pub fn conserved(&self) -> bool {
        add(add(self.backing, self.paid), self.distributed) == add(self.allocation, self.income)
    }

    /// Checks all FIFO queue and status invariants (usable both for standalone vaults and for
    /// vaults like the NDF maker whose backing also flows into and out of a collateral pot).
    pub fn check_queue_and_status(
        &self,
        queue: &Map<u64, Queued>,
        expected_reserved: Amount,
    ) -> Result<(), &'static str> {
        if self.queue_head > self.queue_tail {
            return Err("vault queue head passed tail");
        }
        let mut debt: Amount = 0;
        for (entry, q) in queue {
            if *entry < self.queue_head || *entry >= self.queue_tail || q.owed == 0 {
                return Err("a queue entry is out of its order or owed nothing");
            }
            debt = add(debt, q.owed);
        }
        if debt != self.queue_debt || (debt > 0 && self.backing > 0) {
            return Err("the queue's debt is not its entries', or cash waits beside it");
        }
        if self.reserved != expected_reserved {
            return Err("reserved exposure does not match open obligations");
        }
        if self.status == VaultStatus::Retired && self.reserved != 0 {
            return Err("a retired vault still holds open reserved exposure");
        }
        Ok(())
    }

    /// Full invariant check: conservation plus queue and lifecycle invariants.
    pub fn check_invariants(
        &self,
        queue: &Map<u64, Queued>,
        expected_reserved: Amount,
    ) -> Result<(), &'static str> {
        if !self.conserved() {
            return Err("vault backing moved outside conservation identity");
        }
        self.check_queue_and_status(queue, expected_reserved)
    }

    /// Three-bucket Papertrade Contract Set 2 conservation identity:
    /// `backing + side_bucket + paid + distributed == allocation + income`.
    pub fn conserved_papertrade(&self, side_bucket: Amount) -> bool {
        add(
            add(add(self.backing, side_bucket), self.paid),
            self.distributed,
        ) == add(self.allocation, self.income)
    }

    /// Parks incoming loss proceeds into `side_bucket` while `queue_debt > 0` (or directly into
    /// free `backing` when the queue is clear) and updates `insolvent_since_ms`.
    pub fn park_income_papertrade(
        &mut self,
        pt: &mut PapertradeState,
        amount: Amount,
        now_ms: u64,
    ) {
        if amount == 0 {
            return;
        }
        self.income = add(self.income, amount);
        if self.queue_debt > 0 {
            pt.side_bucket = add(pt.side_bucket, amount);
        } else {
            self.backing = add(self.backing, amount);
        }
        let tracked = tracked_lp(self.backing, pt.side_bucket, self.queue_debt);
        sync_insolvency_clock(tracked, &mut pt.insolvent_since_ms, now_ms);
    }

    /// Three-bucket FIFO harvest: drains `side_bucket` oldest-first into `queue`, then drains any
    /// remaining `backing`, releases residual `side_bucket` into `backing` ONLY once `queue_debt == 0`,
    /// and synchronizes `insolvent_since_ms`.
    pub fn harvest_papertrade(
        &mut self,
        pt: &mut PapertradeState,
        queue: &mut Map<u64, Queued>,
        now_ms: u64,
        mut on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        let mut drained: Amount = 0;
        while self.queue_debt > 0 && pt.side_bucket > 0 {
            let entry = self.queue_head;
            let Some(mut q) = queue.get(&entry).copied() else {
                if self.queue_head < self.queue_tail {
                    self.queue_head += 1;
                    continue;
                }
                break;
            };
            let pay = q.owed.min(pt.side_bucket);
            pt.side_bucket = sub(pt.side_bucket, pay);
            self.paid = add(self.paid, pay);
            self.queue_debt = sub(self.queue_debt, pay);
            q.owed -= pay;
            drained = add(drained, pay);
            if q.owed == 0 {
                queue.remove(&entry);
                self.queue_head += 1;
            } else {
                queue.insert(entry, q);
            }
            on_pay(entry, q.account, pay);
        }
        if self.queue_debt > 0 && self.backing > 0 {
            drained = add(drained, self.harvest(queue, on_pay));
        }
        if self.queue_debt == 0 && pt.side_bucket > 0 {
            self.backing = add(self.backing, pt.side_bucket);
            pt.side_bucket = 0;
        }
        let tracked = tracked_lp(self.backing, pt.side_bucket, self.queue_debt);
        sync_insolvency_clock(tracked, &mut pt.insolvent_since_ms, now_ms);
        drained
    }

    /// Credits income via `side_bucket` (when `queue_debt > 0`) and immediately harvests FIFO.
    pub fn credit_income_papertrade(
        &mut self,
        pt: &mut PapertradeState,
        amount: Amount,
        queue: &mut Map<u64, Queued>,
        now_ms: u64,
        on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        if amount == 0 {
            return 0;
        }
        self.park_income_papertrade(pt, amount, now_ms);
        self.harvest_papertrade(pt, queue, now_ms, on_pay)
    }

    /// Credits voluntary funding via `side_bucket` (when `queue_debt > 0`) and immediately harvests FIFO.
    pub fn fund_papertrade(
        &mut self,
        pt: &mut PapertradeState,
        amount: Amount,
        queue: &mut Map<u64, Queued>,
        now_ms: u64,
        on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        if amount == 0 {
            return 0;
        }
        self.allocation = add(self.allocation, amount);
        if self.queue_debt > 0 {
            pt.side_bucket = add(pt.side_bucket, amount);
        } else {
            self.backing = add(self.backing, amount);
        }
        self.harvest_papertrade(pt, queue, now_ms, on_pay)
    }

    /// Papertrade Contract Set 2 stake-first three-bucket settlement:
    /// - Original stake returns first (`returned.min(stake)`).
    /// - Loss proceeds park in `side_bucket` when `queue_debt > 0` and harvest FIFO immediately.
    /// - Winning profit pays from free `backing` only when `queue_debt == 0`, else queues FIFO
    ///   and starts `insolvent_since_ms`.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit Papertrade settlement inputs avoid wrapper churn on hot path"
    )]
    pub fn settle_stake_first_papertrade(
        &mut self,
        pt: &mut PapertradeState,
        account: AccountId,
        origin: u64,
        stake: Amount,
        returned: Amount,
        queue: &mut Map<u64, Queued>,
        now_ms: u64,
        on_queue_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Settlement {
        let stake_returned = returned.min(stake);
        if returned < stake {
            let house_won = stake - returned;
            let queue_drained =
                self.credit_income_papertrade(pt, house_won, queue, now_ms, on_queue_pay);
            Settlement {
                stake_returned,
                profit_paid: 0,
                profit_queued: 0,
                house_won,
                queue_drained,
            }
        } else {
            let profit = returned - stake;
            let (profit_paid, profit_queued) = self.settle_profit(account, origin, profit, queue);
            let tracked = tracked_lp(self.backing, pt.side_bucket, self.queue_debt);
            sync_insolvency_clock(tracked, &mut pt.insolvent_since_ms, now_ms);
            Settlement {
                stake_returned,
                profit_paid,
                profit_queued,
                house_won: 0,
                queue_drained: 0,
            }
        }
    }

    /// Full Papertrade Contract Set 2 invariant check at block boundary.
    pub fn check_invariants_papertrade(
        &self,
        pt: &PapertradeState,
        queue: &Map<u64, Queued>,
        expected_reserved: Amount,
    ) -> Result<(), &'static str> {
        if !self.conserved_papertrade(pt.side_bucket) {
            return Err("vault three-bucket backing moved outside conservation identity");
        }
        if self.queue_debt > 0 && pt.side_bucket > 0 {
            return Err("unharvested side_bucket funds wait beside unpaid FIFO queue");
        }
        let tracked = tracked_lp(self.backing, pt.side_bucket, self.queue_debt);
        if (tracked < 0) != pt.insolvent_since_ms.is_some() {
            return Err("insolvency clock disagrees with signed tracked_lp");
        }
        self.check_queue_and_status(queue, expected_reserved)
    }

    /// Produces a read-only telemetry snapshot for gateways, dashboards, and indexers.
    pub fn snapshot(&self, queue: &Map<u64, Queued>) -> VaultSnapshot {
        let next_to_pay = if self.queue_debt > 0 {
            queue
                .get(&self.queue_head)
                .copied()
                .map(|q| (self.queue_head, q))
        } else {
            None
        };
        VaultSnapshot {
            backing: self.backing,
            reserved: self.reserved,
            queue_len: self.queue_len(),
            queue_debt: self.queue_debt,
            next_to_pay,
            status: self.status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: AccountId = AccountId([1; 32]);
    const BOB: AccountId = AccountId([2; 32]);

    #[test]
    fn stake_returns_first_and_unpaid_profit_queues_fifo() {
        let mut v = Vault::new(50);
        let mut q = Map::new();

        // Alice stakes 100 and wins 180 (profit 80): 100 stake returns immediately, 50 paid, 30 queued.
        let s1 = v.settle_stake_first(ALICE, 1, 100, 180, &mut q, |_, _, _| {});
        assert_eq!(s1.stake_returned, 100);
        assert_eq!(s1.profit_paid, 50);
        assert_eq!(s1.profit_queued, 30);
        assert_eq!(v.backing, 0);
        assert_eq!(v.queue_debt, 30);
        assert!(!v.may_distribute());
        assert!(v.check_invariants(&q, 0).is_ok());

        // Bob stakes 20 and wins 45 (profit 25): queue non-empty, so whole 25 queues behind Alice.
        let s2 = v.settle_stake_first(BOB, 2, 20, 45, &mut q, |_, _, _| {});
        assert_eq!(s2.stake_returned, 20);
        assert_eq!(s2.profit_paid, 0);
        assert_eq!(s2.profit_queued, 25);
        assert_eq!(v.queue_len(), 2);
        assert_eq!(v.queue_debt, 55);

        // Income of 40 arrives: Alice gets 30 (cleared), Bob gets 10 (15 left), backing stays 0.
        let mut pays = Vec::new();
        let drained = v.credit_income(40, &mut q, |entry, who, amt| pays.push((entry, who, amt)));
        assert_eq!(drained, 40);
        assert_eq!(pays, vec![(0, ALICE, 30), (1, BOB, 10)]);
        assert_eq!(v.backing, 0);
        assert_eq!(v.queue_debt, 15);
        assert_eq!(v.queue_len(), 1);
        assert!(!v.distribute(1));
        assert!(v.check_invariants(&q, 0).is_ok());
    }

    #[test]
    fn wind_down_and_retire_preserve_unpaid_claims_and_drain_on_late_funding() {
        let mut v = Vault::new(10);
        let mut q = Map::new();
        let _ = v.settle_stake_first(ALICE, 7, 100, 140, &mut q, |_, _, _| {});
        assert_eq!(v.queue_debt, 30);

        v.wind_down(Refusal::HouseShut).unwrap();
        assert!(!v.may_admit());
        // Cannot wind down twice.
        assert!(v.wind_down(Refusal::HouseShut).is_err());

        // Can retire with open claims once no open obligations remain.
        v.retire(true, Refusal::HouseShut).unwrap();
        assert_eq!(v.status, VaultStatus::Retired);
        assert_eq!(v.queue_debt, 30);
        assert_eq!(v.snapshot(&q).next_to_pay.unwrap().1.account, ALICE);

        // Late funding drains the retired vault's queue FIFO.
        let mut paid = Vec::new();
        v.fund(50, &mut q, |e, a, amt| paid.push((e, a, amt)));
        assert_eq!(paid, vec![(0, ALICE, 30)]);
        assert_eq!(v.queue_debt, 0);
        assert_eq!(v.backing, 20);
        assert!(v.check_invariants(&q, 0).is_ok());
    }
}
