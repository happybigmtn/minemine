//! Staking (GDD 9.6, 9.7; invariant 11): no term during incubation, a notice to leave, one window
//! to choose a lock, and from the crossing a lock that counts down and cannot be shortened.

use crate::effect::Refusal;
use crate::num::{add, part, Amount};
use crate::state::{Stake, State};
use crate::types::AccountId;

/// Maximum due stake expiries drained per `release_due` call (D-505 bounded block work).
pub const MAX_STAKE_RELEASES_PER_CALL: usize = 256;

fn sync_expiry(s: &mut State, who: AccountId, old: Stake, new: Stake) {
    if old.leaving > 0 {
        s.stake_expiries.remove(&(old.leave_day, who));
    }
    if old.staked > 0 && old.lock_end_day > 0 {
        s.stake_expiries.remove(&(old.lock_end_day, who));
    }
    if new.leaving > 0 {
        s.stake_expiries.insert((new.leave_day, who));
    }
    if new.staked > 0 && new.lock_end_day > 0 {
        s.stake_expiries.insert((new.lock_end_day, who));
    }
}

/// Stakes MINE from an account's balance.
pub(crate) fn stake(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    months: u8,
) -> Result<(), Refusal> {
    stake_inner(s, who, amount, months, false)
}

/// Stakes MINE from a custody account via a quorum-approved `custody::Action::Stake`.
pub(crate) fn stake_custody(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    months: u8,
) -> Result<(), Refusal> {
    stake_inner(s, who, amount, months, true)
}

fn stake_inner(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    months: u8,
    via_custody: bool,
) -> Result<(), Refusal> {
    if !s.opened.staking {
        return Err(Refusal::StakingShut);
    }
    // MINE in a rule-bound account cannot be staked: nothing signs for it. The project's service
    // keys are held to the same rule.
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if months > s.params.max_months {
        return Err(Refusal::BadTerm);
    }
    let was = s.stakes.get(&who).copied().unwrap_or_default();
    let mut next = was;
    let end = s.day.saturating_add(months as u64 * s.params.month_days);
    if !s.ending.done {
        // During incubation a stake has no term. In the window it may name the one it will carry.
        if months > 0 {
            if !s.in_window() {
                return Err(Refusal::BadTerm);
            }
            if months < was.months {
                return Err(Refusal::LockShortened);
            }
            next.months = months;
        }
    } else if was.staked > 0 {
        // Adding to a lock keeps its end, or moves it later.
        if months > 0 {
            if end < was.lock_end_day {
                return Err(Refusal::LockShortened);
            }
            next.months = months;
            next.lock_end_day = end;
        }
    } else {
        // After the crossing a new stake needs a term.
        if months == 0 {
            return Err(Refusal::BadTerm);
        }
        next.months = months;
        next.lock_end_day = end;
    }
    // Ordinary MINE, mined MINE among it, unchecked within what the account may have in play
    // (decision 150; `State::debit`).
    if via_custody {
        s.debit_custody(who, amount)?;
    } else {
        s.debit(who, amount)?;
    }
    let today = s.day + 1;
    let account = s.account(who);
    if account.active_day == 0 {
        account.active_day = today;
    }
    next.staked = add(next.staked, amount);
    s.stakes.insert(who, next);
    sync_expiry(s, who, was, next);
    Ok(())
}

/// Stakes by a standing instruction, with the term the instruction carries where one is needed.
pub(crate) fn stake_by_rule(s: &mut State, who: AccountId, amount: Amount) -> Result<(), Refusal> {
    let carried = s
        .accounts
        .get(&who)
        .map_or(0, |a| a.instructions.stake_months);
    let has_stake = s.stakes.get(&who).is_some_and(|x| x.staked > 0);
    let months = if s.ending.done {
        if has_stake {
            0
        } else {
            carried
        }
    } else if s.in_window() && carried >= s.stakes.get(&who).map_or(0, |x| x.months) {
        carried
    } else {
        0
    };
    stake(s, who, amount, months)
}

