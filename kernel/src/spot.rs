//! Drop-token spot markets (`docs/build/TRADE-SPOT-MARKETS.md`): EDGE/MINE, RAKE/MINE, MYTH/MINE.
//!
//! Each spot pair trades one drop ownership token ([`SpotAsset`]) against ordinary MINE on a
//! single-block uniform-price batch-cleared constant-product AMM with optional resting limit
//! orders — the generalized, multi-pool evolution of `market.rs`.
//!
//! Key guarantees:
//! - **Physical two-asset delivery (not cash-settled):** buying a drop token debits ordinary MINE
//!   (`State::debit`) and delivers eligible drop tokens into the buyer's token ledger
//!   (`house_edge` or `biz_accounts`); selling debits eligible drop tokens and credits ordinary
//!   MINE (`State::credit`). Pool reserves hold both real assets (`mine_reserve`, `token_reserve`).
//!   Bound faucet MINE is refused, and zero USDC exists on chain; only the MINE/USDC forward
//!   (`forward.rs`) is non-deliverable.
//! - **MINE-side fees to holders and LPs:** swap fees are taken on the MINE leg
//!   (from MINE input on buys, from gross MINE output on sells) and split strictly between the
//!   drop's holder pool (`holder_fee_bps`, routed to `house.rs` or `biz.rs`) and pool LPs
//!   (`fee_bps - holder_fee_bps`, compounding in `mine_reserve`). No protocol fee skim field exists.
//! - **Dormant pool inventory:** eligible drop units entering a spot pool or resting limit order
//!   settle their owner's reward-index checkpoint first and leave active eligible `supply` while
//!   escrowed, re-joining at the current `index` upon exit. Pending units are never tradeable,
//!   and daily holder payouts never leak into AMM reserves.
//! - **Uniform batch clearing & `k` monotonicity:** opposing buys and sells in a block cross each
//!   other first at one clearing price; unfilled/slippage-violating orders refund atomically; every
//!   output floors down so `mine_reserve * token_reserve` never falls across a swap batch.

use core::cmp::Ordering;
use std::collections::BTreeSet;

use crate::effect::{Effect, Refusal};
use crate::num::{add, checked_mul_div, cmp_products, mul_wide, part, sub, Amount, BPS};
use crate::params::PRICE_ONE;
use crate::state::State;
use crate::types::{AccountId, SpotAsset, SpotSide};

/// Maximum permitted total swap fee on any spot pool: 5% (`500` bps).
pub const MAX_FEE_BPS: u32 = 500;

/// Permanently locked dead LP shares minted on initial pool seeding (`AUD-10`, Uniswap v2 pattern).
/// Prevents first-LP inflation attacks and ensures a seeded pool can never be emptied to zero and
/// re-seeded at an extreme ratio to poison `mm_guard` anchors.
pub const MINIMUM_LIQUIDITY: u128 = 1_000;

/// Minimum MINE reserve required on the initial seeding deposit of an empty spot pool (`AUD-10`).
pub const MIN_INITIAL_MINE_SEED: Amount = 100 * crate::params::MINE;

/// Minimum drop-token reserve required on the initial seeding deposit of an empty spot pool (`AUD-10`).
pub const MIN_INITIAL_TOKEN_SEED: Amount = 100 * crate::params::MINE;

/// Protocol-owned locked LP / Day-0 reserve custodian address (non-signable zero key).
pub const PROTOCOL_LOCKED_LP_ACCOUNT: AccountId = AccountId([0; 32]);

/// Rolling time-weighted average price window in milliseconds (24 hours).
pub const TWAP_WINDOW_MS: u64 = 24 * 3_600 * 1_000;

/// Maximum pending permissionless LP positions matured per call to keep block settlement O(1).
pub const MAX_LP_MATURATIONS_PER_CALL: usize = 64;

/// One spot AMM pool for `asset` against MINE.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SpotPool {
    /// Ordinary MINE reserve held by the pool.
    pub mine_reserve: Amount,
    /// Dormant eligible drop-token units held by the pool (excluded from active `supply`).
    pub token_reserve: Amount,
    /// Total LP redemption shares outstanding across `State::spot_lp`.
    pub lp_supply: u128,
    /// Total swap fee in basis points (`<= MAX_FEE_BPS`).
    pub fee_bps: u32,
    /// Share of `fee_bps` routed in MINE to the drop's holders (`<= fee_bps`).
    /// The remainder (`fee_bps - holder_fee_bps`) stays in `mine_reserve` for LPs. Studio cut is 0.
    pub holder_fee_bps: u32,
    /// Cumulative MINE fees routed to the drop's holder pool since pool creation.
    pub fees_to_holders: Amount,
    /// Whether the pool accepts swaps and liquidity operations.
    pub active: bool,
    /// Time-weighted price integral (`sum of price * dt_ms`) inside the current 24h bucket (`PRICE_ONE * ms` scale).
    pub twap_cur_sum: u128,
    /// Elapsed milliseconds integrated into `twap_cur_sum`.
    pub twap_cur_ms: u64,
    /// Time-weighted price integral inside the preceding 24h bucket (`PRICE_ONE * ms` scale).
    pub twap_prev_sum: u128,
    /// Elapsed milliseconds integrated into `twap_prev_sum`.
    pub twap_prev_ms: u64,
    /// Start timestamp (`ms`) of the current 24h TWAP bucket.
    pub twap_bucket_start_ms: u64,
    /// Timestamp (`ms`) of the last TWAP price update.
    pub last_twap_ms: u64,
    /// Spot price (`PRICE_ONE` scale) held since `last_twap_ms`.
    pub last_twap_price: Amount,
    /// Cumulative LP fee-share reward index per eligible LP share (`PRICE_ONE` scale).
    pub lp_reward_index: u128,
    /// Undistributed MINE held by the pool exclusively for eligible permissionless LPs.
    pub lp_reward_reserve: Amount,
    /// Total warmed-up permissionless LP shares currently eligible to earn LP fee-share rewards.
    pub lp_eligible_shares: Amount,
}

impl SpotPool {
    /// 24-hour two-bucket time-weighted integer TWAP evaluated at `now_ms` (`PRICE_ONE` scale).
    #[must_use]
    pub fn twap_price_at(&self, now_ms: u64) -> Amount {
        let mut snap = *self;
        advance_twap(&mut snap, now_ms);
        let need_prev = TWAP_WINDOW_MS.saturating_sub(snap.twap_cur_ms);
        let used_prev = snap.twap_prev_ms.min(need_prev);
        let prev_part = if used_prev > 0 && snap.twap_prev_ms > 0 {
            checked_mul_div(snap.twap_prev_sum, u128::from(used_prev), u128::from(snap.twap_prev_ms))
                .unwrap_or(0)
        } else {
            0
        };
        let total_sum = snap.twap_cur_sum.saturating_add(prev_part);
        let total_ms = snap.twap_cur_ms.saturating_add(used_prev);
        if total_ms > 0 {
            total_sum / u128::from(total_ms)
        } else if self.last_twap_price > 0 {
            self.last_twap_price
        } else {
            spot_price(self).unwrap_or(0)
        }
    }

    /// 24-hour time-weighted integer TWAP in MINE per token evaluated at `last_twap_ms` (`PRICE_ONE` scale).
    #[must_use]
    pub fn twap_price(&self) -> Amount {
        self.twap_price_at(self.last_twap_ms)
    }
}

