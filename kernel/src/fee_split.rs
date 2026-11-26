//! Unified D-495 fee waterfall and staker split (zero fee burn).
//!
//! Every trading and product fee across MEME, ODDS, PERP, NDF, ART, and SPOT follows one exact,
//! conservation-preserving waterfall:
//! 1. **Published vault fee share** (`vault_fee_bps <= MAX_VAULT_FEE_BPS`): credited to the
//!    shared protocol quoting vault (`RuleAccount::Liquidity`) before the staker split.
//! 2. **Two-sided depth maker rebate pool** (`maker_rebate_bps <= MAX_MAKER_REBATE_BPS = 9_000`,
//!    i.e. at most 90% of net fees): reserved for depth-scored makers before the staker split.
//!    Zero MINE is minted for volume.
//! 3. **D-495 50/50 staker split (zero burn):** remaining fees divide 50% to stakers of that
//!    product's token and 50% to MINE stakers (`State::revenue.mine_today`).
//!
//! Products whose vote-escrow staking pools live on `ve_pools` route 100% of their post-vault,
//! post-rebate staker fees through [`crate::fee_router::route`] when `fee_router_enabled` is set.

use crate::effect::Effect;
use crate::num::{add, part, sub, Amount};
use crate::quoting_vault::QuotedMarket;
use crate::state::State;
use crate::types::{RuleAccount, SpotAsset, StakeToken};

/// Maximum permitted vault fee share: 50% (`5_000` bps).
pub const MAX_VAULT_FEE_BPS: u32 = 5_000;

/// Maximum permitted maker rebate share of net fees: 90% (`9_000` bps; `01-liquidity-bootstrap`).
pub const MAX_MAKER_REBATE_BPS: u32 = 9_000;

/// Fee burn under D-495: strictly zero everywhere.
pub const FEE_BURN_BPS: u32 = 0;

/// Product venue whose fees flow through the D-495 waterfall.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeeProduct {
    /// MEME launch bonding curve.
    Meme,
    /// ODDS v1 binary order book.
    Odds,
    /// PERP leveraged listings.
    Perp,
    /// MINE/USDC non-deliverable forward.
    Ndf,
    /// Curated ART releases.
    Art,
    /// Drop-token SPOT pool or HIP-2 ladder.
    Spot(SpotAsset),
}

impl FeeProduct {
    /// Vote-escrow [`StakeToken`] associated with this fee-generating product.
    #[must_use]
    pub fn stake_token(self) -> StakeToken {
        match self {
            Self::Meme => StakeToken::Meme,
            Self::Odds => StakeToken::Odds,
            Self::Perp | Self::Ndf => StakeToken::Perp,
            Self::Art => StakeToken::Art,
            Self::Spot(SpotAsset::Edge) => StakeToken::Edge,
            Self::Spot(SpotAsset::Biz(b)) => {
                StakeToken::from_business(b).unwrap_or(StakeToken::Mine)
            }
        }
    }
}

/// Exact integer split of one gross fee payment.
///
/// Conservation identity:
/// `vault_share + maker_rebate + product_stakers + mine_stakers == gross_fee` (zero burn, zero dust).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeWaterfall {
    /// Published share credited to the shared protocol quoting vault.
    pub vault_share: Amount,
    /// Share reserved for two-sided depth maker rebates (strictly `<= 90%` of net fees).
    pub maker_rebate: Amount,
    /// D-495 50% share of remaining fees for staked holders of this product's token.
    pub product_stakers: Amount,
    /// D-495 50% share of remaining fees for staked MINE holders.
    pub mine_stakers: Amount,
}