/// Gives notice on part of a stake. It earns nothing while it leaves.
pub(crate) fn unstake(s: &mut State, who: AccountId, amount: Amount) -> Result<(), Refusal> {
    if s.ending.done {
        return Err(Refusal::Locked);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let leave_day = s.day.saturating_add(s.params.notice_days);
    let was = *s.stakes.get(&who).ok_or(Refusal::NoStake)?;
    if was.staked < amount {
        return Err(Refusal::NoStake);
    }
    let mut next = was;
    next.staked -= amount;
    next.leaving = add(next.leaving, amount);
    next.leave_day = next.leave_day.max(leave_day);
    s.stakes.insert(who, next);
    sync_expiry(s, who, was, next);
    Ok(())
}

/// In the window, chooses the term the stake is locked for at the crossing.
pub(crate) fn choose_term(s: &mut State, who: AccountId, months: u8) -> Result<(), Refusal> {
    if s.ending.done || !s.in_window() {
        return Err(Refusal::NotInWindow);
    }
    if months == 0 || months > s.params.max_months {
        return Err(Refusal::BadTerm);
    }
    let stake = s.stakes.get_mut(&who).ok_or(Refusal::NoStake)?;
    if stake.staked == 0 {
        return Err(Refusal::NoStake);
    }
    if months < stake.months {
        return Err(Refusal::LockShortened);
    }
    stake.months = months;
    Ok(())
}

/// After the crossing, extends a lock to `months` from today. A lock cannot be shortened.
pub(crate) fn extend(s: &mut State, who: AccountId, months: u8) -> Result<(), Refusal> {
    if !s.ending.done || months == 0 || months > s.params.max_months {
        return Err(Refusal::BadTerm);
    }
    let end = s.day.saturating_add(months as u64 * s.params.month_days);
    let was = *s.stakes.get(&who).ok_or(Refusal::NoStake)?;
    if was.staked == 0 {
        return Err(Refusal::NoStake);
    }
    if end < was.lock_end_day {
        return Err(Refusal::LockShortened);
    }
    let mut next = was;
    next.months = months;
    next.lock_end_day = end;
    s.stakes.insert(who, next);
    sync_expiry(s, who, was, next);
    Ok(())
}

/// A stake's weight today (GDD 9.6): MINE staked, times the play boost, times the months left on
/// its lock once locks run. The boost is 1 plus credits over stake, capped, so the boosted stake
/// is the stake plus the smaller of the credits and the cap: no division.
pub fn weight(s: &State, who: &AccountId, stake: &Stake) -> Amount {
    let credits = s.effective_credits(who);
    let boosted = add(
        stake.staked,
        credits.min(part(stake.staked, s.params.boost_extra_bps)),
    );
    if !s.ending.done {
        return boosted;
    }
    let days_left = stake.lock_end_day.saturating_sub(s.day);
    let months_left = days_left
        .div_ceil(s.params.month_days)
        .clamp(1, s.params.max_months as u64);
    boosted.saturating_mul(months_left as Amount)
}

/// Drains up to [`MAX_STAKE_RELEASES_PER_CALL`] due stakes (`expiry_day <= s.day`) from
/// `State::stake_expiries`, returning unbonded or unlocked MINE without scanning all stakes (D-505).
pub(crate) fn release_due(s: &mut State) {
    if s.stake_expiries.is_empty() {
        return;
    }
    let (day, done) = (s.day, s.ending.done);
    let due = s.stake_expiries.first_up_to(
        &(day, AccountId([0xff; 32])),
        MAX_STAKE_RELEASES_PER_CALL,
    );
    if due.is_empty() {
        return;
    }
    let mut out: Vec<(AccountId, Amount)> = Vec::new();
    for (exp_day, id) in due {
        s.stake_expiries.remove(&(exp_day, id));
        let Some(was) = s.stakes.get(&id).copied() else {
            continue;
        };
        let mut next = was;
        let mut released: Amount = 0;
        if next.leaving > 0 && day >= next.leave_day {
            released = add(released, core::mem::take(&mut next.leaving));
        }
        if done && next.staked > 0 && day >= next.lock_end_day {
            released = add(released, core::mem::take(&mut next.staked));
            next.lock_end_day = 0;
        }
        if next.staked == 0 && next.leaving == 0 {
            s.stakes.remove(&id);
        } else if next != was {
            s.stakes.insert(id, next);
        }
        // Re-index any remaining future expiry on this stake.
        if next.leaving > 0 {
            s.stake_expiries.insert((next.leave_day, id));
        }
        if next.staked > 0 && next.lock_end_day > 0 {
            s.stake_expiries.insert((next.lock_end_day, id));
        }
        if released > 0 {
            out.push((id, released));
        }
    }
    give_back(s, out);
}

/// Returns what left stakes to their accounts, as ordinary MINE.
fn give_back(s: &mut State, out: Vec<(AccountId, Amount)>) {
    for (id, amount) in out {
        s.credit(id, amount);
    }
}

/// At the crossing: chosen terms begin to count down, and a stake whose owner chose nothing leaves.
pub(crate) fn crossing(s: &mut State) {
    let (day, month_days) = (s.day, s.params.month_days);
    let mut out: Vec<(AccountId, Amount)> = Vec::new();
    let mut new_expiries: Vec<(u64, AccountId)> = Vec::new();
    s.stakes.for_each_mut(|id, stake| {
        if stake.months == 0 {
            if stake.staked > 0 {
                out.push((*id, core::mem::take(&mut stake.staked)));
            }
        } else {
            stake.lock_end_day = day.saturating_add(stake.months as u64 * month_days);
            if stake.staked > 0 && stake.lock_end_day > 0 {
                new_expiries.push((stake.lock_end_day, *id));
            }
        }
    });
    for entry in new_expiries {
        s.stake_expiries.insert(entry);
    }
    s.stakes
        .retain(|_, stake| stake.staked > 0 || stake.leaving > 0);
    give_back(s, out);
}

// ---- Unified D-495 Vote-Escrow Staking ----

/// Thirty-day month in milliseconds (D-495).
pub const MONTH_MS: u64 = 30 * 86_400_000;
/// Thirty-day month in seconds (used as the common weight denominator).
pub const MONTH_SECS: u64 = 30 * 86_400;

/// Pool-level vote-escrow accounting for one `StakeToken` (D-495).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VePool {
    /// Total principal currently locked across all positions for this token.
    pub total_locked: Amount,
    /// Undistributed MINE fees waiting for the next epoch settlement (carries forward when weight == 0).
    pub pending_fees: Amount,
    /// Cumulative MINE allocated via `acc_r` / `acc_er` across settled epochs.
    pub settled_fees: Amount,
    /// Cumulative MINE withdrawn from `claimable_mine` via `VeClaim` or `VeWithdraw`.
    pub claimed_fees: Amount,
    /// Most recent finalized epoch settled for this pool.
    pub last_settled_epoch: u64,
    /// Total eligible voting weight at `last_settled_epoch`'s closing boundary.
    pub last_total_weight: u128,
    /// Alternating tie-breaker for odd-wei 50/50 fee splits (`fee_router`).
    pub odd_to_mine: bool,
    /// Linearly streaming fee reservoir waiting to drip over `ve_stream_epochs` (`staking_timing`).
    pub stream_reservoir: Amount,
    /// Constant per-epoch drip amount calculated when fees enter `stream_reservoir`.
    pub stream_per_epoch: Amount,
    /// Next epoch index yet to settle (`last_settled_epoch + 1` once any epoch has settled).
    pub next_settle_epoch: u64,
    /// Sum of active segment biases (little-endian `u256`) entering epoch `next_settle_epoch`.
    pub active_bias: [u64; 4],
    /// Sum of active segment slopes (little-endian `u256`) entering epoch `next_settle_epoch`.
    pub active_slope: [u64; 4],
    /// Cumulative reward-per-weight accumulator scaled by `2^96` (`sum_e delta_r_e`).
    pub acc_r: [u64; 4],
    /// Cumulative epoch-weighted reward-per-weight accumulator scaled by `2^96` (`sum_e e * delta_r_e`).
    pub acc_er: [u64; 4],
    /// Cumulative MINE materialized into individual `VeLock::claimable_mine` balances.
    pub materialized_fees: Amount,
}

/// Origin classification of a vote-escrow lock (Fable V4.2 R9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum LockOrigin {
    /// Organic lock created from earned, purchased, or custody tokens (`100%` weight).
    #[default]
    Standard = 0,
    /// Pre-genesis Loss-Claim airdrop lock (`60`-month lock duration, `24`-month / `40%` effective weight).
    LossClaim = 1,
}

impl LockOrigin {
    /// Stable wire tag for state-leaf encoding.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a wire tag into [`LockOrigin`].
    pub const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Standard),
            1 => Some(Self::LossClaim),
            _ => None,
        }
    }
}

/// Loss-Claim effective voting weight numerator (`24` of `60` months = `40%`, Fable V4.2 R9).
pub const LOSS_CLAIM_WEIGHT_NUM: Amount = 24;
/// Loss-Claim effective voting weight denominator (`60` months, Fable V4.2 R9).
pub const LOSS_CLAIM_WEIGHT_DEN: Amount = 60;

/// Effective weight-bearing principal of a `VeLock`: organic principal counts at `100%`,
/// while `loss_claim_amount` counts at `24 / 60 = 40%` while remaining locked for the full term.
pub fn effective_ve_principal(amount: Amount, loss_claim_amount: Amount) -> Amount {
    let lc = loss_claim_amount.min(amount);
    let organic = amount - lc;
    add(
        organic,
        crate::num::mul_div(lc, LOSS_CLAIM_WEIGHT_NUM, LOSS_CLAIM_WEIGHT_DEN),
    )
}

/// One account's vote-escrow position in one `StakeToken` pool (D-495).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VeLock {
    /// Principal tokens locked (`> 0` for all stored positions).
    pub amount: Amount,
    /// Unlock timestamp in milliseconds.
    pub unlock_ms: u64,
    /// When true, holds the lock continuously at `max_months` with full weight until disabled.
    pub auto_extend: bool,
    /// First epoch whose closing boundary includes this position.
    pub eligible_epoch: u64,
    /// Settled MINE fees awaiting claim.
    pub claimable_mine: Amount,
    /// Newly locked or added principal still inside `ve_warmup_epochs`.
    pub pending_amount: Amount,
    /// Epoch at which `pending_amount` completes warmup and becomes reward-eligible.
    pub pending_eligible_epoch: u64,
    /// Earliest unsettled epoch checkpoint for lazy accumulator settlement of this position.
    pub next_earn_epoch: u64,
    /// Origin classification of this lock (`LossClaim` if it holds any airdrop principal, R9).
    pub origin: LockOrigin,
    /// Portion of `amount` originating from a pre-genesis Loss-Claim airdrop (`40%` weight, R9).
    pub loss_claim_amount: Amount,
}