fn advance_twap(pool: &mut SpotPool, now_ms: u64) {
    if pool.last_twap_ms == 0 {
        if pool.twap_bucket_start_ms == 0 {
            pool.twap_bucket_start_ms = now_ms;
        }
        pool.last_twap_ms = now_ms;
        return;
    }
    if now_ms <= pool.last_twap_ms || pool.last_twap_price == 0 {
        return;
    }
    if pool.twap_bucket_start_ms == 0 || pool.twap_bucket_start_ms > pool.last_twap_ms {
        pool.twap_bucket_start_ms = pool.last_twap_ms;
    }
    let price = pool.last_twap_price;
    let since_bucket = now_ms - pool.twap_bucket_start_ms;
    if since_bucket >= 2 * TWAP_WINDOW_MS {
        let skipped = since_bucket / TWAP_WINDOW_MS;
        let new_start = pool.twap_bucket_start_ms + skipped * TWAP_WINDOW_MS;
        let rem = now_ms - new_start;
        pool.twap_prev_sum = price.saturating_mul(u128::from(TWAP_WINDOW_MS));
        pool.twap_prev_ms = TWAP_WINDOW_MS;
        pool.twap_bucket_start_ms = new_start;
        pool.twap_cur_sum = price.saturating_mul(u128::from(rem));
        pool.twap_cur_ms = rem;
    } else if since_bucket >= TWAP_WINDOW_MS {
        let boundary = pool.twap_bucket_start_ms + TWAP_WINDOW_MS;
        let dt1 = boundary.saturating_sub(pool.last_twap_ms);
        let cur_sum = pool
            .twap_cur_sum
            .saturating_add(price.saturating_mul(u128::from(dt1)));
        let cur_ms = pool.twap_cur_ms.saturating_add(dt1);
        let dt2 = now_ms - boundary;
        pool.twap_prev_sum = cur_sum;
        pool.twap_prev_ms = cur_ms;
        pool.twap_bucket_start_ms = boundary;
        pool.twap_cur_sum = price.saturating_mul(u128::from(dt2));
        pool.twap_cur_ms = dt2;
    } else {
        let dt = now_ms - pool.last_twap_ms;
        pool.twap_cur_sum = pool
            .twap_cur_sum
            .saturating_add(price.saturating_mul(u128::from(dt)));
        pool.twap_cur_ms = pool.twap_cur_ms.saturating_add(dt);
    }
    pool.last_twap_ms = now_ms;
}

fn record_twap_sample(pool: &mut SpotPool, now_ms: u64) {
    if pool.last_twap_price == 0 {
        pool.last_twap_price = spot_price(pool).unwrap_or(0);
    }
    advance_twap(pool, now_ms);
    if let Some(px) = spot_price(pool) {
        pool.last_twap_price = px;
    }
    pool.last_twap_ms = pool.last_twap_ms.max(now_ms);
}

fn spot_owner_id(owner: &SpotOrderOwner) -> AccountId {
    match *owner {
        SpotOrderOwner::Account(id) | SpotOrderOwner::Limit(id) => id,
    }
}

pub(crate) fn build_genesis_biz_pool(
    s: &State,
    b: crate::types::BusinessId,
    delay_closes: u64,
) -> crate::biz::PoolLedger {
    use crate::biz::{
        AssetKind, Cadence, CompartmentId, CustodyEntry, CustodyMap, DistributionRule,
        EligibilityRule, EmergencyRights, IssuanceBasis, IssuanceRule, IssuanceTiming, Lifecycle,
        OwnershipAsset, PoolAuthority, PoolLedger, PoolManifest, PoolState, ProductRegistry, Rate,
        RegistryRule, RevenueSource, RiskPolicy, ShareRule,
    };
    let manifest = PoolManifest {
        business_id: b,
        policy_version: 1,
        keep_versions: 1,
        revenue_sources: vec![RevenueSource::VenueFee { venue: b.0 }],
        custody_accounts: CustodyMap {
            entries: vec![
                CustodyEntry {
                    compartment: CompartmentId::Vault,
                    asset: crate::types::Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Claims,
                    asset: crate::types::Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Distribution,
                    asset: crate::types::Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Escrow,
                    asset: crate::types::Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Payable,
                    asset: crate::types::Asset::Mine,
                    owner: Some(s.params.keys.treasury),
                },
            ],
        },
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            transferable: !s.params.receipts_non_transferable,
        },
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::AttributedRevenue,
            rate: Rate { num: 1, den: 1 },
            curve: None,
        },
        eligibility_rule: EligibilityRule {
            delay_closes: delay_closes.max(1),
            staking_required: false,
        },
        distribution_rule: DistributionRule {
            floor: 0,
            share: ShareRule::Flat(Rate { num: 1, den: 1 }),
            cadence: Cadence::Daily,
            min_sharing: 1_000 * crate::MINE,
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
            rule: RegistryRule::AuthorityOnly,
            products: Vec::new(),
        },
        lifecycle: Lifecycle {
            state: PoolState::Active,
            proposed_ms: s.time_ms,
            qualified_ms: s.time_ms,
            activated_ms: s.time_ms,
        },
        authority: PoolAuthority {
            admin: crate::input::Authority::AccountKey,
            funder: s.params.keys.treasury,
            notice_epochs: 1,
            emergency: EmergencyRights {
                may_pause_obligations: false,
                may_wind_down: false,
            },
        },
    };
    PoolLedger {
        manifest,
        ..PoolLedger::default()
    }
}

/// Seeds Day-0 SPOT pools for all 6 products (`EDGE`, `RAKE`, `MYTH`, `ART`, `PERP`, `MEME`) at
/// `pool.mine_reserve = params.spot_genesis_pool_mine` (`10M MINE` = 1% of 1B) and
/// `implied_mcap = 20M MINE` (`2%` of 1B) with permanently locked protocol LP shares.
pub(crate) fn genesis(s: &mut State) {
    let seed = s.params.spot_genesis_pool_mine;
    if seed == 0 {
        return;
    }
    let total_issued = add(seed, seed);
    let delay = s.params.fee_mint_lock_days.max(1);
    let fee_bps = s.params.swap_fee_bps.min(MAX_FEE_BPS);
    let holder_fee_bps = fee_bps / 2;

    // Seed product token ledgers so C9/EDGE supply accounting balances at genesis.
    {
        let mut acct = s
            .house_edge
            .get(&PROTOCOL_LOCKED_LP_ACCOUNT)
            .cloned()
            .unwrap_or(crate::state::EdgeAccount {
                checkpoint: s.house.index,
                ..crate::state::EdgeAccount::default()
            });
        acct.eligible = add(acct.eligible, seed);
        s.house_edge.insert(PROTOCOL_LOCKED_LP_ACCOUNT, acct);
        s.house.supply = add(s.house.supply, seed);
        s.house.issued = add(s.house.issued, total_issued);
    }

    for asset in SpotAsset::GENESIS_ALL {
        if let SpotAsset::Biz(b) = asset {
            if !s.biz_pools.contains_key(&b) {
                let ledger = build_genesis_biz_pool(s, b, delay);
                s.biz_pools.insert(b, ledger);
            }
            if let Some(p) = s.biz_pools.get_mut(&b) {
                p.manifest.ownership_asset.transferable = !s.params.receipts_non_transferable;
                p.supply = add(p.supply, seed);
                p.issued = add(p.issued, total_issued);
                let idx = p.index;
                let mut holder = s
                    .biz_accounts
                    .get(&(b, PROTOCOL_LOCKED_LP_ACCOUNT))
                    .cloned()
                    .unwrap_or(crate::biz::HolderAccount {
                        checkpoint: idx,
                        ..crate::biz::HolderAccount::default()
                    });
                holder.eligible = add(holder.eligible, seed);
                s.biz_accounts.insert((b, PROTOCOL_LOCKED_LP_ACCOUNT), holder);
            }
        }
        s.spot_pools.insert(
            asset,
            SpotPool {
                mine_reserve: seed,
                token_reserve: seed,
                lp_supply: seed,
                fee_bps,
                holder_fee_bps,
                fees_to_holders: 0,
                active: true,
                twap_cur_sum: 0,
                twap_cur_ms: 0,
                twap_prev_sum: 0,
                twap_prev_ms: 0,
                twap_bucket_start_ms: s.time_ms,
                last_twap_ms: s.time_ms,
                last_twap_price: PRICE_ONE,
                lp_reward_index: 0,
                lp_reward_reserve: 0,
                lp_eligible_shares: 0,
            },
        );
        s.spot_lp.insert(
            (asset, PROTOCOL_LOCKED_LP_ACCOUNT),
            sub(seed, MINIMUM_LIQUIDITY),
        );
    }
}

