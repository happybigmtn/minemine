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
//! - **0% studio cut, MINE-side fees to holders and LPs:** swap fees are taken on the MINE leg
//!   (from MINE input on buys, from gross MINE output on sells) and split strictly between the
//!   drop's holder pool (`holder_fee_bps`, routed to `house.rs` or `biz.rs`) and pool LPs
//!   (`fee_bps - holder_fee_bps`, compounding in `mine_reserve`). No studio fee field exists.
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
    total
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

/// Routes `fee` MINE (0% studio cut) directly into `asset`'s holder distribution pool.
fn credit_holder_fee(s: &mut State, asset: SpotAsset, fee: Amount, fx: &mut Vec<Effect>) {
    if fee == 0 {
        return;
    }
    match asset {
        SpotAsset::Edge => crate::house::credit_spot_fee(s, fee, fx),
        SpotAsset::Biz(b) => crate::biz::credit_spot_fee(s, b, fee, fx),
    }
}

/// Splits a MINE-side swap fee into `(holder_fee, lp_fee)` with 0% studio cut so that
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
        },
    );
    fx.push(Effect::SpotPoolCreated {
        asset,
        fee_bps,
        holder_fee_bps,
    });
    Ok(())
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
    if !pool.active {
        return Err(Refusal::PoolNotActive);
    }
    let (used_mine, used_token, minted, supply_delta) = if pool.lp_supply == 0 {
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
        (mine_amount, token_amount, minted, total_minted)
    } else {
        let lp_m = checked_mul_div(mine_amount, pool.lp_supply, pool.mine_reserve)
            .ok_or(Refusal::SpotSlippage)?;
        let lp_t = checked_mul_div(token_amount, pool.lp_supply, pool.token_reserve)
            .ok_or(Refusal::SpotSlippage)?;
        let minted = lp_m.min(lp_t);
        if minted == 0 || minted < min_lp {
            return Err(Refusal::SpotSlippage);
        }
        // Take exact proportional reserves rounded up so existing LPs are never diluted.
        let need_mine = ceil_mul_div(minted, pool.mine_reserve, pool.lp_supply)
            .ok_or(Refusal::SpotSlippage)?
            .min(mine_amount);
        let need_token = ceil_mul_div(minted, pool.token_reserve, pool.lp_supply)
            .ok_or(Refusal::SpotSlippage)?
            .min(token_amount);
        if need_mine == 0 || need_token == 0 {
            return Err(Refusal::ZeroAmount);
        }
        (need_mine, need_token, minted, minted)
    };

    // Check and debit ordinary MINE first; if token lock fails, refund MINE atomically.
    s.debit(who, used_mine)?;
    if let Err(err) = lock_token(s, asset, who, used_token) {
        s.credit(who, used_mine);
        return Err(err);
    }

    let p = s
        .spot_pools
        .get_mut(&asset)
        .expect("spot pool verified present above");
    p.mine_reserve = add(p.mine_reserve, used_mine);
    p.token_reserve = add(p.token_reserve, used_token);
    p.lp_supply = add(p.lp_supply, supply_delta);

    let prev_lp = s.spot_lp.get(&(asset, who)).copied().unwrap_or(0);
    s.spot_lp.insert((asset, who), add(prev_lp, minted));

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
    let pool = s
        .spot_pools
        .get(&asset)
        .copied()
        .ok_or(Refusal::NoSuchPool)?;
    let held = s.spot_lp.get(&(asset, who)).copied().unwrap_or(0);
    if lp_shares > held || pool.lp_supply <= MINIMUM_LIQUIDITY || lp_shares >= pool.lp_supply {
        return Err(Refusal::Insufficient);
    }
    let mine_out = checked_mul_div(lp_shares, pool.mine_reserve, pool.lp_supply)
        .ok_or(Refusal::SpotSlippage)?;
    let token_out = checked_mul_div(lp_shares, pool.token_reserve, pool.lp_supply)
        .ok_or(Refusal::SpotSlippage)?;
    if mine_out < min_mine || token_out < min_token {
        return Err(Refusal::SpotSlippage);
    }

    let p = s
        .spot_pools
        .get_mut(&asset)
        .expect("spot pool verified present above");
    p.mine_reserve = sub(p.mine_reserve, mine_out);
    p.token_reserve = sub(p.token_reserve, token_out);
    p.lp_supply = sub(p.lp_supply, lp_shares);

    let remaining = held - lp_shares;
    if remaining == 0 {
        s.spot_lp.remove(&(asset, who));
    } else {
        s.spot_lp.insert((asset, who), remaining);
    }

    if mine_out > 0 {
        s.credit(who, mine_out);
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
    match side {
        SpotSide::SellMine => s.debit(who, amount)?,
        SpotSide::SellToken => lock_token(s, asset, who, amount)?,
    }
    s.spot_limits.insert(
        (asset, who),
        SpotLimit {
            side,
            amount,
            min_out,
            price_key: price_key(side, amount, min_out),
        },
    );
    Ok(())
}

