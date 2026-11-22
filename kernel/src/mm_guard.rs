//! Rule-bound market-maker rebalancing guard (D-307; `docs/build/TRADE-SPLIT.md` §4).
//!
//! Funded from the 10% market-making and liquidity bucket (`RuleAccount::MarketMaker`, 5M MINE at
//! genesis), the guard monitors SPOT (`EDGE/MINE`, `RAKE/MINE`, `MYTH/MINE`, `PERP/MINE`) and NDF
//! (`MINE/USDC`) passive AMMs against their rolling window anchor prices. When an attacker pushes
//! an AMM price past published deviation thresholds — especially near open PERP liquidation
//! clusters — the guard trades strictly counter-trend without overshooting the anchor, bounded by
//! per-trade caps, per-window budget caps, and cooldowns.
//!
//! Every guard action is logged via [`Effect::MmGuardRebalanced`] and proven in the `kG` leaf.

use crate::effect::{Effect, Refusal};
use crate::forward;
use crate::num::{add, checked_mul_div, part, Amount, BPS};
use crate::params::MINE;
use crate::perp::PerpUnderlier;
use crate::spot;
use crate::state::State;
use crate::store::Map;
use crate::types::{RuleAccount, Side, SpotAsset, SpotSide};

/// A passive AMM venue monitored and defended by the rule-bound MM guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MmVenue {
    /// The passive MINE/USDC NDF AMM (`forward.rs`).
    Ndf,
    /// A delivered drop-token/MINE spot AMM (`spot.rs`).
    Spot(SpotAsset),
}

/// Published parameters of the rule-bound market-maker rebalancing guard (`Params::mm_guard`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmGuardParams {
    /// Whether the guard is enabled on this chain.
    pub enabled: bool,
    /// Rolling guard window length in blocks (default: 600 blocks).
    pub window_blocks: u64,
    /// Minimum price deviation from the window anchor before rebalancing, in bps (default: 150 = 1.5%).
    pub threshold_bps: u32,
    /// Tighter deviation threshold when open PERP liquidation boundaries sit within
    /// `liq_cluster_band_bps` of live price, in bps (default: 75 = 0.75%).
    pub liq_cluster_threshold_bps: u32,
    /// Proximity band around live price that detects an open PERP liquidation cluster, in bps
    /// (default: 200 = 2.0%).
    pub liq_cluster_band_bps: u32,
    /// Hard per-window MINE budget cap across all venues (default: 250,000 MINE).
    pub window_budget_mine: Amount,
    /// Hard per-window MINE budget cap dedicated to the NDF venue (default: 100,000 MINE; `AUD-04`).
    pub ndf_window_budget_mine: Amount,
    /// Hard per-window MINE budget cap dedicated to each SPOT venue (default: 37,500 MINE; `AUD-04`).
    pub spot_window_budget_mine: Amount,
    /// Hard per-action MINE cap (default: 50,000 MINE).
    pub max_trade_mine: Amount,
    /// Minimum blocks between consecutive guard trades on the same venue (default: 10; `AUD-04`).
    pub cooldown_blocks: u64,
    /// Maximum EWMA anchor price step per block in basis points (default: 50 = 0.50%; `AUD-04`).
    pub anchor_step_clamp_bps: u32,
}

impl MmGuardParams {
    /// Settled D-307 + `AUD-04` market-maker guard bounds.
    pub fn settled() -> Self {
        Self {
            enabled: true,
            window_blocks: 600,
            threshold_bps: 150,
            liq_cluster_threshold_bps: 75,
            liq_cluster_band_bps: 200,
            window_budget_mine: 250_000 * MINE,
            ndf_window_budget_mine: 100_000 * MINE,
            spot_window_budget_mine: 37_500 * MINE,
            max_trade_mine: 50_000 * MINE,
            cooldown_blocks: 10,
            anchor_step_clamp_bps: 50,
        }
    }

    /// Disabled guard (used by legacy Ember-only tests).
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::settled()
        }
    }

    /// Static parameter sanity checks for genesis.
    pub fn check(&self) -> Result<(), &'static str> {
        if !self.enabled {
            return Ok(());
        }
        if self.window_blocks == 0
            || self.threshold_bps == 0
            || self.threshold_bps > 10_000
            || self.liq_cluster_threshold_bps == 0
            || self.liq_cluster_threshold_bps > self.threshold_bps
            || self.liq_cluster_band_bps > 10_000
            || self.window_budget_mine == 0
            || self.ndf_window_budget_mine == 0
            || self.spot_window_budget_mine == 0
            || self.max_trade_mine == 0
            || self.max_trade_mine > self.window_budget_mine
            || self.anchor_step_clamp_bps == 0
            || self.anchor_step_clamp_bps > 10_000
        {
            return Err("MM rebalancing guard parameters are out of range");
        }
        Ok(())
    }
}