fn settle_lp_account(pool_index: u128, rew: &mut SpotLpReward) {
    if rew.eligible_shares > 0 && pool_index > rew.reward_index {
        let delta = pool_index - rew.reward_index;
        let earn = checked_mul_div(rew.eligible_shares, delta, PRICE_ONE).unwrap_or(0);
        rew.accrued_mine = add(rew.accrued_mine, earn);
    }
    rew.reward_index = pool_index;
}

/// Graduates `rew.pending_shares` to `rew.eligible_shares` once `epoch >= pending_eligible_epoch`.
pub(crate) fn apply_mature_lp(pool: &mut SpotPool, rew: &mut SpotLpReward, epoch: u64) {
    if rew.pending_shares > 0 && epoch >= rew.pending_eligible_epoch {
        settle_lp_account(pool.lp_reward_index, rew);
        let graduated = core::mem::take(&mut rew.pending_shares);
        rew.pending_eligible_epoch = 0;
        rew.eligible_shares = add(rew.eligible_shares, graduated);
        pool.lp_eligible_shares = add(pool.lp_eligible_shares, graduated);
    }
}

/// Returns `true` when `asset` has a graduated, active SpotPool with a live positive TWAP.
pub(crate) fn has_live_twap(s: &State, asset: SpotAsset) -> bool {
    s.spot_pools
        .get(&asset)
        .is_some_and(|pool| pool.active && pool.twap_price_at(s.time_ms) > 0)
}

/// Credits `fee_mine` into `pool`'s active LP reward accumulator if `pool.lp_eligible_shares > 0`.
///
/// Fable V4.2 / V5.1 R19: divides the LP fee leg across ALL LP shares (`pool.lp_supply`, including
/// protocol-locked LP). Participant LPs receive only their pro-rata share
/// `fee_mine * lp_eligible_shares / lp_supply`; the uncredited protocol-LP share returns to
/// `fee_router` and routes cleanly to `veMINE`, eliminating dust-LP hijacks and excess washer
/// `veDROP` subsidies.
pub(crate) fn apply_lp_fee_reward(pool: &mut SpotPool, fee_mine: Amount) -> Amount {
    if fee_mine == 0 || pool.lp_eligible_shares == 0 || pool.lp_supply == 0 {
        return 0;
    }
    let eligible = pool.lp_eligible_shares.min(pool.lp_supply);
    let participant_fee = checked_mul_div(fee_mine, eligible, pool.lp_supply).unwrap_or(0);
    if participant_fee == 0 {
        return 0;
    }
    let delta_idx = checked_mul_div(participant_fee, PRICE_ONE, eligible).unwrap_or(0);
    if delta_idx == 0 {
        return 0;
    }
    pool.lp_reward_index = pool.lp_reward_index.saturating_add(delta_idx);
    pool.lp_reward_reserve = add(pool.lp_reward_reserve, participant_fee);
    participant_fee
}

/// Claims accrued MINE LP rewards from `pool` and `rew` without withdrawing LP principal.
pub(crate) fn apply_claim_lp_rewards(
    pool: &mut SpotPool,
    rew: &mut SpotLpReward,
) -> Result<Amount, Refusal> {
    settle_lp_account(pool.lp_reward_index, rew);
    let claimable = rew.accrued_mine.min(pool.lp_reward_reserve);
    if claimable == 0 {
        return Err(Refusal::ZeroAmount);
    }
    rew.accrued_mine = sub(rew.accrued_mine, claimable);
    pool.lp_reward_reserve = sub(pool.lp_reward_reserve, claimable);
    Ok(claimable)
}

fn mature_pool_lps(s: &mut State, asset: SpotAsset) {
    let Some(mut pool) = s.spot_pools.get(&asset).copied() else {
        return;
    };
    let epoch = s.epoch;
    let low = (asset, 0u64, AccountId([0u8; 32]));
    let high = (asset, epoch, AccountId([0xffu8; 32]));
    let due: Vec<(SpotAsset, u64, AccountId)> = s
        .spot_lp_maturities
        .in_range(&low, &high, MAX_LP_MATURATIONS_PER_CALL);
    if due.is_empty() {
        return;
    }
    for key in due {
        s.spot_lp_maturities.remove(&key);
        let (a, _, who) = key;
        if let Some(mut rew) = s.spot_lp_rewards.get(&(a, who)).copied() {
            apply_mature_lp(&mut pool, &mut rew, epoch);
            s.spot_lp_rewards.insert((a, who), rew);
        }
    }
    s.spot_pools.insert(asset, pool);
}

fn mature_single_lp(s: &mut State, asset: SpotAsset, who: AccountId) {
    let epoch = s.epoch;
    let Some(mut rew) = s.spot_lp_rewards.get(&(asset, who)).copied() else {
        return;
    };
    if rew.pending_shares == 0 || epoch < rew.pending_eligible_epoch {
        return;
    }
    let Some(mut pool) = s.spot_pools.get(&asset).copied() else {
        return;
    };
    s.spot_lp_maturities
        .remove(&(asset, rew.pending_eligible_epoch, who));
    apply_mature_lp(&mut pool, &mut rew, epoch);
    s.spot_lp_rewards.insert((asset, who), rew);
    s.spot_pools.insert(asset, pool);
}

/// Credits up to `fee_mine` into `asset`'s active permissionless LP reward accumulator; returns
/// `(participant_lp_fee, protocol_lp_fee)` where:
/// - `participant_lp_fee` is credited pro-rata to warmed-up participant LPs (`lp_eligible_shares / lp_supply`),
/// - `protocol_lp_fee` is the protocol-locked LP's pro-rata share (`fee_mine - participant_lp_fee`
///   when a seeded pool with `lp_supply > 0` exists), routed cleanly to `veMINE` (V5.1 R19),
/// - `(0, 0)` when no seeded SpotPool exists for `asset`.
pub(crate) fn credit_lp_fee_reward(
    s: &mut State,
    asset: SpotAsset,
    fee_mine: Amount,
) -> (Amount, Amount) {
    if fee_mine == 0 {
        return (0, 0);
    }
    mature_pool_lps(s, asset);
    let Some(p) = s.spot_pools.get_mut(&asset) else {
        return (0, 0);
    };
    if p.lp_supply == 0 {
        return (0, 0);
    }
    let participant = apply_lp_fee_reward(p, fee_mine);
    let protocol_lp = sub(fee_mine, participant);
    (participant, protocol_lp)
}