/// Scheduled affine weight delta at `(StakeToken, epoch)` for O(1) vote-escrow settlement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VeEpochDelta {
    /// Total positive segment bias entering at `epoch`.
    pub bias_add: [u64; 4],
    /// Total expired/exiting segment bias leaving before `epoch`.
    pub bias_sub: [u64; 4],
    /// Total positive segment slope entering at `epoch`.
    pub slope_add: [u64; 4],
    /// Total expired/exiting segment slope leaving before `epoch`.
    pub slope_sub: [u64; 4],
    /// Number of registered segment boundaries requiring an `(acc_r, acc_er)` snapshot upon crossing `epoch`.
    pub snapshot_refs: u64,
}

impl VeEpochDelta {
    fn is_zero(&self) -> bool {
        self.bias_add == [0; 4]
            && self.bias_sub == [0; 4]
            && self.slope_add == [0; 4]
            && self.slope_sub == [0; 4]
            && self.snapshot_refs == 0
    }
}

/// Ref-counted `(acc_r, acc_er)` snapshot captured immediately before settling `epoch`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VeEpochSnapshot {
    /// Value of `VePool::acc_r` immediately before `epoch` settled.
    pub acc_r: [u64; 4],
    /// Value of `VePool::acc_er` immediately before `epoch` settled.
    pub acc_er: [u64; 4],
    /// Number of active/unsettled lock segments anchored to this epoch boundary.
    pub refs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LockSegment {
    start: u64,
    end: u64,
    bias: [u64; 4],
    slope: [u64; 4],
}

fn u256_add(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let sum = u128::from(a[i]) + u128::from(b[i]) + carry;
        out[i] = sum as u64;
        carry = sum >> 64;
    }
    out
}

fn u256_sub(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let mut lt = false;
    for i in (0..4).rev() {
        if a[i] != b[i] {
            lt = a[i] < b[i];
            break;
        }
    }
    if lt {
        return [0u64; 4];
    }
    let mut out = [0u64; 4];
    let mut borrow = 0u128;
    for i in 0..4 {
        let av = u128::from(a[i]);
        let bv = u128::from(b[i]) + borrow;
        if av >= bv {
            out[i] = (av - bv) as u64;
            borrow = 0;
        } else {
            out[i] = ((1u128 << 64) + av - bv) as u64;
            borrow = 1;
        }
    }
    out
}

fn u256_from_u128(v: u128) -> [u64; 4] {
    [v as u64, (v >> 64) as u64, 0, 0]
}

fn u256_mul_u64(a: [u64; 4], m: u64) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    let mu = u128::from(m);
    for i in 0..4 {
        let prod = u128::from(a[i]) * mu + carry;
        out[i] = prod as u64;
        carry = prod >> 64;
    }
    out
}

fn u256_mul_u128_u64(a: u128, b: u64) -> [u64; 4] {
    u256_mul_u64(u256_from_u128(a), b)
}

fn u256_sub_mul_u64(bias: [u64; 4], slope: [u64; 4], e: u64) -> u128 {
    let mut se = [0u64; 5];
    let mut carry = 0u128;
    let eu = u128::from(e);
    for i in 0..4 {
        let prod = u128::from(slope[i]) * eu + carry;
        se[i] = prod as u64;
        carry = prod >> 64;
    }
    se[4] = carry as u64;
    if se[4] != 0 {
        return 0;
    }
    let diff = u256_sub(bias, [se[0], se[1], se[2], se[3]]);
    if diff[2] != 0 || diff[3] != 0 {
        u128::MAX
    } else {
        u128::from(diff[0]) | (u128::from(diff[1]) << 64)
    }
}

/// Exact `floor((pending << 96) / divisor)` as little-endian `[u64; 4]`.
fn div_shift96(pending: Amount, divisor: u128) -> [u64; 4] {
    if pending == 0 || divisor == 0 {
        return [0u64; 4];
    }
    let p0 = pending as u64;
    let p1 = (pending >> 64) as u64;
    let dividend: [u64; 4] = [
        0,
        (p0 & 0xffff_ffff) << 32,
        (p0 >> 32) | ((p1 & 0xffff_ffff) << 32),
        p1 >> 32,
    ];
    let mut q = [0u64; 4];
    let mut rem: u128 = 0;
    for limb in (0..4).rev() {
        let word = dividend[limb];
        for bit_idx in (0..64).rev() {
            let bit = u128::from((word >> bit_idx) & 1);
            let top = (rem >> 127) != 0;
            rem = (rem << 1) | bit;
            if top || rem >= divisor {
                rem = rem.wrapping_sub(divisor);
                q[limb] |= 1u64 << bit_idx;
            }
        }
    }
    q
}

fn mul_u256_u256_u512(a: [u64; 4], b: [u64; 4]) -> [u64; 8] {
    let mut out = [0u64; 8];
    for i in 0..4 {
        let mut carry = 0u128;
        for j in 0..4 {
            let cur = u128::from(out[i + j]) + u128::from(a[i]) * u128::from(b[j]) + carry;
            out[i + j] = cur as u64;
            carry = cur >> 64;
        }
        out[i + 4] = (u128::from(out[i + 4]) + carry) as u64;
    }
    out
}

fn u512_sub(a: [u64; 8], b: [u64; 8]) -> [u64; 8] {
    let mut lt = false;
    for i in (0..8).rev() {
        if a[i] != b[i] {
            lt = a[i] < b[i];
            break;
        }
    }
    if lt {
        return [0u64; 8];
    }
    let mut out = [0u64; 8];
    let mut borrow = 0u128;
    for i in 0..8 {
        let av = u128::from(a[i]);
        let bv = u128::from(b[i]) + borrow;
        if av >= bv {
            out[i] = (av - bv) as u64;
            borrow = 0;
        } else {
            out[i] = ((1u128 << 64) + av - bv) as u64;
            borrow = 1;
        }
    }
    out
}

fn u512_shr96_to_u128(v: [u64; 8]) -> u128 {
    // Result lives across bits [96..224); higher non-zero bits saturate to u128::MAX.
    let lo = (v[1] >> 32) | (v[2] << 32);
    let hi = (v[2] >> 32) | (v[3] << 32);
    if (v[3] >> 32) != 0 || v[4] != 0 || v[5] != 0 || v[6] != 0 || v[7] != 0 {
        u128::MAX
    } else {
        u128::from(lo) | (u128::from(hi) << 64)
    }
}