/// Cancels an account's resting limit order on `asset` and returns its escrowed funds whole.
pub(crate) fn cancel_limit(s: &mut State, who: AccountId, asset: SpotAsset) -> Result<(), Refusal> {
    let lim = s
        .spot_limits
        .remove(&(asset, who))
        .ok_or(Refusal::WaitingState)?;
    match lim.side {
        SpotSide::SellMine => s.credit(who, lim.amount),
        SpotSide::SellToken => unlock_token(s, asset, who, lim.amount),
    }
    Ok(())
}

/// Clears every spot pool's batch for this block at one uniform clearing price per pool.
pub(crate) fn clear(s: &mut State, fx: &mut Vec<Effect>) {
    // Collect every pool with either direct batch orders or resting limit orders.
    let mut assets: BTreeSet<SpotAsset> = BTreeSet::new();
    for o in &s.spot_batch {
        assets.insert(o.asset);
    }
    for (asset, _) in s.spot_limits.keys() {
        assets.insert(*asset);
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

        // Trigger eligible resting limit orders whose price the pool has reached (bounded).
        if pool.active && pool.mine_reserve > 0 && pool.token_reserve > 0 {
            let spot = spot_price(&pool).unwrap_or(0);
            let mut sell_tok: Vec<(Amount, AccountId, SpotLimit)> = Vec::new();
            let mut sell_mine: Vec<(Amount, AccountId, SpotLimit)> = Vec::new();
            for ((a, who), lim) in &s.spot_limits {
                if *a != asset {
                    continue;
                }
                match lim.side {
                    SpotSide::SellToken if lim.price_key <= spot => {
                        sell_tok.push((lim.price_key, *who, *lim));
                    }
                    SpotSide::SellMine if lim.price_key >= spot => {
                        sell_mine.push((lim.price_key, *who, *lim));
                    }
                    _ => {}
                }
            }
            // Keenest sellers (lowest ask) and keenest buyers (highest bid) first.
            sell_tok.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            sell_mine.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for (_, who, lim) in sell_tok
                .into_iter()
                .take(max_limits)
                .chain(sell_mine.into_iter().take(max_limits))
            {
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
                    s.spot_limits.remove(&(asset, id));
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
        let p = s
            .spot_pools
            .get_mut(&asset)
            .expect("spot pool verified present above");
        p.mine_reserve = add(sub(r_mine_1, mine_out_gross), lp_fees);
        p.token_reserve = sub(r_tok_1, token_out_total);
        p.fees_to_holders = add(p.fees_to_holders, holder_fees);

        // Route 100% of `holder_fees` (in MINE, 0% studio cut) to the drop's holder pool.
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
            let p = s
                .spot_pools
                .get_mut(&asset)
                .expect("spot pool verified present above");
            p.mine_reserve = add(add(p.mine_reserve, net_in), lp_fee);
            p.token_reserve = sub(p.token_reserve, out);
            p.fees_to_holders = add(p.fees_to_holders, holder_fee);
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
            let p = s
                .spot_pools
                .get_mut(&asset)
                .expect("spot pool verified present above");
            p.token_reserve = add(p.token_reserve, amount);
            p.mine_reserve = add(sub(p.mine_reserve, gross), lp_fee);
            p.fees_to_holders = add(p.fees_to_holders, holder_fee);
            s.rule_add(crate::types::RuleAccount::MarketMaker, out);
            credit_holder_fee(s, asset, holder_fee, fx);
            Ok((gross, amount))
        }
    }
}