/// Claims accrued MINE LP fee-share rewards for `who` on `asset` without withdrawing LP principal.
pub(crate) fn claim_lp_rewards(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    mature_pool_lps(s, asset);
    mature_single_lp(s, asset, who);
    let mut pool = s.spot_pools.get(&asset).copied().ok_or(Refusal::NoSuchPool)?;
    let mut rew = s
        .spot_lp_rewards
        .get(&(asset, who))
        .copied()
        .ok_or(Refusal::ZeroAmount)?;
    let claimable = apply_claim_lp_rewards(&mut pool, &mut rew)?;
    if rew.eligible_shares == 0 && rew.pending_shares == 0 && rew.accrued_mine == 0 {
        s.spot_lp_rewards.remove(&(asset, who));
    } else {
        s.spot_lp_rewards.insert((asset, who), rew);
    }
    s.spot_pools.insert(asset, pool);
    s.credit(who, claimable);
    fx.push(Effect::SpotLpRewardsClaimed {
        asset,
        account: who,
        amount: claimable,
    });
    Ok(())
}

/// Per-account permissionless LP reward tracking with anti-JIT warmup (`SpotLpReward`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SpotLpReward {
    /// Warmed-up LP shares currently accruing `lp_reward_index` rewards.
    pub eligible_shares: Amount,
    /// Newly added LP shares waiting for `pending_eligible_epoch` (anti-JIT warmup).
    pub pending_shares: Amount,
    /// Chain epoch at or after which `pending_shares` graduate to `eligible_shares`.
    pub pending_eligible_epoch: u64,
    /// Last settled pool `lp_reward_index` for `eligible_shares`.
    pub reward_index: u128,
    /// Claimable MINE rewards accrued so far.
    pub accrued_mine: Amount,
}

/// One resting limit order on a spot pool (`State::spot_limits`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpotLimit {
    /// Which side is sold.
    pub side: SpotSide,
    /// Escrowed amount of MINE (`SellMine`) or dormant drop tokens (`SellToken`).
    pub amount: Amount,
    /// Minimum net output accepted (`Token` for `SellMine`, `MINE` for `SellToken`).
    pub min_out: Amount,
    /// Trigger price key in MINE per token at `PRICE_ONE` scale.
    pub price_key: Amount,
}

/// Who submitted a swap order in the current block's batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotOrderOwner {
    /// An immediate swap submitted in this block.
    Account(AccountId),
    /// A resting limit order triggered into this block's batch.
    Limit(AccountId),
}

/// One swap queued into the current block's uniform clearing batch (`State::spot_batch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpotOrder {
    /// The pool traded.
    pub asset: SpotAsset,
    /// Who owns the order.
    pub owner: SpotOrderOwner,
    /// Which side is sold.
    pub side: SpotSide,
    /// Escrowed input amount.
    pub amount: Amount,
    /// Minimum net output required for the order to clear.
    pub min_out: Amount,
}