/// Computes `ceil(weight * delta_r / 2^96)` (saturating to `u128::MAX`).
///
/// Using ceiling guarantees `sum_e distributed(e) >= sum_e (W(e) * delta_r(e) / 2^96)
/// >= sum_i floor(sum_e w_i(e) * delta_r(e) / 2^96)`, so multi-epoch lazy claim settlement
/// (`affine_eval_shift96`) can never materialize more MINE than `pool.settled_fees`.
/// Because `delta_r = floor(pending * 2^96 / weight)`, `weight * delta_r <= pending * 2^96`,
/// which implies `ceil(weight * delta_r / 2^96) <= pending`.
fn mul_shift96_ceil_u128(weight: u128, delta_r: [u64; 4]) -> u128 {
    let prod = mul_u256_u256_u512(u256_from_u128(weight), delta_r);
    let floored = u512_shr96_to_u128(prod);
    let has_rem = prod[0] != 0 || (prod[1] & 0xFFFF_FFFF) != 0;
    if has_rem {
        floored.saturating_add(1)
    } else {
        floored
    }
}

fn affine_eval_shift96(
    bias: [u64; 4],
    slope: [u64; 4],
    d_r: [u64; 4],
    d_er: [u64; 4],
) -> Amount {
    let pos = mul_u256_u256_u512(bias, d_r);
    let neg = mul_u256_u256_u512(slope, d_er);
    u512_shr96_to_u128(u512_sub(pos, neg))
}

#[derive(Clone, Copy)]
struct SegmentCfg {
    genesis_ms: u64,
    epoch_ms: u64,
    max_months: u8,
    min_weight: u128,
}

fn push_window_segments(
    amt: Amount,
    win_start: u64,
    win_end: u64,
    lock: &VeLock,
    cfg: SegmentCfg,
    out: &mut Vec<LockSegment>,
) {
    let (unlock_ms, auto_extend) = (lock.unlock_ms, lock.auto_extend);
    let SegmentCfg {
        genesis_ms,
        epoch_ms,
        max_months,
        min_weight,
    } = cfg;
    if amt == 0 || win_start >= win_end || epoch_ms == 0 {
        return;
    }
    let max_secs = u64::from(max_months).saturating_mul(MONTH_SECS);
    if max_secs == 0 {
        return;
    }
    let req_secs_u128 = if min_weight == 0 {
        1
    } else {
        min_weight.div_ceil(amt).max(1)
    };
    if req_secs_u128 > u128::from(max_secs) {
        return;
    }
    let req_secs = req_secs_u128 as u64;
    if auto_extend {
        out.push(LockSegment {
            start: win_start,
            end: win_end,
            bias: u256_mul_u128_u64(amt, max_secs),
            slope: [0; 4],
        });
        return;
    }
    if unlock_ms <= genesis_ms {
        return;
    }
    let epoch_secs = (epoch_ms / 1_000).max(1);
    let u_secs = (unlock_ms - genesis_ms) / 1_000;
    if u_secs < req_secs {
        return;
    }
    let drop_epoch = ((u_secs - req_secs) / epoch_secs).min(win_end);
    if drop_epoch <= win_start {
        return;
    }
    let cap_end = if u_secs > max_secs {
        ((u_secs - max_secs) / epoch_secs).min(drop_epoch)
    } else {
        0
    };
    if cap_end > win_start {
        out.push(LockSegment {
            start: win_start,
            end: cap_end,
            bias: u256_mul_u128_u64(amt, max_secs),
            slope: [0; 4],
        });
    }
    let lin_start = win_start.max(cap_end);
    if lin_start < drop_epoch {
        // Every epoch e in [lin_start, drop_epoch) satisfies u_secs >= (e + 1) * epoch_secs + req_secs,
        // so u_secs >= epoch_secs + 1 > epoch_secs and bias > slope * e.
        let bias = u256_mul_u128_u64(amt, u_secs - epoch_secs);
        let slope = u256_mul_u128_u64(amt, epoch_secs);
        out.push(LockSegment {
            start: lin_start,
            end: drop_epoch,
            bias,
            slope,
        });
    }
}

fn lock_segments(
    lock: &VeLock,
    genesis_ms: u64,
    epoch_ms: u64,
    max_months: u8,
    min_weight: u128,
) -> Vec<LockSegment> {
    let mut out = Vec::new();
    if lock.amount == 0 {
        return out;
    }
    let cfg = SegmentCfg {
        genesis_ms,
        epoch_ms,
        max_months,
        min_weight,
    };
    if lock.eligible_epoch < lock.pending_eligible_epoch {
        let base_amt = lock.amount.saturating_sub(lock.pending_amount);
        let base_eff = effective_ve_principal(base_amt, lock.loss_claim_amount);
        push_window_segments(
            base_eff,
            lock.eligible_epoch,
            lock.pending_eligible_epoch,
            lock,
            cfg,
            &mut out,
        );
    }
    let full_start = lock.eligible_epoch.max(lock.pending_eligible_epoch);
    let full_eff = effective_ve_principal(lock.amount, lock.loss_claim_amount);
    push_window_segments(full_eff, full_start, u64::MAX, lock, cfg, &mut out);
    out
}

fn snapshot_acquire(
    s: &mut State,
    token: crate::types::StakeToken,
    epoch: u64,
    acc_r: [u64; 4],
    acc_er: [u64; 4],
    add_refs: u64,
) {
    if add_refs == 0 {
        return;
    }
    let mut snap = s
        .ve_epoch_snapshots
        .get(&(token, epoch))
        .copied()
        .unwrap_or(VeEpochSnapshot {
            acc_r,
            acc_er,
            refs: 0,
        });
    snap.refs = snap.refs.saturating_add(add_refs);
    s.ve_epoch_snapshots.insert((token, epoch), snap);
}

fn snapshot_release(
    s: &mut State,
    token: crate::types::StakeToken,
    epoch: u64,
) -> ([u64; 4], [u64; 4]) {
    let Some(mut snap) = s.ve_epoch_snapshots.get(&(token, epoch)).copied() else {
        return ([0; 4], [0; 4]);
    };
    let coords = (snap.acc_r, snap.acc_er);
    if snap.refs <= 1 {
        s.ve_epoch_snapshots.remove(&(token, epoch));
    } else {
        snap.refs -= 1;
        s.ve_epoch_snapshots.insert((token, epoch), snap);
    }
    coords
}

fn delta_add_start(
    s: &mut State,
    token: crate::types::StakeToken,
    epoch: u64,
    bias: [u64; 4],
    slope: [u64; 4],
) {
    let mut d = s
        .ve_epoch_deltas
        .get(&(token, epoch))
        .copied()
        .unwrap_or_default();
    d.bias_add = u256_add(d.bias_add, bias);
    d.slope_add = u256_add(d.slope_add, slope);
    d.snapshot_refs = d.snapshot_refs.saturating_add(1);
    s.ve_epoch_deltas.insert((token, epoch), d);
}

fn delta_remove_start(
    s: &mut State,
    token: crate::types::StakeToken,
    epoch: u64,
    bias: [u64; 4],
    slope: [u64; 4],
) {
    let Some(mut d) = s.ve_epoch_deltas.get(&(token, epoch)).copied() else {
        return;
    };
    d.bias_add = u256_sub(d.bias_add, bias);
    d.slope_add = u256_sub(d.slope_add, slope);
    d.snapshot_refs = d.snapshot_refs.saturating_sub(1);
    if d.is_zero() {
        s.ve_epoch_deltas.remove(&(token, epoch));
    } else {
        s.ve_epoch_deltas.insert((token, epoch), d);
    }
}