/// Per-venue anchor and telemetry state kept inside [`MmGuardState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MmVenueState {
    /// Smoothed EWMA anchor price (`AUD-04`; never snaps wholesale at window boundaries).
    pub anchor_price: Amount,
    /// Guard window index in which `anchor_price` was last updated.
    pub anchor_window: u64,
    /// Height of the last EWMA anchor update on this venue; zero if uninitialized.
    pub last_anchor_height: u64,
    /// MINE budget consumed by this venue during the current guard window (`AUD-04`).
    pub window_used: Amount,
    /// Height of the last guard rebalance on this venue; zero if none.
    pub last_rebalance_height: u64,
    /// Total guard rebalances executed on this venue.
    pub actions: u64,
    /// Cumulative MINE notional deployed on this venue.
    pub volume_mine: Amount,
}

/// Proven kernel state of the rule-bound MM rebalancing guard (node leaf `kG`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MmGuardState {
    /// Current guard window index (`height / window_blocks`).
    pub window: u64,
    /// MINE budget consumed across all venues during `window`.
    pub window_used: Amount,
    /// Total guard rebalances executed since genesis.
    pub total_actions: u64,
    /// Cumulative MINE volume rebalanced since genesis.
    pub total_volume_mine: Amount,
    /// Open NDF Buy shares held by the guard (always paired back immediately with Sell shares).
    pub ndf_buy: Amount,
    /// Open NDF Sell shares held by the guard.
    pub ndf_sell: Amount,
    /// Dormant drop tokens held by the guard from counter-trend SPOT rebalances (excluded from
    /// active holder supply and counted in `spot::escrowed_tokens`).
    pub spot_inventory: Map<SpotAsset, Amount>,
    /// Per-venue rolling window anchor and rebalance telemetry.
    pub venues: Map<MmVenue, MmVenueState>,
}

/// Current live price of `venue`, or `None` if the pool is not live/seeded.
pub fn live_price_of(s: &State, venue: MmVenue) -> Option<Amount> {
    match venue {
        MmVenue::Ndf => s.forward_live().then(|| s.forward_price()),
        MmVenue::Spot(asset) => s
            .spot_pools
            .get(&asset)
            .filter(|p| p.active)
            .and_then(spot::spot_price),
    }
}

/// Basis-point deviation `|live - anchor| / anchor * 10_000`, floored.
pub fn deviation_bps(live: Amount, anchor: Amount) -> Amount {
    if anchor == 0 {
        return 0;
    }
    checked_mul_div(live.abs_diff(anchor), BPS, anchor).unwrap_or(Amount::MAX)
}

/// Whether `venue` has at least one active PERP listing whose open positions have a liquidation
/// boundary within `band_bps` of `live_price` (or already breached by `live_price`).
///
/// Uses `O(log N)` ordered range queries on `State::perp_open` (`AUD-04`) instead of scanning
/// every open position across the chain.
pub fn near_perp_liquidation(s: &State, venue: MmVenue, live_price: Amount, band_bps: u32) -> bool {
    let target = match venue {
        MmVenue::Ndf => PerpUnderlier::Ndf,
        MmVenue::Spot(asset) => PerpUnderlier::Spot(asset),
    };
    let band = part(live_price, band_bps);
    let long_lo = live_price.saturating_sub(band);
    let short_hi = live_price.saturating_add(band);
    for (product, mkt) in &s.perp_markets {
        if mkt.source != target || mkt.positions == 0 {
            continue;
        }
        let contract = mkt.live_contract;
        // Long positions (side_bit == 0): breached (`boundary >= live_price`) or within band
        // (`boundary >= live_price - band`).
        let long_start = (*product, contract, 0u8, long_lo, 0u64);
        let long_end = (*product, contract, 0u8, Amount::MAX, u64::MAX);
        if s.perp_open.any_in_range(&long_start, &long_end) {
            return true;
        }
        // Short positions (side_bit == 1): breached (`boundary <= live_price`) or within band
        // (`boundary <= live_price + band`).
        let short_start = (*product, contract, 1u8, 0 as Amount, 0u64);
        let short_end = (*product, contract, 1u8, short_hi, u64::MAX);
        if s.perp_open.any_in_range(&short_start, &short_end) {
            return true;
        }
    }
    false
}