/// Exact integer floor of `sqrt(a * b)` for 128-bit operands, computed in pure 256-bit arithmetic
/// with zero floating-point operations.
pub fn isqrt_product(a: Amount, b: Amount) -> u128 {
    if a == 0 || b == 0 {
        return 0;
    }
    let (hi, lo) = mul_wide(a, b);
    // Binary search for the largest `x: u128` such that `x * x <= (hi, lo)`.
    let mut low: u128 = 1;
    let mut high: u128 = u128::MAX;
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        let (m_hi, m_lo) = mul_wide(mid, mid);
        if (m_hi, m_lo) <= (hi, lo) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

/// `ceil(a * b / d)` for 128-bit operands; `None` if `d == 0` or the quotient overflows `u128`.
fn ceil_mul_div(a: Amount, b: Amount, d: Amount) -> Option<Amount> {
    let floor = checked_mul_div(a, b, d)?;
    if cmp_products(floor, d, a, b) == Ordering::Less {
        floor.checked_add(1)
    } else {
        Some(floor)
    }
}

/// Trigger price key in MINE per token at `PRICE_ONE` scale:
/// - `SellToken`: minimum MINE per token the seller will accept (`min_out * PRICE_ONE / amount`).
/// - `SellMine`: maximum MINE per token the buyer will pay (`amount * PRICE_ONE / min_out`).
pub fn price_key(side: SpotSide, amount: Amount, min_out: Amount) -> Amount {
    match side {
        SpotSide::SellToken => checked_mul_div(min_out, PRICE_ONE, amount).unwrap_or(Amount::MAX),
        SpotSide::SellMine => checked_mul_div(amount, PRICE_ONE, min_out).unwrap_or(Amount::MAX),
    }
}

/// Current spot price of `asset` in MINE per token at `PRICE_ONE` scale, or `None` if empty.
pub fn spot_price(pool: &SpotPool) -> Option<Amount> {
    if pool.mine_reserve == 0 || pool.token_reserve == 0 {
        return None;
    }
    Some(checked_mul_div(pool.mine_reserve, PRICE_ONE, pool.token_reserve).unwrap_or(Amount::MAX))
}

/// Value of `tokens` of `asset` in MINE at the pool's last reserves, rounded up (for session key limits).
pub(crate) fn tokens_in_mine(s: &State, asset: SpotAsset, tokens: Amount) -> Amount {
    let Some(pool) = s.spot_pools.get(&asset) else {
        return Amount::MAX;
    };
    if pool.token_reserve == 0 || pool.mine_reserve == 0 {
        return Amount::MAX;
    }
    match checked_mul_div(tokens, pool.mine_reserve, pool.token_reserve) {
        Some(floor) => floor.saturating_add(1),
        None => Amount::MAX,
    }
}

/// Total dormant tokens of `asset` currently escrowed across its spot pool, resting limits,
/// in-flight batch orders, and the rule-bound MM guard's dormant inventory.
pub fn escrowed_tokens(s: &State, asset: SpotAsset) -> Amount {
    let mut total = s.spot_pools.get(&asset).map_or(0, |p| p.token_reserve);
    for ((a, _), lim) in &s.spot_limits {
        if *a == asset && lim.side == SpotSide::SellToken {
            total = add(total, lim.amount);
        }
    }
    for o in &s.spot_batch {
        if o.asset == asset
            && o.side == SpotSide::SellToken
            && !matches!(o.owner, SpotOrderOwner::Limit(_))
        {
            total = add(total, o.amount);
        }
    }
    if let Some(&mm_tok) = s.mm_guard.spot_inventory.get(&asset) {
        total = add(total, mm_tok);
    }
    total = add(total, crate::quoting_vault::escrowed_tokens(s, asset));
    total
}

/// Locks `amount` eligible units of `asset` from `who` into dormant spot custody.
pub(crate) fn lock_token_pub(
    s: &mut State,
    asset: SpotAsset,
    who: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    lock_token(s, asset, who, amount)
}

/// Unlocks `amount` dormant units of `asset` from spot custody back into `who`'s eligible balance.
pub(crate) fn unlock_token_pub(s: &mut State, asset: SpotAsset, who: AccountId, amount: Amount) {
    unlock_token(s, asset, who, amount);
}

/// Locks `amount` eligible units of `asset` from `who` into dormant spot custody.
fn lock_token(
    s: &mut State,
    asset: SpotAsset,
    who: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    match asset {
        SpotAsset::Edge => crate::house::lock_edge_to_spot(s, who, amount),
        SpotAsset::Biz(b) => crate::biz::lock_units_to_spot(s, b, who, amount),
    }
}

/// Unlocks `amount` dormant units of `asset` from spot custody back into `who`'s eligible balance.
fn unlock_token(s: &mut State, asset: SpotAsset, who: AccountId, amount: Amount) {
    if amount == 0 {
        return;
    }
    match asset {
        SpotAsset::Edge => crate::house::unlock_edge_from_spot(s, who, amount),
        SpotAsset::Biz(b) => crate::biz::unlock_units_from_spot(s, b, who, amount),
    }
}

/// Routes `fee` MINE directly into `asset`'s holder distribution pool.
fn credit_holder_fee(s: &mut State, asset: SpotAsset, fee: Amount, fx: &mut Vec<Effect>) {
    if fee == 0 {
        return;
    }
    match asset {
        SpotAsset::Edge => crate::house::credit_spot_fee(s, fee, fx),
        SpotAsset::Biz(b) => crate::biz::credit_spot_fee(s, b, fee, fx),
    }
}

/// Splits a MINE-side swap fee into `(holder_fee, lp_fee)` so that
/// `holder_fee + lp_fee == part(amount, fee_bps)` to the exact unit.
///
/// Precondition: `holder_fee_bps <= fee_bps <= MAX_FEE_BPS`.
pub fn split_mine_fee(amount: Amount, fee_bps: u32, holder_fee_bps: u32) -> (Amount, Amount) {
    let total = part(amount, fee_bps);
    let holders = part(amount, holder_fee_bps);
    let lp = sub(total, holders);
    (holders, lp)
}

/// Admin-gated pool creation (`ChainInput::SpotCreatePool`).
pub(crate) fn create_pool(
    s: &mut State,
    asset: SpotAsset,
    fee_bps: u32,
    holder_fee_bps: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.spot_pools.contains_key(&asset) {
        return Err(Refusal::SpotPoolExists);
    }
    if fee_bps > MAX_FEE_BPS || holder_fee_bps > fee_bps {
        return Err(Refusal::BadParam);
    }
    // Protocol vault listing gate: when the shared vault is enabled, every listed SPOT market
    // must first be registered with a per-market vault inventory cap.
    if s.quoting_vault.enabled {
        crate::quoting_vault::ensure_can_deploy(
            s,
            crate::quoting_vault::QuotedMarket::Spot(asset),
            0,
        )?;
    }
    // For a business pool, verify the pool exists, is past Proposed (and not Retired), and
    // explicitly allows unit transfers into spot custody.
    if let SpotAsset::Biz(b) = asset {
        let pool = s.biz_pools.get(&b).ok_or(Refusal::NoSuchPool)?;
        if matches!(
            pool.manifest.lifecycle.state,
            crate::biz::PoolState::Proposed | crate::biz::PoolState::Retired
        ) {
            return Err(Refusal::PoolNotActive);
        }
        if !pool.manifest.ownership_asset.transferable {
            return Err(Refusal::NotAllowed);
        }
    }
    // D-469 & Drop Graduation RFC: pools require transferable graduated ownership assets.
    if !crate::graduation::is_transferable(s, asset) {
        return Err(Refusal::NotAllowed);
    }
    s.spot_pools.insert(
        asset,
        SpotPool {
            mine_reserve: 0,
            token_reserve: 0,
            lp_supply: 0,
            fee_bps,
            holder_fee_bps,
            fees_to_holders: 0,
            active: true,
            twap_cur_sum: 0,
            twap_cur_ms: 0,
            twap_prev_sum: 0,
            twap_prev_ms: 0,
            twap_bucket_start_ms: s.time_ms,
            last_twap_ms: s.time_ms,
            last_twap_price: 0,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    fx.push(Effect::SpotPoolCreated {
        asset,
        fee_bps,
        holder_fee_bps,
    });
    Ok(())
}

/// Computes `(used_mine, used_token, minted_lp, supply_delta)` for `add_liquidity`.
pub(crate) fn compute_add_liquidity(
    pool: &SpotPool,
    mine_amount: Amount,
    token_amount: Amount,
    min_lp: u128,
) -> Result<(Amount, Amount, u128, u128), Refusal> {
    if !pool.active {
        return Err(Refusal::PoolNotActive);
    }
    if pool.lp_supply == 0 {
        if mine_amount < MIN_INITIAL_MINE_SEED || token_amount < MIN_INITIAL_TOKEN_SEED {
            return Err(Refusal::SpotSlippage);
        }
        let total_minted = isqrt_product(mine_amount, token_amount);
        let minted = total_minted
            .checked_sub(MINIMUM_LIQUIDITY)
            .ok_or(Refusal::SpotSlippage)?;
        if minted == 0 || minted < min_lp {
            return Err(Refusal::SpotSlippage);
        }
        Ok((mine_amount, token_amount, minted, total_minted))
    } else {
        let lp_m = checked_mul_div(mine_amount, pool.lp_supply, pool.mine_reserve)
            .ok_or(Refusal::SpotSlippage)?;
        let lp_t = checked_mul_div(token_amount, pool.lp_supply, pool.token_reserve)
            .ok_or(Refusal::SpotSlippage)?;
        let minted = lp_m.min(lp_t);
        if minted == 0 || minted < min_lp {
            return Err(Refusal::SpotSlippage);
        }
        let need_mine = ceil_mul_div(minted, pool.mine_reserve, pool.lp_supply)
            .ok_or(Refusal::SpotSlippage)?
            .min(mine_amount);
        let need_token = ceil_mul_div(minted, pool.token_reserve, pool.lp_supply)
            .ok_or(Refusal::SpotSlippage)?
            .min(token_amount);
        if need_mine == 0 || need_token == 0 {
            return Err(Refusal::ZeroAmount);
        }
        Ok((need_mine, need_token, minted, minted))
    }
}

/// Applies validated deposit amounts and anti-JIT LP warmup state to `pool`, `rew`, and `lp_held`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_add_liquidity_pool(
    pool: &mut SpotPool,
    rew: &mut SpotLpReward,
    lp_held: &mut u128,
    used_mine: Amount,
    used_token: Amount,
    minted: u128,
    supply_delta: u128,
    epoch: u64,
    warmup: u64,
) {
    pool.mine_reserve = add(pool.mine_reserve, used_mine);
    pool.token_reserve = add(pool.token_reserve, used_token);
    pool.lp_supply = add(pool.lp_supply, supply_delta);
    if pool.last_twap_price == 0 {
        pool.last_twap_price = spot_price(pool).unwrap_or(0);
    }
    settle_lp_account(pool.lp_reward_index, rew);
    if warmup == 0 {
        rew.eligible_shares = add(rew.eligible_shares, minted);
        pool.lp_eligible_shares = add(pool.lp_eligible_shares, minted);
    } else {
        rew.pending_shares = add(rew.pending_shares, minted);
        rew.pending_eligible_epoch = epoch.saturating_add(warmup);
    }
    *lp_held = add(*lp_held, minted);
}

/// Pure `remove_liquidity` pool, LP share, and reward settlement preserving `MINIMUM_LIQUIDITY`.
pub(crate) fn apply_remove_liquidity(
    pool: &mut SpotPool,
    rew: &mut SpotLpReward,
    lp_held: &mut u128,
    lp_shares: u128,
    min_mine: Amount,
    min_token: Amount,
) -> Result<(Amount, Amount, Amount), Refusal> {
    if lp_shares > *lp_held
        || pool.lp_supply <= MINIMUM_LIQUIDITY
        || lp_shares >= pool.lp_supply
    {
        return Err(Refusal::Insufficient);
    }
    let mine_out = checked_mul_div(lp_shares, pool.mine_reserve, pool.lp_supply)
        .ok_or(Refusal::SpotSlippage)?;
    let token_out = checked_mul_div(lp_shares, pool.token_reserve, pool.lp_supply)
        .ok_or(Refusal::SpotSlippage)?;
    if mine_out < min_mine || token_out < min_token {
        return Err(Refusal::SpotSlippage);
    }

    settle_lp_account(pool.lp_reward_index, rew);
    let reward_paid = rew.accrued_mine.min(pool.lp_reward_reserve);
    rew.accrued_mine = sub(rew.accrued_mine, reward_paid);
    let from_pending = lp_shares.min(rew.pending_shares);
    rew.pending_shares -= from_pending;
    let from_eligible = (lp_shares - from_pending).min(rew.eligible_shares);
    rew.eligible_shares -= from_eligible;

    pool.mine_reserve = sub(pool.mine_reserve, mine_out);
    pool.token_reserve = sub(pool.token_reserve, token_out);
    pool.lp_supply = sub(pool.lp_supply, lp_shares);
    pool.lp_eligible_shares = sub(pool.lp_eligible_shares, from_eligible);
    pool.lp_reward_reserve = sub(pool.lp_reward_reserve, reward_paid);
    *lp_held -= lp_shares;

    Ok((mine_out, token_out, reward_paid))
}

/// Deposits MINE and eligible drop tokens into a spot pool in exchange for LP shares.
/// LP shares are redemption receipts only — never drop ownership units.
pub(crate) fn add_liquidity(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    mine_amount: Amount,
    token_amount: Amount,
    min_lp: u128,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if mine_amount == 0 || token_amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let pool = s
        .spot_pools
        .get(&asset)
        .copied()
        .ok_or(Refusal::NoSuchPool)?;
    let (used_mine, used_token, minted, supply_delta) =
        compute_add_liquidity(&pool, mine_amount, token_amount, min_lp)?;

    // Check and debit ordinary MINE first; if token lock fails, refund MINE atomically.
    s.debit(who, used_mine)?;
    if let Err(err) = lock_token(s, asset, who, used_token) {
        s.credit(who, used_mine);
        return Err(err);
    }

    mature_pool_lps(s, asset);
    mature_single_lp(s, asset, who);
    let epoch = s.epoch;
    let time_ms = s.time_ms;
    let warmup = s.params.lp_reward_warmup_epochs;
    let mut rew = s.spot_lp_rewards.get(&(asset, who)).copied().unwrap_or_default();
    let old_pending = (rew.pending_shares, rew.pending_eligible_epoch);
    let mut lp_held = s.spot_lp.get(&(asset, who)).copied().unwrap_or(0);
    let p = s
        .spot_pools
        .get_mut(&asset)
        .expect("spot pool verified present above");
    apply_add_liquidity_pool(
        p,
        &mut rew,
        &mut lp_held,
        used_mine,
        used_token,
        minted,
        supply_delta,
        epoch,
        warmup,
    );
    if p.last_twap_ms == 0 {
        p.last_twap_ms = time_ms;
        p.twap_bucket_start_ms = time_ms;
    }
    record_twap_sample(p, time_ms);
    if old_pending.0 > 0
        && (rew.pending_shares == 0 || rew.pending_eligible_epoch != old_pending.1)
    {
        s.spot_lp_maturities
            .remove(&(asset, old_pending.1, who));
    }
    if rew.pending_shares > 0 {
        s.spot_lp_maturities
            .insert((asset, rew.pending_eligible_epoch, who));
    }
    s.spot_lp_rewards.insert((asset, who), rew);
    s.spot_lp.insert((asset, who), lp_held);

    fx.push(Effect::SpotLiquidityAdded {
        asset,
        account: who,
        mine: used_mine,
        tokens: used_token,
        lp_minted: minted,
    });
    Ok(())
}

/// Burns LP shares to withdraw pro-rata MINE and dormant drop tokens from the pool.
pub(crate) fn remove_liquidity(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    lp_shares: u128,
    min_mine: Amount,
    min_token: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if lp_shares == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if who == PROTOCOL_LOCKED_LP_ACCOUNT {
        return Err(Refusal::NotAllowed);
    }
    mature_pool_lps(s, asset);
    mature_single_lp(s, asset, who);
    let mut pool = s
        .spot_pools
        .get(&asset)
        .copied()
        .ok_or(Refusal::NoSuchPool)?;
    let mut held = s.spot_lp.get(&(asset, who)).copied().unwrap_or(0);
    let mut rew = s.spot_lp_rewards.get(&(asset, who)).copied().unwrap_or_default();
    let old_pending = (rew.pending_shares, rew.pending_eligible_epoch);
    let (mine_out, token_out, reward_paid) =
        apply_remove_liquidity(&mut pool, &mut rew, &mut held, lp_shares, min_mine, min_token)?;

    s.spot_pools.insert(asset, pool);
    if old_pending.0 > 0 && rew.pending_shares == 0 {
        s.spot_lp_maturities
            .remove(&(asset, old_pending.1, who));
    }
    if rew.eligible_shares == 0 && rew.pending_shares == 0 && rew.accrued_mine == 0 {
        s.spot_lp_rewards.remove(&(asset, who));
    } else {
        s.spot_lp_rewards.insert((asset, who), rew);
    }
    if held == 0 {
        s.spot_lp.remove(&(asset, who));
    } else {
        s.spot_lp.insert((asset, who), held);
    }

    let total_mine_credit = add(mine_out, reward_paid);
    if total_mine_credit > 0 {
        s.credit(who, total_mine_credit);
    }
    if reward_paid > 0 {
        fx.push(Effect::SpotLpRewardsClaimed {
            asset,
            account: who,
            amount: reward_paid,
        });
    }
    unlock_token(s, asset, who, token_out);

    fx.push(Effect::SpotLiquidityRemoved {
        asset,
        account: who,
        mine: mine_out,
        tokens: token_out,
        lp_burned: lp_shares,
    });
    Ok(())
}

/// Queues an immediate spot swap into this block's uniform-price batch.
pub(crate) fn swap(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    side: SpotSide,
    amount: Amount,
    min_out: Amount,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let pool = s
        .spot_pools
        .get(&asset)
        .copied()
        .ok_or(Refusal::NoSuchPool)?;
    if !pool.active || pool.mine_reserve == 0 || pool.token_reserve == 0 {
        return Err(Refusal::PoolNotActive);
    }
    if s.spot_batch
        .iter()
        .any(|o| o.asset == asset && o.side != side && spot_owner_id(&o.owner) == who)
        || s.spot_limits
            .get(&(asset, who))
            .is_some_and(|l| l.side != side)
    {
        return Err(Refusal::NotAllowed);
    }
    match side {
        SpotSide::SellMine => s.debit(who, amount)?,
        SpotSide::SellToken => lock_token(s, asset, who, amount)?,
    }
    s.spot_batch.push(SpotOrder {
        asset,
        owner: SpotOrderOwner::Account(who),
        side,
        amount,
        min_out,
    });
    Ok(())
}

/// Places one resting limit order on `asset` (escrowing MINE or dormant drop tokens).
pub(crate) fn set_limit(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    side: SpotSide,
    amount: Amount,
    min_out: Amount,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 || min_out == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let pool = s
        .spot_pools
        .get(&asset)
        .copied()
        .ok_or(Refusal::NoSuchPool)?;
    if !pool.active {
        return Err(Refusal::PoolNotActive);
    }
    if s.spot_limits.contains_key(&(asset, who)) {
        return Err(Refusal::WaitingState);
    }
    if s.spot_batch
        .iter()
        .any(|o| o.asset == asset && o.side != side && spot_owner_id(&o.owner) == who)
    {
        return Err(Refusal::NotAllowed);
    }
    match side {
        SpotSide::SellMine => s.debit(who, amount)?,
        SpotSide::SellToken => lock_token(s, asset, who, amount)?,
    }
    let pk = price_key(side, amount, min_out);
    s.spot_limits.insert(
        (asset, who),
        SpotLimit {
            side,
            amount,
            min_out,
            price_key: pk,
        },
    );
    s.spot_limit_index.insert((asset, side, pk, who));
    Ok(())
}

/// Cancels an account's resting limit order on `asset` and returns its escrowed funds whole.
pub(crate) fn cancel_limit(s: &mut State, who: AccountId, asset: SpotAsset) -> Result<(), Refusal> {
    let lim = s
        .spot_limits
        .remove(&(asset, who))
        .ok_or(Refusal::WaitingState)?;
    s.spot_limit_index
        .remove(&(asset, lim.side, lim.price_key, who));
    let _ = s.release_storage_deposit(
        crate::state::RSD_KIND_SPOT_LIMIT,
        crate::state::rsd_spot_limit_key(asset, who),
    );
    match lim.side {
        SpotSide::SellMine => s.credit(who, lim.amount),
        SpotSide::SellToken => unlock_token(s, asset, who, lim.amount),
    }
    Ok(())
}

/// Clears every spot pool's batch for this block at one uniform clearing price per pool.
pub(crate) fn clear(s: &mut State, fx: &mut Vec<Effect>) {
    // Collect every pool with direct batch orders or active pools (bounded by pool count, not all limits).
    let mut assets: BTreeSet<SpotAsset> = BTreeSet::new();
    for o in &s.spot_batch {
        assets.insert(o.asset);
    }
    if !s.spot_limit_index.is_empty() {
        for asset in s.spot_pools.keys() {
            assets.insert(*asset);
        }
    }
    if assets.is_empty() {
        return;
    }

    let all_orders = core::mem::take(&mut s.spot_batch);
    let max_limits = s.params.waiting_per_block as usize;

    for asset in assets {
        let mut orders: Vec<SpotOrder> = all_orders
            .iter()
            .copied()
            .filter(|o| o.asset == asset)
            .collect();

        let Some(pool) = s.spot_pools.get(&asset).copied() else {
            // Pool absent: refund any direct orders defensively.
            for o in orders {
                if let SpotOrderOwner::Account(who) = o.owner {
                    match o.side {
                        SpotSide::SellMine => s.credit(who, o.amount),
                        SpotSide::SellToken => unlock_token(s, asset, who, o.amount),
                    }
                }
            }
            continue;
        };

        // Trigger eligible resting limit orders whose price the pool has reached via the ordered
        // `spot_limit_index` (O(log N + K), zero full scan of `spot_limits`, D-505).
        if pool.active && pool.mine_reserve > 0 && pool.token_reserve > 0 {
            let spot = spot_price(&pool).unwrap_or(0);
            // Keenest token sellers (lowest ask <= spot, then lowest AccountId).
            let sell_tok = s.spot_limit_index.in_range(
                &(asset, SpotSide::SellToken, 0, AccountId([0; 32])),
                &(asset, SpotSide::SellToken, spot, AccountId([0xff; 32])),
                max_limits,
            );
            // Keenest MINE buyers (highest bid >= spot).
            let mut sell_mine = s.spot_limit_index.in_range_rev(
                &(asset, SpotSide::SellMine, spot, AccountId([0; 32])),
                &(asset, SpotSide::SellMine, Amount::MAX, AccountId([0xff; 32])),
                max_limits,
            );
            // Deterministic tie-breaking: highest price first, then lowest AccountId.
            sell_mine.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.3.cmp(&b.3)));
            for (_, _, _, who) in sell_tok.into_iter().chain(sell_mine) {
                let Some(lim) = s.spot_limits.get(&(asset, who)).copied() else {
                    continue;
                };
                orders.push(SpotOrder {
                    asset,
                    owner: SpotOrderOwner::Limit(who),
                    side: lim.side,
                    amount: lim.amount,
                    min_out: lim.min_out,
                });
            }
        }

        if orders.is_empty() {
            continue;
        }

        // If reserves were emptied after orders were queued, refund direct orders.
        if !pool.active || pool.mine_reserve == 0 || pool.token_reserve == 0 {
            for o in orders {
                if let SpotOrderOwner::Account(who) = o.owner {
                    match o.side {
                        SpotSide::SellMine => s.credit(who, o.amount),
                        SpotSide::SellToken => unlock_token(s, asset, who, o.amount),
                    }
                }
            }
            continue;
        }

        // Precompute MINE-side input fee deductions for SellMine (buy token) orders.
        let mine_fees: Vec<(Amount, Amount, Amount)> = orders
            .iter()
            .map(|o| match o.side {
                SpotSide::SellMine => {
                    let (h, l) = split_mine_fee(o.amount, pool.fee_bps, pool.holder_fee_bps);
                    (sub(o.amount, add(h, l)), h, l)
                }
                SpotSide::SellToken => (0, 0, 0),
            })
            .collect();

        let mut live = vec![true; orders.len()];
        let mut seen_sides: std::collections::BTreeMap<AccountId, SpotSide> =
            std::collections::BTreeMap::new();
        for (i, o) in orders.iter().enumerate() {
            let owner = spot_owner_id(&o.owner);
            match seen_sides.get(&owner) {
                Some(&prev) if prev != o.side => live[i] = false,
                None => {
                    seen_sides.insert(owner, o.side);
                }
                _ => {}
            }
        }
        let (mut r_mine_1, mut r_tok_1, mut mine_in, mut token_in);
        loop {
            mine_in = 0;
            token_in = 0;
            for (i, o) in orders.iter().enumerate() {
                if !live[i] {
                    continue;
                }
                match o.side {
                    SpotSide::SellMine => mine_in = add(mine_in, mine_fees[i].0),
                    SpotSide::SellToken => token_in = add(token_in, o.amount),
                }
            }
            r_mine_1 = add(pool.mine_reserve, mine_in);
            r_tok_1 = add(pool.token_reserve, token_in);
            let mut dropped = false;
            for (i, o) in orders.iter().enumerate() {
                if !live[i] {
                    continue;
                }
                let net_out = match o.side {
                    SpotSide::SellMine => {
                        checked_mul_div(mine_fees[i].0, r_tok_1, r_mine_1).unwrap_or(0)
                    }
                    SpotSide::SellToken => {
                        let gross = checked_mul_div(o.amount, r_mine_1, r_tok_1).unwrap_or(0);
                        let (h, l) = split_mine_fee(gross, pool.fee_bps, pool.holder_fee_bps);
                        sub(gross, add(h, l))
                    }
                };
                if net_out == 0 || net_out < o.min_out {
                    live[i] = false;
                    dropped = true;
                }
            }
            if !dropped {
                break;
            }
        }

        let (
            mut mine_out_gross,
            mut mine_out_net,
            mut token_out_total,
            mut holder_fees,
            mut lp_fees,
        ) = (
            0 as Amount,
            0 as Amount,
            0 as Amount,
            0 as Amount,
            0 as Amount,
        );
        let (mut cleared, mut unmet, mut still_waiting) = (0u32, 0u32, 0u32);

        for (i, o) in orders.iter().enumerate() {
            if !live[i] {
                unmet += 1;
                match o.owner {
                    SpotOrderOwner::Account(who) => match o.side {
                        SpotSide::SellMine => s.credit(who, o.amount),
                        SpotSide::SellToken => unlock_token(s, asset, who, o.amount),
                    },
                    SpotOrderOwner::Limit(_) => {
                        still_waiting += 1;
                    }
                }
                continue;
            }
            cleared += 1;
            let who = match o.owner {
                SpotOrderOwner::Account(id) => id,
                SpotOrderOwner::Limit(id) => {
                    if let Some(lim) = s.spot_limits.remove(&(asset, id)) {
                        s.spot_limit_index
                            .remove(&(asset, lim.side, lim.price_key, id));
                    }
                    let _ = s.release_storage_deposit(
                        crate::state::RSD_KIND_SPOT_LIMIT,
                        crate::state::rsd_spot_limit_key(asset, id),
                    );
                    id
                }
            };
            match o.side {
                SpotSide::SellMine => {
                    let (net_in, h, l) = mine_fees[i];
                    let tok_out = checked_mul_div(net_in, r_tok_1, r_mine_1).unwrap_or(0);
                    holder_fees = add(holder_fees, h);
                    lp_fees = add(lp_fees, l);
                    token_out_total = add(token_out_total, tok_out);
                    unlock_token(s, asset, who, tok_out);
                }
                SpotSide::SellToken => {
                    let gross = checked_mul_div(o.amount, r_mine_1, r_tok_1).unwrap_or(0);
                    let (h, l) = split_mine_fee(gross, pool.fee_bps, pool.holder_fee_bps);
                    let net_out = sub(gross, add(h, l));
                    holder_fees = add(holder_fees, h);
                    lp_fees = add(lp_fees, l);
                    mine_out_gross = add(mine_out_gross, gross);
                    mine_out_net = add(mine_out_net, net_out);
                    s.credit(who, net_out);
                }
            }
        }

        // Update reserves: LP fees stay in `mine_reserve` (growing `k`); holder fees route to holders.
        let now_ms = s.time_ms;
        let p = s
            .spot_pools
            .get_mut(&asset)
            .expect("spot pool verified present above");
        p.mine_reserve = add(sub(r_mine_1, mine_out_gross), lp_fees);
        p.token_reserve = sub(r_tok_1, token_out_total);
        p.fees_to_holders = add(p.fees_to_holders, holder_fees);
        record_twap_sample(p, now_ms);

        // Route 100% of `holder_fees` (in MINE) to the drop's holder pool.
        credit_holder_fee(s, asset, holder_fees, fx);

        if cleared == 0 && unmet == still_waiting {
            continue;
        }
        fx.push(Effect::SpotBatchCleared {
            asset,
            mine_in,
            token_in,
            mine_out: mine_out_net,
            token_out: token_out_total,
            fee_holders: holder_fees,
            fee_lp: lp_fees,
            cleared,
            unmet,
        });
    }
}