fn delta_add_end(
    s: &mut State,
    token: crate::types::StakeToken,
    epoch: u64,
    bias: [u64; 4],
    slope: [u64; 4],
) {
    if epoch == u64::MAX {
        return;
    }
    let mut d = s
        .ve_epoch_deltas
        .get(&(token, epoch))
        .copied()
        .unwrap_or_default();
    d.bias_sub = u256_add(d.bias_sub, bias);
    d.slope_sub = u256_add(d.slope_sub, slope);
    d.snapshot_refs = d.snapshot_refs.saturating_add(1);
    s.ve_epoch_deltas.insert((token, epoch), d);
}

fn delta_remove_end(
    s: &mut State,
    token: crate::types::StakeToken,
    epoch: u64,
    bias: [u64; 4],
    slope: [u64; 4],
) {
    if epoch == u64::MAX {
        return;
    }
    let Some(mut d) = s.ve_epoch_deltas.get(&(token, epoch)).copied() else {
        return;
    };
    d.bias_sub = u256_sub(d.bias_sub, bias);
    d.slope_sub = u256_sub(d.slope_sub, slope);
    d.snapshot_refs = d.snapshot_refs.saturating_sub(1);
    if d.is_zero() {
        s.ve_epoch_deltas.remove(&(token, epoch));
    } else {
        s.ve_epoch_deltas.insert((token, epoch), d);
    }
}

/// Evaluates unsettled reward amount up to `q = pool.next_settle_epoch` without mutating state.
fn eval_unsettled_lock(
    s: &State,
    token: crate::types::StakeToken,
    pool: &VePool,
    lock: &VeLock,
) -> Amount {
    let q = pool.next_settle_epoch;
    if q == 0 || lock.amount == 0 {
        return 0;
    }
    let segs = lock_segments(
        lock,
        s.params.genesis_ms,
        s.params.epoch_ms,
        s.params.max_months,
        s.params.ve_min_weight,
    );
    let mut total: Amount = 0;
    for seg in segs {
        let eff_start = seg.start.max(lock.next_earn_epoch);
        let eff_end = seg.end.min(q);
        if eff_start >= eff_end {
            continue;
        }
        let Some(start_snap) = s.ve_epoch_snapshots.get(&(token, eff_start)) else {
            continue;
        };
        let (end_r, end_er) = if seg.end < q {
            let Some(end_snap) = s.ve_epoch_snapshots.get(&(token, seg.end)) else {
                continue;
            };
            (end_snap.acc_r, end_snap.acc_er)
        } else {
            (pool.acc_r, pool.acc_er)
        };
        let d_r = u256_sub(end_r, start_snap.acc_r);
        let d_er = u256_sub(end_er, start_snap.acc_er);
        total = add(total, affine_eval_shift96(seg.bias, seg.slope, d_r, d_er));
    }
    total
}

/// Returns total claimable MINE (already materialized + accrued unsettled accumulator share)
/// for `who` in `token`'s vote-escrow pool without mutating state.
pub fn pending_claimable(
    s: &State,
    token: crate::types::StakeToken,
    who: AccountId,
) -> Amount {
    let Some(lock) = s.ve_locks.get(&(token, who)) else {
        return 0;
    };
    let Some(pool) = s.ve_pools.get(&token) else {
        return lock.claimable_mine;
    };
    add(lock.claimable_mine, eval_unsettled_lock(s, token, pool, lock))
}

/// Registers an updated or newly created `VeLock` into the O(1) epoch accumulator starting at `pool.next_settle_epoch`.
pub(crate) fn register_lock(s: &mut State, token: crate::types::StakeToken, who: AccountId) {
    let Some(lock) = s.ve_locks.get(&(token, who)).copied() else {
        return;
    };
    let pool = s.ve_pools.get(&token).copied().unwrap_or_default();
    let q = pool.next_settle_epoch;
    let segs = lock_segments(
        &lock,
        s.params.genesis_ms,
        s.params.epoch_ms,
        s.params.max_months,
        s.params.ve_min_weight,
    );
    for seg in segs {
        if seg.end <= q {
            continue;
        }
        let eff_start = seg.start.max(lock.next_earn_epoch).max(q);
        if eff_start >= seg.end {
            continue;
        }
        delta_add_start(s, token, eff_start, seg.bias, seg.slope);
        delta_add_end(s, token, seg.end, seg.bias, seg.slope);
    }
}

/// Settles all accrued rewards up to `pool.next_settle_epoch` and unregisters future weight deltas
/// before modifying or removing `VeLock`.
pub(crate) fn settle_and_unregister_lock(
    s: &mut State,
    token: crate::types::StakeToken,
    who: AccountId,
) {
    let Some(mut lock) = s.ve_locks.get(&(token, who)).copied() else {
        return;
    };
    let mut pool = s.ve_pools.get(&token).copied().unwrap_or_default();
    let q = pool.next_settle_epoch;
    let segs = lock_segments(
        &lock,
        s.params.genesis_ms,
        s.params.epoch_ms,
        s.params.max_months,
        s.params.ve_min_weight,
    );
    let mut earned: Amount = 0;
    for seg in segs {
        if seg.end <= lock.next_earn_epoch {
            continue;
        }
        let eff_start = seg.start.max(lock.next_earn_epoch);
        if eff_start >= seg.end {
            continue;
        }
        if eff_start < q {
            let (start_r, start_er) = snapshot_release(s, token, eff_start);
            if seg.end < q {
                let (end_r, end_er) = snapshot_release(s, token, seg.end);
                let d_r = u256_sub(end_r, start_r);
                let d_er = u256_sub(end_er, start_er);
                earned = add(earned, affine_eval_shift96(seg.bias, seg.slope, d_r, d_er));
            } else {
                let d_r = u256_sub(pool.acc_r, start_r);
                let d_er = u256_sub(pool.acc_er, start_er);
                earned = add(earned, affine_eval_shift96(seg.bias, seg.slope, d_r, d_er));
                pool.active_bias = u256_sub(pool.active_bias, seg.bias);
                pool.active_slope = u256_sub(pool.active_slope, seg.slope);
                delta_remove_end(s, token, seg.end, seg.bias, seg.slope);
            }
        } else {
            delta_remove_start(s, token, eff_start, seg.bias, seg.slope);
            delta_remove_end(s, token, seg.end, seg.bias, seg.slope);
        }
    }
    if earned > 0 {
        lock.claimable_mine = add(lock.claimable_mine, earned);
        pool.materialized_fees = add(pool.materialized_fees, earned);
    }
    lock.next_earn_epoch = q;
    s.ve_locks.insert((token, who), lock);
    s.ve_pools.insert(token, pool);
}

fn settle_lock_in_place(s: &mut State, token: crate::types::StakeToken, who: AccountId) {
    settle_and_unregister_lock(s, token, who);
    register_lock(s, token, who);
}