/// Whether any PERP listing currently references `venue`.
fn has_perp_listing(s: &State, venue: MmVenue) -> bool {
    let target = match venue {
        MmVenue::Ndf => PerpUnderlier::Ndf,
        MmVenue::Spot(asset) => PerpUnderlier::Spot(asset),
    };
    s.perp_markets.values().any(|m| m.source == target)
}

/// Rolls the global guard window counter and per-venue window budgets if `height` entered a new window.
fn roll_window(s: &mut State) -> u64 {
    let wlen = s.params.mm_guard.window_blocks.max(1);
    let window = s.height / wlen;
    if s.mm_guard.window != window {
        s.mm_guard.window = window;
        s.mm_guard.window_used = 0;
        s.mm_guard.venues.for_each_mut(|_, vs| {
            vs.window_used = 0;
        });
    }
    window
}

/// Per-venue window budget cap (`AUD-04`), bounded by the global `window_budget_mine`.
pub fn venue_window_budget(p: &MmGuardParams, venue: MmVenue) -> Amount {
    let cap = match venue {
        MmVenue::Ndf => p.ndf_window_budget_mine,
        MmVenue::Spot(_) => p.spot_window_budget_mine,
    };
    cap.min(p.window_budget_mine)
}

/// Smoothly updates `venue`'s EWMA anchor price without ever snapping wholesale at window
/// boundaries (`AUD-04`).
///
/// - On first observation (`anchor_price == 0`), initializes the anchor to `live_price`.
/// - On subsequent blocks (`s.height > vs.last_anchor_height`), steps `anchor_price` toward
///   `live_price` by `min(|live - anchor| / window_blocks, anchor * anchor_step_clamp_bps / 10_000)`.
///   A single-block manipulation right before a window boundary can move the anchor by at most
///   `anchor_step_clamp_bps` (default 50 bps).
fn ensure_anchor(s: &mut State, venue: MmVenue, window: u64, live_price: Amount) -> Amount {
    let p = s.params.mm_guard;
    let mut vs = s.mm_guard.venues.get(&venue).copied().unwrap_or_default();
    if vs.anchor_price == 0 {
        vs.anchor_price = live_price;
        vs.anchor_window = window;
        vs.last_anchor_height = s.height;
        s.mm_guard.venues.insert(venue, vs);
        return vs.anchor_price;
    }
    if s.height > vs.last_anchor_height {
        let diff = live_price.abs_diff(vs.anchor_price);
        let wlen = u128::from(p.window_blocks.max(1));
        let ewma_step = diff / wlen;
        let max_step = checked_mul_div(vs.anchor_price, u128::from(p.anchor_step_clamp_bps), BPS)
            .unwrap_or(0)
            .max(1);
        let step = ewma_step.min(max_step);
        if live_price > vs.anchor_price {
            vs.anchor_price = add(vs.anchor_price, step).min(live_price);
        } else {
            vs.anchor_price = vs.anchor_price.saturating_sub(step).max(live_price);
        }
        vs.anchor_window = window;
        vs.last_anchor_height = s.height;
        s.mm_guard.venues.insert(venue, vs);
    }
    vs.anchor_price
}