/// Pure quote helper: returns `(net_out, holder_fee_mine, lp_fee_mine)` for a single immediate
/// delivered swap against `pool`.
pub fn quote_swap(
    pool: &SpotPool,
    side: SpotSide,
    amount: Amount,
) -> Option<(Amount, Amount, Amount)> {
    if !pool.active || amount == 0 || pool.mine_reserve == 0 || pool.token_reserve == 0 {
        return None;
    }
    if pool.holder_fee_bps > pool.fee_bps
        || pool.fee_bps > MAX_FEE_BPS
        || pool.fee_bps as u128 >= BPS
    {
        return None;
    }
    match side {
        SpotSide::SellMine => {
            let (h, l) = split_mine_fee(amount, pool.fee_bps, pool.holder_fee_bps);
            let net_in = amount.checked_sub(add(h, l))?;
            let r_mine = pool.mine_reserve.checked_add(net_in)?;
            let out = checked_mul_div(net_in, pool.token_reserve, r_mine)?;
            Some((out, h, l))
        }
        SpotSide::SellToken => {
            let r_tok = pool.token_reserve.checked_add(amount)?;
            let gross = checked_mul_div(amount, pool.mine_reserve, r_tok)?;
            let (h, l) = split_mine_fee(gross, pool.fee_bps, pool.holder_fee_bps);
            let net_out = gross.checked_sub(add(h, l))?;
            Some((net_out, h, l))
        }
    }
}

