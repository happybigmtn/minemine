//! Shared 50/50 fee router for every product and fee kind (D-495).
//!
//! Every fee routes 50% to stakers of the originating product's token and 50% to MINE stakers,
//! with zero fee burn anywhere. Alternating odd-wei rounding keeps cumulative splits within
//! one ledger unit of exact parity.

use crate::effect::{Effect, Refusal};
use crate::num::{add, Amount};
use crate::state::State;
use crate::types::StakeToken;

pub(crate) fn credit_ve_bucket(
    pool: &mut crate::staking::VePool,
    amount: Amount,
    stream_epochs: u64,
) {
    if amount == 0 {
        return;
    }
    if stream_epochs > 0 {
        let was_empty = pool.stream_reservoir == 0 || pool.stream_per_epoch == 0;
        pool.stream_reservoir = add(pool.stream_reservoir, amount);
        let normal_rate = (pool.stream_reservoir / u128::from(stream_epochs)).max(1);
        if was_empty {
            pool.stream_per_epoch = normal_rate;
        } else {
            // Fable V4.2 R19: preserve slower Guard C 60-day backlog streams on tiny incoming fees
            // by adding only the new fee's 14-day rate increment, capped at `normal_rate`.
            let added_rate = amount / u128::from(stream_epochs);
            pool.stream_per_epoch = add(pool.stream_per_epoch, added_rate).min(normal_rate);
        }
    } else {
        pool.pending_fees = add(pool.pending_fees, amount);
    }
}

/// Pure D-495 50/50 pool routing step over `product_pool` and `mine_pool` (zero burn).
///
/// V5.1 R19: `on_lp_fee` splits the `10%` (`lp_fee_share_bps` of `product_share`) LP leg pro-rata
/// across all LP shares and returns `(participant_lp_fee, protocol_lp_fee)`. Participant LPs earn
/// `participant_lp_fee` while the protocol-locked LP's pro-rata share (`protocol_lp_fee`) routes
/// cleanly to `veMINE` (`mine_pool`), restoring `veDROP` to its intended `40%`.
pub(crate) fn route_pools(
    product: StakeToken,
    fee: Amount,
    stream_epochs: u64,
    lp_fee_share_bps: u16,
    product_pool: &mut crate::staking::VePool,
    mine_pool: &mut crate::staking::VePool,
    on_lp_fee: impl FnOnce(crate::types::SpotAsset, Amount) -> (Amount, Amount),
) -> (Amount, Amount) {
    if fee == 0 {
        return (0, 0);
    }
    if product == StakeToken::Mine {
        credit_ve_bucket(mine_pool, fee, stream_epochs);
        return (0, fee);
    }
    let half = fee / 2;
    let rem = fee % 2;
    let (product_share, mine_share) = if rem == 0 {
        (half, half)
    } else if product_pool.odd_to_mine {
        product_pool.odd_to_mine = false;
        (half, half + 1)
    } else {
        product_pool.odd_to_mine = true;
        (half + 1, half)
    };
    let (lp_participant, lp_protocol_to_mine) = if lp_fee_share_bps > 0 {
        let target = crate::num::part(product_share, lp_fee_share_bps as u32);
        if target > 0 {
            if let Some(asset) = spot_asset_of(product) {
                on_lp_fee(asset, target)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        }
    } else {
        (0, 0)
    };
    let ve_product_share = product_share - add(lp_participant, lp_protocol_to_mine);
    let mine_total = add(mine_share, lp_protocol_to_mine);
    credit_ve_bucket(product_pool, ve_product_share, stream_epochs);
    credit_ve_bucket(mine_pool, mine_total, stream_epochs);
    (product_share - lp_protocol_to_mine, mine_total)
}

/// Routes `fee` MINE from `product` into the vote-escrow pending fee buckets (50% `product`,
/// 50% `StakeToken::Mine`; 100% `StakeToken::Mine` if `product == StakeToken::Mine`).
pub fn route(
    s: &mut State,
    product: StakeToken,
    fee: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(Amount, Amount), Refusal> {
    if fee == 0 {
        return Ok((0, 0));
    }
    if let Some(asset) = spot_asset_of(product) {
        // V4 Guard D: record ordinary drop fees into today's drop fee tally (bound faucet MINE
        // routes via `StakeToken::Mine` and never inflates any drop's trailing fee EMA).
        match asset {
            crate::types::SpotAsset::Edge => {
                s.house.fees_today = add(s.house.fees_today, fee);
            }
            crate::types::SpotAsset::Biz(b) => {
                if let Some(p) = s.biz_pools.get_mut(&b) {
                    p.fees_today = add(p.fees_today, fee);
                }
            }
        }
        if let Some(res) = crate::graduation::route_phase1_fee(s, asset, Some(product), fee, fx) {
            return Ok(res);
        }
    }
    let stream_epochs = s.params.ve_stream_epochs;
    let lp_fee_share_bps = s.params.lp_fee_share_bps;
    let mut product_pool = if product == StakeToken::Mine {
        crate::staking::VePool::default()
    } else {
        s.ve_pools.get(&product).copied().unwrap_or_default()
    };
    let mut mine_pool = s.ve_pools.get(&StakeToken::Mine).copied().unwrap_or_default();
    let (product_share, mine_share) = route_pools(
        product,
        fee,
        stream_epochs,
        lp_fee_share_bps,
        &mut product_pool,
        &mut mine_pool,
        |asset, target| crate::spot::credit_lp_fee_reward(s, asset, target),
    );
    if product != StakeToken::Mine {
        s.ve_pools.insert(product, product_pool);
    }
    s.ve_pools.insert(StakeToken::Mine, mine_pool);
    fx.push(Effect::FeeRouted {
        product,
        product_share,
        mine_share,
    });
    Ok((product_share, mine_share))
}

fn spot_asset_of(product: StakeToken) -> Option<crate::types::SpotAsset> {
    match product {
        StakeToken::Edge => Some(crate::types::SpotAsset::EDGE),
        StakeToken::Perp => Some(crate::types::SpotAsset::PERP),
        StakeToken::Rake => Some(crate::types::SpotAsset::RAKE),
        StakeToken::Myth => Some(crate::types::SpotAsset::MYTH),
        StakeToken::Art => Some(crate::types::SpotAsset::ART),
        StakeToken::Meme => Some(crate::types::SpotAsset::MEME),
        StakeToken::Mine | StakeToken::Odds => None,
    }
}