/// Binary-searches for the largest NDF `offer <= budget` on `side` that moves price toward
/// `anchor` without crossing past it.
fn size_ndf_offer(s: &State, side: Side, anchor: Amount, budget: Amount) -> Amount {
    let f = &s.forward;
    if budget < s.params.forward.min_trade || f.pool_buy == 0 || f.pool_sell == 0 {
        return 0;
    }
    let fee_bps = s.params.swap_fee_bps;
    let fits = |offer: Amount| -> bool {
        let Some(opening) = forward::open(f.pool_buy, f.pool_sell, f.set, side, offer, fee_bps)
        else {
            return false;
        };
        let next = forward::price_of(f.floor, opening.pool_buy, opening.pool_sell);
        match side {
            // Buying pushes price UP toward anchor; do not overshoot above anchor.
            Side::Buy => next <= anchor,
            // Selling pushes price DOWN toward anchor; do not overshoot below anchor.
            Side::Sell => next >= anchor,
        }
    };
    if fits(budget) {
        return budget;
    }
    let mut lo = s.params.forward.min_trade;
    if !fits(lo) {
        return 0;
    }
    let mut hi = budget;
    for _ in 0..48 {
        if hi - lo <= 1 {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Binary-searches for the largest SPOT `SellMine` input `<= budget` that pushes spot price UP
/// toward `anchor` without overshooting `anchor`.
fn size_spot_buy_mine(pool: &spot::SpotPool, anchor: Amount, budget: Amount) -> Amount {
    if budget == 0 || pool.mine_reserve == 0 || pool.token_reserve == 0 {
        return 0;
    }
    let fits = |mine_in: Amount| -> bool {
        let Some((tok_out, h, l)) = spot::quote_swap(pool, SpotSide::SellMine, mine_in) else {
            return false;
        };
        if tok_out == 0 || tok_out >= pool.token_reserve {
            return false;
        }
        let net_in = mine_in.saturating_sub(add(h, l));
        let next_mine = add(add(pool.mine_reserve, net_in), l);
        let next_tok = pool.token_reserve - tok_out;
        let next_price =
            checked_mul_div(next_mine, crate::params::PRICE_ONE, next_tok).unwrap_or(Amount::MAX);
        next_price <= anchor
    };
    if fits(budget) {
        return budget;
    }
    let mut lo = 1 as Amount;
    if !fits(lo) {
        return 0;
    }
    let mut hi = budget;
    for _ in 0..48 {
        if hi - lo <= 1 {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Binary-searches for the largest SPOT `SellToken` input `<= held_tokens` whose gross MINE output
/// stays within `budget` and whose resulting spot price moves DOWN toward `anchor` without
/// overshooting below `anchor`.
fn size_spot_sell_tokens(
    pool: &spot::SpotPool,
    anchor: Amount,
    held_tokens: Amount,
    budget: Amount,
) -> Amount {
    if held_tokens == 0 || budget == 0 || pool.mine_reserve == 0 || pool.token_reserve == 0 {
        return 0;
    }
    let fits = |tok_in: Amount| -> bool {
        let Some((net_mine, h, l)) = spot::quote_swap(pool, SpotSide::SellToken, tok_in) else {
            return false;
        };
        let gross_mine = add(net_mine, add(h, l));
        if gross_mine == 0 || gross_mine > budget || gross_mine >= pool.mine_reserve {
            return false;
        }
        let next_mine = add(pool.mine_reserve - gross_mine, l);
        let next_tok = add(pool.token_reserve, tok_in);
        let next_price =
            checked_mul_div(next_mine, crate::params::PRICE_ONE, next_tok).unwrap_or(0);
        next_price >= anchor
    };
    if fits(held_tokens) {
        return held_tokens;
    }
    let mut lo = 1 as Amount;
    if !fits(lo) {
        return 0;
    }
    let mut hi = held_tokens;
    for _ in 0..48 {
        if hi - lo <= 1 {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Core rule-bound rebalance execution shared by `clock` and `ChainInput::MmRebalance`.
/// Returns `Ok(true)` if a rebalance trade landed, `Ok(false)` if bounds/thresholds were not met
/// when called silently from `clock`, or `Err(Refusal::MmGuardBound)` on explicit refusal.
fn execute_rebalance(
    s: &mut State,
    venue: MmVenue,
    cap_mine: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let p = s.params.mm_guard;
    if !p.enabled || s.ending.done {
        return Err(Refusal::MmGuardBound);
    }
    let window = roll_window(s);
    let Some(live_price) = live_price_of(s, venue) else {
        return Err(Refusal::MmGuardBound);
    };
    let anchor = ensure_anchor(s, venue, window, live_price);
    let vs = s.mm_guard.venues.get(&venue).copied().unwrap_or_default();
    if vs.last_rebalance_height > 0
        && s.height.saturating_sub(vs.last_rebalance_height) < p.cooldown_blocks
    {
        return Err(Refusal::MmGuardBound);
    }
    let near_liq = near_perp_liquidation(s, venue, live_price, p.liq_cluster_band_bps);
    let eff_threshold = if near_liq {
        p.liq_cluster_threshold_bps
    } else {
        p.threshold_bps
    };
    let dev = deviation_bps(live_price, anchor);
    if dev < eff_threshold as Amount {
        return Err(Refusal::MmGuardBound);
    }
    let window_left = p.window_budget_mine.saturating_sub(s.mm_guard.window_used);
    let venue_cap = venue_window_budget(&p, venue);
    let venue_left = venue_cap.saturating_sub(vs.window_used);
    let budget = p
        .max_trade_mine
        .min(window_left)
        .min(venue_left)
        .min(cap_mine);
    if budget == 0 {
        return Err(Refusal::MmGuardBound);
    }

    let (buy_base, mine_amount, token_amount, price_after) = match venue {
        MmVenue::Ndf => {
            let mm_mine = s.rule_balance(RuleAccount::MarketMaker);
            let max_offer = budget.min(mm_mine);
            let side = if live_price < anchor {
                Side::Buy
            } else {
                Side::Sell
            };
            let offer = size_ndf_offer(s, side, anchor, max_offer);
            if offer == 0 {
                return Err(Refusal::MmGuardBound);
            }
            let (spent_mine, shares) = forward::mm_trade(s, side, offer, fx)?;
            let after = s.forward_price();
            (side == Side::Buy, spent_mine, shares, after)
        }
        MmVenue::Spot(asset) => {
            let pool = s
                .spot_pools
                .get(&asset)
                .copied()
                .ok_or(Refusal::MmGuardBound)?;
            if live_price < anchor {
                // Price dropped below anchor -> spend MINE from MarketMaker to buy drop tokens.
                let mm_mine = s.rule_balance(RuleAccount::MarketMaker);
                let offer = size_spot_buy_mine(&pool, anchor, budget.min(mm_mine));
                if offer == 0 {
                    return Err(Refusal::MmGuardBound);
                }
                let (spent_mine, bought_tok) =
                    spot::mm_rebalance(s, asset, SpotSide::SellMine, offer, fx)?;
                let after = live_price_of(s, venue).unwrap_or(live_price);
                (true, spent_mine, bought_tok, after)
            } else {
                // Price rose above anchor -> sell dormant drop tokens held by MarketMaker for MINE.
                let held = s.mm_guard.spot_inventory.get(&asset).copied().unwrap_or(0);
                let sell_tok = size_spot_sell_tokens(&pool, anchor, held, budget);
                if sell_tok == 0 {
                    return Err(Refusal::MmGuardBound);
                }
                let (got_mine, sold_tok) =
                    spot::mm_rebalance(s, asset, SpotSide::SellToken, sell_tok, fx)?;
                let after = live_price_of(s, venue).unwrap_or(live_price);
                (false, got_mine, sold_tok, after)
            }
        }
    };

    s.mm_guard.window_used = add(s.mm_guard.window_used, mine_amount);
    s.mm_guard.total_actions = s.mm_guard.total_actions.saturating_add(1);
    s.mm_guard.total_volume_mine = add(s.mm_guard.total_volume_mine, mine_amount);
    let mut vs = s.mm_guard.venues.get(&venue).copied().unwrap_or_default();
    vs.window_used = add(vs.window_used, mine_amount);
    vs.last_rebalance_height = s.height;
    vs.actions = vs.actions.saturating_add(1);
    vs.volume_mine = add(vs.volume_mine, mine_amount);
    s.mm_guard.venues.insert(venue, vs);

    fx.push(Effect::MmGuardRebalanced {
        venue,
        buy_base,
        mine_amount,
        token_amount,
        price_before: live_price,
        price_after,
        anchor_price: anchor,
        window_used: s.mm_guard.window_used,
        window_budget: p.window_budget_mine,
        near_liquidation: near_liq,
    });
    Ok(())
}

/// Head-of-block automatic guard defense: runs after `forward::clock`/`end` and BEFORE `perp::clock`.
/// Refreshes window anchors and automatically damps counter-trend manipulation on every venue that
/// currently carries an active PERP listing.
pub(crate) fn clock(s: &mut State, fx: &mut Vec<Effect>) {
    if !s.params.mm_guard.enabled || s.ending.done {
        return;
    }
    let window = roll_window(s);
    // Collect venues that currently have an active PERP listing (deterministic order).
    let mut venues: Vec<MmVenue> = Vec::new();
    if s.params.forward.on() && has_perp_listing(s, MmVenue::Ndf) {
        venues.push(MmVenue::Ndf);
    }
    let spot_assets: Vec<SpotAsset> = s.spot_pools.keys().copied().collect();
    for asset in spot_assets {
        let v = MmVenue::Spot(asset);
        if has_perp_listing(s, v) {
            venues.push(v);
        }
    }
    for venue in venues {
        if let Some(live) = live_price_of(s, venue) {
            let _ = ensure_anchor(s, venue, window, live);
            let _ = execute_rebalance(s, venue, s.params.mm_guard.max_trade_mine, fx);
        }
    }
}

/// Explicit rule-bound rebalance call (`ChainInput::MmRebalance`): enforces the exact same
/// published thresholds, counter-trend direction, cooldown, and per-window budget caps.
pub(crate) fn rebalance(
    s: &mut State,
    venue: MmVenue,
    max_mine: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if max_mine == 0 {
        return Err(Refusal::ZeroAmount);
    }
    execute_rebalance(s, venue, max_mine, fx)
}