/// Immediate counter-trend rebalancing trade executed by the rule-bound MM guard (`mm_guard.rs`).
///
/// - `SellMine`: debits `amount` MINE from `RuleAccount::MarketMaker`, swaps against `pool`,
///   routes holder/LP fees identically to normal swaps, and stores acquired tokens in dormant
///   `mm_guard.spot_inventory[asset]` (preserving active `supply` and `k` monotonicity). Returns
///   `(mine_spent, tokens_acquired)`.
/// - `SellToken`: sells `amount` dormant tokens from `mm_guard.spot_inventory[asset]` into `pool`,
///   credits net MINE back to `RuleAccount::MarketMaker`, and routes holder/LP fees. Returns
///   `(gross_mine_notional, tokens_sold)`.
pub(crate) fn mm_rebalance(
    s: &mut State,
    asset: SpotAsset,
    side: SpotSide,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(Amount, Amount), Refusal> {
    if amount == 0 {
        return Err(Refusal::MmGuardBound);
    }
    let pool = s
        .spot_pools
        .get(&asset)
        .copied()
        .ok_or(Refusal::MmGuardBound)?;
    let Some((out, holder_fee, lp_fee)) = quote_swap(&pool, side, amount) else {
        return Err(Refusal::MmGuardBound);
    };
    if out == 0 {
        return Err(Refusal::MmGuardBound);
    }
    match side {
        SpotSide::SellMine => {
            if s.rule_balance(crate::types::RuleAccount::MarketMaker) < amount
                || out >= pool.token_reserve
            {
                return Err(Refusal::MmGuardBound);
            }
            let net_in = sub(amount, add(holder_fee, lp_fee));
            s.rule_sub(crate::types::RuleAccount::MarketMaker, amount);
            let now_ms = s.time_ms;
            let p = s
                .spot_pools
                .get_mut(&asset)
                .expect("spot pool verified present above");
            p.mine_reserve = add(add(p.mine_reserve, net_in), lp_fee);
            p.token_reserve = sub(p.token_reserve, out);
            p.fees_to_holders = add(p.fees_to_holders, holder_fee);
            record_twap_sample(p, now_ms);
            let prev = s.mm_guard.spot_inventory.get(&asset).copied().unwrap_or(0);
            s.mm_guard.spot_inventory.insert(asset, add(prev, out));
            credit_holder_fee(s, asset, holder_fee, fx);
            Ok((amount, out))
        }
        SpotSide::SellToken => {
            let held = s.mm_guard.spot_inventory.get(&asset).copied().unwrap_or(0);
            let gross = add(out, add(holder_fee, lp_fee));
            if amount > held || gross >= pool.mine_reserve {
                return Err(Refusal::MmGuardBound);
            }
            let remaining = held - amount;
            if remaining == 0 {
                s.mm_guard.spot_inventory.remove(&asset);
            } else {
                s.mm_guard.spot_inventory.insert(asset, remaining);
            }
            let now_ms = s.time_ms;
            let p = s
                .spot_pools
                .get_mut(&asset)
                .expect("spot pool verified present above");
            p.token_reserve = add(p.token_reserve, amount);
            p.mine_reserve = add(sub(p.mine_reserve, gross), lp_fee);
            p.fees_to_holders = add(p.fees_to_holders, holder_fee);
            record_twap_sample(p, now_ms);
            s.rule_add(crate::types::RuleAccount::MarketMaker, out);
            credit_holder_fee(s, asset, holder_fee, fx);
            Ok((gross, amount))
        }
    }
}