impl FeeWaterfall {
    /// Computes the exact zero-burn D-495 waterfall for `gross_fee`.
    ///
    /// Both `vault_fee_bps` and `maker_rebate_bps` are clamped to their published ceilings
    /// (`MAX_VAULT_FEE_BPS` and `MAX_MAKER_REBATE_BPS`), ensuring maker rebates never exceed 90%
    /// of net fees after the vault share and zero MINE is burned.
    #[must_use]
    pub fn compute(gross_fee: Amount, vault_fee_bps: u32, maker_rebate_bps: u32) -> Self {
        if gross_fee == 0 {
            return Self::default();
        }
        let vault_bps = vault_fee_bps.min(MAX_VAULT_FEE_BPS);
        let rebate_bps = maker_rebate_bps.min(MAX_MAKER_REBATE_BPS);
        let vault_share = part(gross_fee, vault_bps);
        let net_after_vault = sub(gross_fee, vault_share);
        let maker_rebate = part(net_after_vault, rebate_bps);
        let staker_net = sub(net_after_vault, maker_rebate);
        let (product_stakers, mine_stakers) = split_staker_fees(staker_net);
        Self {
            vault_share,
            maker_rebate,
            product_stakers,
            mine_stakers,
        }
    }
}

/// Pure D-495 50/50 split with zero fee burn: returns `(product_stakers, mine_stakers)` summing
/// identically to `net_fee`.
#[must_use]
pub const fn split_staker_fees(net_fee: Amount) -> (Amount, Amount) {
    let product = net_fee / 2;
    (product, net_fee - product)
}

/// Per-product D-495 fee accounting ledger (`State::fee_splits`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeBucket {
    /// Cumulative MINE routed to product holder pools (`ve_pools[product]` / `house` / `biz`).
    pub product_stakers_total: Amount,
    /// Cumulative MINE routed to MINE stakers (`ve_pools[Mine]` or legacy `revenue.mine_today`).
    pub mine_stakers_total: Amount,
    /// Cumulative MINE routed to the protocol quoting vault (`RuleAccount::Liquidity`).
    pub vault_fees_total: Amount,
    /// Cumulative MINE allocated to the two-sided depth maker rebate pool.
    pub maker_rebates_total: Amount,
}

/// Routes an already-debited `gross_fee` MINE through the unified D-495 waterfall:
/// 1. `vault_share` -> `RuleAccount::Liquidity` (+ vault fee counters),
/// 2. `maker_rebate` -> `State::quoting_vault.maker_rebate_pool`,
/// 3. Remaining `staker_net` -> [`crate::fee_router::route`] (`ve_pools[product]` + `ve_pools[Mine]`)
///    when `s.params.fee_router_enabled` (zero burn, zero `revenue.mine_today`).
///
/// The caller must already have debited `gross_fee` from the fee payer so global MINE
/// conservation holds identically.
pub(crate) fn route_fee(
    s: &mut State,
    product: FeeProduct,
    market: Option<QuotedMarket>,
    gross_fee: Amount,
    include_vault_and_rebates: bool,
    fx: &mut Vec<Effect>,
) -> FeeWaterfall {
    if gross_fee == 0 {
        return FeeWaterfall::default();
    }
    let (vault_bps, rebate_bps) = if include_vault_and_rebates && s.quoting_vault.enabled {
        (
            s.quoting_vault.vault_fee_bps,
            s.quoting_vault.maker_rebate_bps,
        )
    } else {
        (0, 0)
    };
    let mut w = FeeWaterfall::compute(gross_fee, vault_bps, rebate_bps);

    if w.vault_share > 0 {
        s.rule_add(RuleAccount::Liquidity, w.vault_share);
        s.quoting_vault.fees_earned = add(s.quoting_vault.fees_earned, w.vault_share);
        if let Some(m) = market {
            if let Some(vm) = s.vault_markets.get_mut(&m) {
                vm.fees_earned = add(vm.fees_earned, w.vault_share);
            }
        }
    }
    if w.maker_rebate > 0 {
        s.quoting_vault.maker_rebate_pool = add(s.quoting_vault.maker_rebate_pool, w.maker_rebate);
    }

    let staker_net = add(w.product_stakers, w.mine_stakers);
    if s.params.fee_router_enabled {
        let (routed_product, routed_mine) =
            crate::fee_router::route(s, product.stake_token(), staker_net, fx)
                .expect("fee product stake token valid");
        w.product_stakers = routed_product;
        w.mine_stakers = routed_mine;
    } else {
        // Legacy test-only fallback when fee router is disabled.
        match product {
            FeeProduct::Spot(SpotAsset::Edge) => {
                crate::house::credit_spot_fee(s, w.product_stakers, fx);
                s.revenue.mine_today = add(s.revenue.mine_today, w.mine_stakers);
            }
            FeeProduct::Spot(SpotAsset::Biz(b)) if s.biz_pools.contains_key(&b) => {
                crate::biz::credit_spot_fee(s, b, w.product_stakers, fx);
                s.revenue.mine_today = add(s.revenue.mine_today, w.mine_stakers);
            }
            _ => {
                s.revenue.mine_today = add(s.revenue.mine_today, staker_net);
            }
        }
    }

    let mut bucket = s.fee_splits.get(&product).copied().unwrap_or_default();
    bucket.vault_fees_total = add(bucket.vault_fees_total, w.vault_share);
    bucket.maker_rebates_total = add(bucket.maker_rebates_total, w.maker_rebate);
    bucket.product_stakers_total = add(bucket.product_stakers_total, w.product_stakers);
    bucket.mine_stakers_total = add(bucket.mine_stakers_total, w.mine_stakers);
    s.fee_splits.insert(product, bucket);

    fx.push(Effect::FeeSplitRouted {
        product,
        gross_fee,
        vault_share: w.vault_share,
        maker_rebate: w.maker_rebate,
        product_stakers: w.product_stakers,
        mine_stakers: w.mine_stakers,
    });
    w
}