/// Voting weight of `lock` at timestamp `at_ms`: `amount * remaining_seconds` (capped at `max_months`).
///
/// An equal deposit locked for 60 months (or with `auto_extend`) has exact 60x the weight of a
/// fresh 1-month lock, and decays linearly as `at_ms` approaches `unlock_ms`.
pub fn ve_weight_at(lock: &VeLock, at_ms: u64, max_months: u8) -> u128 {
    let eff = effective_ve_principal(lock.amount, lock.loss_claim_amount);
    if eff == 0 {
        return 0;
    }
    let max_secs = u64::from(max_months).saturating_mul(MONTH_SECS);
    let rem_secs = if lock.auto_extend {
        max_secs
    } else {
        (lock.unlock_ms.saturating_sub(at_ms) / 1_000).min(max_secs)
    };
    eff.saturating_mul(u128::from(rem_secs))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VeCaller {
    Direct,
    Custody,
}

fn check_ve_caller(s: &State, who: AccountId, caller: VeCaller) -> Result<(), Refusal> {
    match caller {
        VeCaller::Direct => {
            if s.is_project_key(&who) || s.custody.contains_key(&who) {
                return Err(Refusal::NotAllowed);
            }
        }
        VeCaller::Custody => {
            // D-436: custody vaults (including `d489_investors`, `d489_team`, and `d489_treasury`)
            // may stake vested MINE and product tokens into VE pools via quorum proposals, while
            // service/operator keys (`faucet_operator`, protocol-funded `ProjectKeys::bots`, and
            // `ProjectKeys::fleet`) remain strictly barred.
            if s.is_service_key(&who) {
                return Err(Refusal::NotAllowed);
            }
        }
    }
    Ok(())
}

fn escrow_stake_token(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    amount: Amount,
    caller: VeCaller,
) -> Result<(), Refusal> {
    use crate::types::StakeToken;
    match token {
        StakeToken::Mine => match caller {
            VeCaller::Direct => s.debit(who, amount),
            VeCaller::Custody => s.debit_custody(who, amount),
        },
        StakeToken::Edge => crate::house::lock_edge_to_ve(s, who, amount),
        StakeToken::Meme => {
            if s.biz_pools
                .contains_key(&crate::types::business_ids::MEME)
            {
                return crate::biz::lock_units_to_ve(s, crate::types::business_ids::MEME, who, amount);
            }
            let held = s.meme_holders.get(&who).copied().unwrap_or(0);
            if held < amount {
                return Err(Refusal::Insufficient);
            }
            let rem = held - amount;
            if amount < crate::MINE || (rem > 0 && rem < crate::MINE) {
                return Err(Refusal::BadParam);
            }
            if rem == 0 {
                s.meme_holders.remove(&who);
            } else {
                s.meme_holders.insert(who, rem);
            }
            Ok(())
        }
        _ => {
            let b = token.business_id().ok_or(Refusal::NoSuchProduct)?;
            crate::biz::lock_units_to_ve(s, b, who, amount)
        }
    }
}

fn release_stake_token(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    amount: Amount,
) {
    use crate::types::StakeToken;
    match token {
        StakeToken::Mine => s.credit(who, amount),
        StakeToken::Edge => crate::house::unlock_edge_from_ve(s, who, amount),
        StakeToken::Meme => {
            if s.biz_pools
                .contains_key(&crate::types::business_ids::MEME)
            {
                crate::biz::unlock_units_from_ve(s, crate::types::business_ids::MEME, who, amount);
            } else {
                let held = s.meme_holders.get(&who).copied().unwrap_or(0);
                s.meme_holders.insert(who, add(held, amount));
            }
        }
        _ => {
            if let Some(b) = token.business_id() {
                crate::biz::unlock_units_from_ve(s, b, who, amount);
            }
        }
    }
}

/// Locks `amount` of `token` for `months` (1..=`max_months`), or permanently at `max_months` when
/// `auto_extend` is true. New or topped-up locks begin earning at `s.epoch + 1`.
pub(crate) fn ve_lock(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    amount: Amount,
    months: u8,
    auto_extend: bool,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_lock_inner(s, who, token, amount, months, auto_extend, VeCaller::Direct, fx)
}

/// Locks `amount` of `token` from a custody vault via a quorum-approved `custody::Action::Stake`
/// (D-436: enables `d489_investors`, `d489_team`, and `d489_treasury` `veMINE`/`veDROP` staking).
pub(crate) fn ve_lock_custody(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    amount: Amount,
    months: u8,
    auto_extend: bool,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_lock_inner(s, who, token, amount, months, auto_extend, VeCaller::Custody, fx)
}

#[allow(clippy::too_many_arguments)]
fn ve_lock_inner(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    amount: Amount,
    months: u8,
    auto_extend: bool,
    caller: VeCaller,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    if !s.opened.staking {
        return Err(Refusal::StakingShut);
    }
    check_ve_caller(s, who, caller)?;
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let max_m = s.params.max_months;
    let eff_months = if auto_extend { max_m } else { months };
    if eff_months == 0 || eff_months > max_m {
        return Err(Refusal::BadTerm);
    }
    let new_unlock = s
        .time_ms
        .saturating_add(u64::from(eff_months).saturating_mul(MONTH_MS));
    let was = s.ve_locks.get(&(token, who)).copied().unwrap_or_default();
    if was.amount > 0 {
        if was.auto_extend && !auto_extend {
            return Err(Refusal::LockShortened);
        }
        if !auto_extend && new_unlock < was.unlock_ms {
            return Err(Refusal::LockShortened);
        }
    }
    escrow_stake_token(s, who, token, amount, caller)?;
    settle_and_unregister_lock(s, token, who);
    let was = s.ve_locks.get(&(token, who)).copied().unwrap_or_default();
    let unlock_ms = new_unlock.max(was.unlock_ms);
    let warmup = s.params.ve_warmup_epochs;
    let prev_pending = if s.epoch >= was.pending_eligible_epoch {
        0
    } else {
        was.pending_amount
    };
    let (pending_amount, pending_eligible_epoch) = if warmup > 0 {
        (add(prev_pending, amount), s.epoch.saturating_add(warmup))
    } else {
        (0, 0)
    };
    let eligible_epoch = if was.amount > 0 {
        was.eligible_epoch
    } else {
        s.epoch + 1
    };
    let next = VeLock {
        amount: add(was.amount, amount),
        unlock_ms,
        auto_extend,
        eligible_epoch,
        claimable_mine: was.claimable_mine,
        pending_amount,
        pending_eligible_epoch,
        next_earn_epoch: was.next_earn_epoch,
        origin: was.origin,
        loss_claim_amount: was.loss_claim_amount,
    };
    s.ve_locks.insert((token, who), next);
    let mut pool = s.ve_pools.get(&token).copied().unwrap_or_default();
    pool.total_locked = add(pool.total_locked, amount);
    s.ve_pools.insert(token, pool);
    register_lock(s, token, who);
    let today = s.day + 1;
    let account = s.account(who);
    if account.active_day == 0 {
        account.active_day = today;
    }
    fx.push(crate::effect::Effect::VeLocked {
        account: who,
        token,
        amount,
        unlock_ms,
        auto_extend,
    });
    Ok(())
}

/// Pure state update for locking `amount` into `VePool`/`VeLock` from an already-debited allocation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_ve_lock_allocation(
    pool: &mut VePool,
    lock: &mut VeLock,
    amount: Amount,
    months: u8,
    auto_extend: bool,
    time_ms: u64,
    epoch: u64,
    max_months: u8,
    warmup: u64,
    origin: LockOrigin,
) {
    if amount == 0 {
        return;
    }
    let max_m = max_months.max(1);
    let eff_months = if auto_extend {
        max_m
    } else {
        months.clamp(1, max_m)
    };
    let new_unlock = time_ms.saturating_add(u64::from(eff_months).saturating_mul(MONTH_MS));
    let unlock_ms = new_unlock.max(lock.unlock_ms);
    let prev_pending = if epoch >= lock.pending_eligible_epoch {
        0
    } else {
        lock.pending_amount
    };
    let (pending_amount, pending_eligible_epoch) = if warmup > 0 {
        (add(prev_pending, amount), epoch.saturating_add(warmup))
    } else {
        (0, 0)
    };
    let eligible_epoch = if lock.amount > 0 {
        lock.eligible_epoch
    } else {
        epoch + 1
    };
    let (next_origin, next_lc) = if origin == LockOrigin::LossClaim {
        (LockOrigin::LossClaim, add(lock.loss_claim_amount, amount))
    } else {
        (lock.origin, lock.loss_claim_amount)
    };
    *lock = VeLock {
        amount: add(lock.amount, amount),
        unlock_ms,
        auto_extend: lock.auto_extend || auto_extend,
        eligible_epoch,
        claimable_mine: lock.claimable_mine,
        pending_amount,
        pending_eligible_epoch,
        next_earn_epoch: lock.next_earn_epoch,
        origin: next_origin,
        loss_claim_amount: next_lc,
    };
    pool.total_locked = add(pool.total_locked, amount);
}