/// Records an already-routed D-495 50/50 staker split (e.g. from `biz::close`) into `fee_splits`
/// without moving funds a second time.
pub(crate) fn record_staker_split(
    s: &mut State,
    product: FeeProduct,
    product_stakers: Amount,
    mine_stakers: Amount,
) {
    if product_stakers == 0 && mine_stakers == 0 {
        return;
    }
    let mut bucket = s.fee_splits.get(&product).copied().unwrap_or_default();
    bucket.product_stakers_total = add(bucket.product_stakers_total, product_stakers);
    bucket.mine_stakers_total = add(bucket.mine_stakers_total, mine_stakers);
    s.fee_splits.insert(product, bucket);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MINE;

    #[test]
    fn waterfall_conserves_every_wei_with_zero_burn_and_caps_rebate_at_90_pct() {
        let gross = 1_000 * MINE + 17;
        // Attempt 99% rebate and 80% vault share: both must clamp to 50% vault / 90% rebate.
        let w = FeeWaterfall::compute(gross, 8_000, 9_900);
        assert_eq!(
            w.vault_share + w.maker_rebate + w.product_stakers + w.mine_stakers,
            gross
        );
        let net_after_vault = gross - w.vault_share;
        assert!(w.maker_rebate <= part(net_after_vault, MAX_MAKER_REBATE_BPS));
        assert!(w.mine_stakers >= w.product_stakers);
        assert!(w.mine_stakers - w.product_stakers <= 1);
        assert_eq!(FEE_BURN_BPS, 0);
    }

    #[test]
    fn default_genesis_split_routes_vault_then_rebate_then_half_and_half() {
        let gross = 10_000;
        let w = FeeWaterfall::compute(gross, 2_000, 5_000);
        assert_eq!(w.vault_share, 2_000);
        assert_eq!(w.maker_rebate, 4_000); // 50% of 8,000 net fees
        assert_eq!(w.product_stakers, 2_000); // 50% of remaining 4,000
        assert_eq!(w.mine_stakers, 2_000); // 50% of remaining 4,000
    }
}