/// Extends a non-auto-extending vote-escrow lock to `months` from `s.time_ms`.
pub(crate) fn ve_extend(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    months: u8,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_extend_inner(s, who, token, months, VeCaller::Direct, fx)
}

/// Extends a custody vault's non-auto-extending vote-escrow lock via `custody::Action::Stake`
/// with `amount == 0` (D-436).
pub(crate) fn ve_extend_custody(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    months: u8,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_extend_inner(s, who, token, months, VeCaller::Custody, fx)
}

fn ve_extend_inner(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    months: u8,
    caller: VeCaller,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    if !s.opened.staking {
        return Err(Refusal::StakingShut);
    }
    check_ve_caller(s, who, caller)?;
    let max_m = s.params.max_months;
    if months == 0 || months > max_m {
        return Err(Refusal::BadTerm);
    }
    let new_unlock = s
        .time_ms
        .saturating_add(u64::from(months).saturating_mul(MONTH_MS));
    let cur = s.ve_locks.get(&(token, who)).copied().ok_or(Refusal::NoStake)?;
    if cur.amount == 0 {
        return Err(Refusal::NoStake);
    }
    if cur.auto_extend {
        return Err(Refusal::BadTerm);
    }
    if new_unlock < cur.unlock_ms {
        return Err(Refusal::LockShortened);
    }
    settle_and_unregister_lock(s, token, who);
    let lock = s.ve_locks.get_mut(&(token, who)).ok_or(Refusal::NoStake)?;
    lock.unlock_ms = new_unlock;
    let saved_unlock = lock.unlock_ms;
    register_lock(s, token, who);
    fx.push(crate::effect::Effect::VeUpdated {
        account: who,
        token,
        unlock_ms: saved_unlock,
        auto_extend: false,
    });
    Ok(())
}

/// Switches `auto_extend` on or off. Turning it off sets expiry to `max_months` from `s.time_ms`
/// and begins linear weight decay from that boundary (D-495).
pub(crate) fn ve_set_auto_extend(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    enabled: bool,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    if !s.opened.staking {
        return Err(Refusal::StakingShut);
    }
    check_ve_caller(s, who, VeCaller::Direct)?;
    let max_unlock = s
        .time_ms
        .saturating_add(u64::from(s.params.max_months).saturating_mul(MONTH_MS));
    let cur = s.ve_locks.get(&(token, who)).copied().ok_or(Refusal::NoStake)?;
    if cur.amount == 0 {
        return Err(Refusal::NoStake);
    }
    settle_and_unregister_lock(s, token, who);
    let lock = s.ve_locks.get_mut(&(token, who)).ok_or(Refusal::NoStake)?;
    lock.auto_extend = enabled;
    lock.unlock_ms = lock.unlock_ms.max(max_unlock);
    let saved_unlock = lock.unlock_ms;
    register_lock(s, token, who);
    fx.push(crate::effect::Effect::VeUpdated {
        account: who,
        token,
        unlock_ms: saved_unlock,
        auto_extend: enabled,
    });
    Ok(())
}

/// Withdraws an expired non-auto-extending vote-escrow position and any unclaimed MINE fees.
pub(crate) fn ve_withdraw(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_withdraw_inner(s, who, token, VeCaller::Direct, fx)
}

/// Withdraws a custody vault's expired vote-escrow position and any unclaimed MINE fees via
/// `custody::Action::Unstake` (D-436).
pub(crate) fn ve_withdraw_custody(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_withdraw_inner(s, who, token, VeCaller::Custody, fx)
}

fn ve_withdraw_inner(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    caller: VeCaller,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    check_ve_caller(s, who, caller)?;
    let cur = s.ve_locks.get(&(token, who)).copied().ok_or(Refusal::NoStake)?;
    if cur.amount == 0 {
        return Err(Refusal::NoStake);
    }
    if cur.auto_extend || s.time_ms < cur.unlock_ms {
        return Err(Refusal::Locked);
    }
    settle_and_unregister_lock(s, token, who);
    let lock = s.ve_locks.remove(&(token, who)).ok_or(Refusal::NoStake)?;
    let mut pool = s.ve_pools.get(&token).copied().unwrap_or_default();
    pool.total_locked = crate::num::sub(pool.total_locked, lock.amount);
    if lock.claimable_mine > 0 {
        pool.claimed_fees = add(pool.claimed_fees, lock.claimable_mine);
    }
    s.ve_pools.insert(token, pool);
    release_stake_token(s, who, token, lock.amount);
    fx.push(crate::effect::Effect::VeWithdrawn {
        account: who,
        token,
        amount: lock.amount,
    });
    if lock.claimable_mine > 0 {
        s.credit(who, lock.claimable_mine);
        fx.push(crate::effect::Effect::VeClaimed {
            account: who,
            token,
            amount: lock.claimable_mine,
        });
    }
    Ok(())
}

/// Claims settled MINE fees from a vote-escrow position without altering principal or unlock time.
pub(crate) fn ve_claim(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_claim_inner(s, who, token, VeCaller::Direct, fx)
}

/// Claims settled MINE fees from a custody vault's vote-escrow position via
/// `custody::Action::ClaimFees` (D-436).
pub(crate) fn ve_claim_custody(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    ve_claim_inner(s, who, token, VeCaller::Custody, fx)
}

fn ve_claim_inner(
    s: &mut State,
    who: AccountId,
    token: crate::types::StakeToken,
    caller: VeCaller,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    check_ve_caller(s, who, caller)?;
    if !s.ve_locks.contains_key(&(token, who)) {
        return Err(Refusal::NoStake);
    }
    if pending_claimable(s, token, who) == 0 {
        return Err(Refusal::ZeroAmount);
    }
    settle_lock_in_place(s, token, who);
    let lock = s.ve_locks.get_mut(&(token, who)).ok_or(Refusal::NoStake)?;
    let amount = lock.claimable_mine;
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    lock.claimable_mine = 0;
    let mut pool = s.ve_pools.get(&token).copied().unwrap_or_default();
    pool.claimed_fees = add(pool.claimed_fees, amount);
    s.ve_pools.insert(token, pool);
    s.credit(who, amount);
    fx.push(crate::effect::Effect::VeClaimed {
        account: who,
        token,
        amount,
    });
    Ok(())
}

/// Settles every `StakeToken` pool's pending fees in O(1) using the affine epoch accumulator.
pub(crate) fn settle_epoch(
    s: &mut State,
    settled_epoch: u64,
    _boundary_ms: u64,
    fx: &mut Vec<crate::effect::Effect>,
) {
    let stream_epochs = s.params.ve_stream_epochs;
    for token in crate::types::StakeToken::ALL {
        let mut pool = s.ve_pools.get(&token).copied().unwrap_or_default();
        let has_pool = s.ve_pools.contains_key(&token);
        let due_delta_keys = if pool.next_settle_epoch <= settled_epoch {
            s.ve_epoch_deltas.keys_in_range(
                &(token, pool.next_settle_epoch),
                &(token, settled_epoch),
                usize::MAX,
            )
        } else {
            Vec::new()
        };
        if !has_pool && due_delta_keys.is_empty() {
            continue;
        }
        for key in due_delta_keys {
            if let Some(d) = s.ve_epoch_deltas.remove(&key) {
                let (_, ep) = key;
                if d.snapshot_refs > 0 {
                    snapshot_acquire(s, token, ep, pool.acc_r, pool.acc_er, d.snapshot_refs);
                }
                pool.active_bias = u256_sub(u256_add(pool.active_bias, d.bias_add), d.bias_sub);
                pool.active_slope =
                    u256_sub(u256_add(pool.active_slope, d.slope_add), d.slope_sub);
            }
        }
        let total_weight = u256_sub_mul_u64(pool.active_bias, pool.active_slope, settled_epoch);
        // V4 Guard C + Fable V4.2 R19: pause `stream_reservoir` drip whenever `total_weight == 0`
        // so fees remain intact in `stream_reservoir`. When a non-MINE drop transitions from
        // `last_total_weight == 0` to `total_weight > 0`, stream the accumulated backlog over
        // 60 days (not 14 days) so a lone first staker cannot capture 7.14%/day.
        if pool.stream_reservoir > 0 && (total_weight > 0 || stream_epochs == 0) {
            if stream_epochs > 0
                && token != crate::types::StakeToken::Mine
                && pool.last_total_weight == 0
                && total_weight > 0
            {
                let backlog_epochs = s
                    .params
                    .day_epochs
                    .saturating_mul(60)
                    .max(stream_epochs);
                pool.stream_per_epoch =
                    (pool.stream_reservoir / u128::from(backlog_epochs)).max(1);
            }
            let drip = if stream_epochs > 0 {
                let rate = if pool.stream_per_epoch > 0 {
                    pool.stream_per_epoch
                } else {
                    (pool.stream_reservoir / u128::from(stream_epochs)).max(1)
                };
                rate.min(pool.stream_reservoir)
            } else {
                pool.stream_reservoir
            };
            pool.stream_reservoir = crate::num::sub(pool.stream_reservoir, drip);
            if pool.stream_reservoir == 0 {
                pool.stream_per_epoch = 0;
            }
            pool.pending_fees = add(pool.pending_fees, drip);
        }
        let pending = pool.pending_fees;
        let mut distributed: Amount = 0;
        if pending > 0 && total_weight > 0 {
            let delta_r = div_shift96(pending, total_weight);
            if delta_r != [0; 4] {
                distributed = mul_shift96_ceil_u128(total_weight, delta_r).min(pending);
                if distributed > 0 {
                    pool.acc_r = u256_add(pool.acc_r, delta_r);
                    pool.acc_er = u256_add(pool.acc_er, u256_mul_u64(delta_r, settled_epoch));
                }
            }
        }
        pool.pending_fees = crate::num::sub(pool.pending_fees, distributed);
        pool.settled_fees = add(pool.settled_fees, distributed);
        pool.last_settled_epoch = settled_epoch;
        pool.last_total_weight = total_weight;
        pool.next_settle_epoch = settled_epoch.saturating_add(1);
        let carried = pool.pending_fees;
        s.ve_pools.insert(token, pool);
        if distributed > 0 {
            fx.push(crate::effect::Effect::VeEpochSettled {
                token,
                epoch: settled_epoch,
                distributed,
                carried,
                total_weight,
            });
        }
    }
}

/// Transfers eligible, unstaked product tokens between accounts when `receipts_non_transferable`
/// is false (D-496(c)).
pub(crate) fn transfer_product_token(
    s: &mut State,
    from: AccountId,
    token: crate::types::StakeToken,
    to: AccountId,
    amount: Amount,
    fx: &mut Vec<crate::effect::Effect>,
) -> Result<(), Refusal> {
    use crate::types::StakeToken;
    if s.params.receipts_non_transferable {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if from == to {
        return Err(Refusal::SelfTransfer);
    }
    if s.is_service_key(&from) || s.is_service_key(&to) || s.custody.contains_key(&from) {
        return Err(Refusal::NotAllowed);
    }
    match token {
        StakeToken::Mine => return Err(Refusal::NotAllowed),
        StakeToken::Edge => crate::house::transfer_edge(s, from, to, amount)?,
        StakeToken::Meme => {
            if s.biz_pools
                .contains_key(&crate::types::business_ids::MEME)
            {
                crate::biz::transfer_units(s, crate::types::business_ids::MEME, from, to, amount)?;
            } else {
                let from_held = s.meme_holders.get(&from).copied().unwrap_or(0);
                if from_held < amount {
                    return Err(Refusal::Insufficient);
                }
                let from_rem = from_held - amount;
                let to_held = s.meme_holders.get(&to).copied().unwrap_or(0);
                let to_new = add(to_held, amount);
                if amount < crate::MINE
                    || (from_rem > 0 && from_rem < crate::MINE)
                    || to_new < crate::MINE
                {
                    return Err(Refusal::BadParam);
                }
                if from_rem == 0 {
                    s.meme_holders.remove(&from);
                } else {
                    s.meme_holders.insert(from, from_rem);
                }
                s.meme_holders.insert(to, to_new);
            }
        }
        _ => {
            let b = token.business_id().ok_or(Refusal::NoSuchProduct)?;
            crate::biz::transfer_units(s, b, from, to, amount)?;
        }
    }
    fx.push(crate::effect::Effect::TokenTransferred {
        token,
        from,
        to,
        amount,
    });
    Ok(())
}
