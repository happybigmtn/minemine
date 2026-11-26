//! Shared protocol quoting vault, HIP-2 SPOT ladder, two-sided depth maker rebates, and NDF VWAP
//! guards (`docs/research/grok-23nov/01-liquidity-bootstrap.md`, `18-bridge-launch-playbook.md`).
//!
//! Design guarantees:
//! - **One protocol vault quotes every listed market** using `RuleAccount::Liquidity`, with an
//!   explicit per-market inventory cap (`VaultMarket::max_mine_inventory`, `max_base_inventory`).
//!   A market the vault cannot quote is refused at listing. Realized profit and loss are tracked
//!   explicitly in integer MINE: the vault can lose money.
//! - **HIP-2-style SPOT ladder:** operator-free resting bid/ask rungs on a 0.3% geometric grid
//!   (`px_i = px_{i-1} * 1003 / 1000`), refreshed automatically when a block arrives at least 3
//!   seconds (`HIP2_MIN_REFRESH_MS`) after the last refresh. Bids exist only if quote MINE is
//!   seeded.
//! - **Two-sided depth maker rebates:** scored on resting bid and ask size inside 25 / 50 / 100 bp
//!   bands (weights 16 / 4 / 1, taking `min(bid, ask)` per band so one-sided orders score 0),
//!   weighted 75% depth / 25% maker volume (gated on `depth_score > 0` — zero MINE for pure
//!   volume), capped strictly at 90% of net fees (`fee_split::MAX_MAKER_REBATE_BPS`).
//! - **NDF VWAP guards:** excludes the protocol vault, forward bank, MM guard, and any contracted
//!   maker from daily VWAP prints; drops days below the published daily volume floor; caps open
//!   interest as a fraction of trailing eligible spot volume.

use std::collections::BTreeSet;

use crate::effect::{Effect, Refusal};
use crate::fee_split::{self, FeeProduct, MAX_MAKER_REBATE_BPS, MAX_VAULT_FEE_BPS};
use crate::num::{add, checked_mul_div, cmp_products, mul_div, part, sub, Amount, BPS};
use crate::params::PRICE_ONE;
use crate::state::State;
use crate::types::{AccountId, ProductId, RuleAccount, SpotAsset, SpotSide};
use core::cmp::Ordering;

/// HIP-2 geometric grid numerator (`1.003 = 1003 / 1000`, 0.3% step).
pub const HIP2_GRID_NUM: Amount = 1_003;

/// HIP-2 geometric grid denominator (`1.003 = 1003 / 1000`, 0.3% step).
pub const HIP2_GRID_DEN: Amount = 1_000;

/// Minimum refresh interval for the operator-free HIP-2 SPOT ladder: 3 seconds (3,000 ms).
pub const HIP2_MIN_REFRESH_MS: u64 = 3_000;

/// Maximum ladder levels per side to keep block compute and state bounded.
pub const HIP2_MAX_LEVELS: u8 = 16;

/// Depth-weight share of the maker rebate score: 75% (`7_500` bps), dominating volume (25%).
pub const MAKER_DEPTH_WEIGHT_BPS: u32 = 7_500;

/// Volume-weight share of the maker rebate score: 25% (`2_500` bps), gated on positive depth.
pub const MAKER_VOLUME_WEIGHT_BPS: u32 = 2_500;

/// Minimum interval between depth-scoring samples in milliseconds (60 seconds).
pub const DEFAULT_DEPTH_SAMPLE_MS: u64 = 60_000;

/// Fixed-point precision for normalized maker score shares (`10^18`).
const SCORE_SCALE: Amount = 1_000_000_000_000_000_000;

/// A listed market that the shared protocol quoting vault quotes under a per-market cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum QuotedMarket {
    /// The MINE/USDC non-deliverable forward.
    Ndf,
    /// A drop-token SPOT book (pool + HIP-2 ladder).
    Spot(SpotAsset),
    /// A PERP leveraged listing.
    Perp(ProductId),
    /// An ODDS v1 binary order-book market.
    Odds(u32),
}

/// Global state of the shared protocol quoting vault (`State::quoting_vault`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProtocolVault {
    /// Whether the shared protocol quoting vault and D-495 fee waterfall are active.
    pub enabled: bool,
    /// Capital committed from `RuleAccount::Liquidity` at activation plus voluntary top-ups.
    pub initial_capital: Amount,
    /// Published share of trading fees credited to the vault before the staker split (`<= 5_000`).
    pub vault_fee_bps: u32,
    /// Published share of net fees reserved for two-sided depth maker rebates (`<= 9_000`).
    pub maker_rebate_bps: u32,
    /// Escrowed MINE waiting to be paid to depth-scored makers at epoch close.
    /// Counted in `invariants::total_mine`.
    pub maker_rebate_pool: Amount,
    /// Cumulative MINE fees credited to the vault across all markets.
    pub fees_earned: Amount,
    /// Cumulative realized MINE profit from quoting and settlements.
    pub realized_profit: Amount,
    /// Cumulative realized MINE loss from quoting and settlements (the vault can lose money).
    pub realized_loss: Amount,
    /// Last mining epoch for which maker rebates were distributed.
    pub rebate_epoch: u64,
    /// Cumulative MINE rebates paid to two-sided depth makers.
    pub rebates_paid_total: Amount,
    /// Timestamp (ms) of the last maker two-sided depth sample.
    pub last_sample_ms: u64,
}

impl ProtocolVault {
    /// Signed realized PnL as `(is_negative, magnitude)`.
    #[must_use]
    pub const fn realized_pnl(&self) -> (bool, Amount) {
        if self.realized_profit >= self.realized_loss {
            (false, self.realized_profit - self.realized_loss)
        } else {
            (true, self.realized_loss - self.realized_profit)
        }
    }
}

/// Per-market inventory cap and PnL accounting for one market quoted by the protocol vault.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaultMarket {
    /// Hard ceiling on MINE deployed by the vault into this market (`> 0`).
    pub max_mine_inventory: Amount,
    /// Hard ceiling on base tokens or outcome shares held by the vault in this market.
    pub max_base_inventory: Amount,
    /// MINE currently deployed by the vault in this market (`<= max_mine_inventory`).
    pub deployed_mine: Amount,
    /// Base tokens or outcome shares currently held by the vault (`<= max_base_inventory`).
    pub base_inventory: Amount,
    /// Published minimum quote size required to keep this market listed.
    pub min_quote_mine: Amount,
    /// Cumulative vault fee share earned on this market.
    pub fees_earned: Amount,
    /// Cumulative realized MINE profit on this market.
    pub realized_profit: Amount,
    /// Cumulative realized MINE loss on this market.
    pub realized_loss: Amount,
    /// Whether this market is actively quoted.
    pub active: bool,
}

/// One resting rung on a HIP-2 SPOT ladder (`px_i = px_{i-1} * 1.003`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LadderRung {
    /// Limit price in MINE per token at `PRICE_ONE` scale.
    pub price: Amount,
    /// Remaining base tokens offered (for asks) or demanded (for bids).
    pub size_base: Amount,
    /// Remaining MINE escrowed on this rung (nonzero for bids; zero for asks).
    pub escrow_mine: Amount,
}

/// Operator-free HIP-2-style SPOT ladder on a 0.3% geometric grid (`State::spot_ladders`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpotLadder {
    /// Reference mid price in MINE per token at `PRICE_ONE` scale.
    pub anchor_price: Amount,
    /// Target base token size per rung.
    pub order_size_base: Amount,
    /// Number of rungs per side (`1..=HIP2_MAX_LEVELS`).
    pub levels_per_side: u8,
    /// Minimum refresh interval in milliseconds (`>= HIP2_MIN_REFRESH_MS`).
    pub refresh_ms: u64,
    /// Block timestamp (ms) of the last grid rebuild.
    pub last_refresh_ms: u64,
    /// Total MINE escrowed by the protocol vault backing resting bids.
    /// Bids exist ONLY when `bid_mine_escrow > 0` (HIP-2).
    pub bid_mine_escrow: Amount,
    /// Total dormant base tokens escrowed backing resting asks.
    pub ask_token_escrow: Amount,
    /// Taker fee in basis points on ladder trades (`<= spot::MAX_FEE_BPS`).
    pub fee_bps: u32,
    /// Active resting bid rungs, strictly descending on the 0.3% grid.
    pub bids: Vec<LadderRung>,
    /// Active resting ask rungs, strictly ascending on the 0.3% grid.
    pub asks: Vec<LadderRung>,
    /// Whether the ladder is active.
    pub active: bool,
}

/// A resting two-sided quote posted by an external maker on a SPOT market (`State::spot_quotes`).
///
/// Escrows ordinary MINE (`bid_mine`) on the bid side and dormant base tokens (`ask_tokens`) on
/// the ask side. Enables both two-sided depth scoring for maker rebates and non-vault eligible
/// SPOT prints for NDF VWAP settlement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MakerQuote {
    /// Escrowed ordinary MINE backing the resting bid.
    pub bid_mine: Amount,
    /// Bid limit price in MINE per token at `PRICE_ONE` scale.
    pub bid_price: Amount,
    /// Escrowed dormant base tokens backing the resting ask.
    pub ask_tokens: Amount,
    /// Ask limit price in MINE per token at `PRICE_ONE` scale (`ask_price > bid_price` when both live).
    pub ask_price: Amount,
    /// Block height when the quote was placed or updated.
    pub placed_height: u64,
}

/// Accumulated maker rebate score within the current epoch (`State::maker_scores`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MakerScore {
    /// Sum of sampled two-sided depth scores (`16*min(B25,A25) + 4*min(B50,A50) + min(B100,A100)`).
    pub depth_score_sum: u128,
    /// Number of depth samples recorded this epoch.
    pub samples: u32,
    /// Maker filled notional volume in MINE this epoch (only eligible when `depth_score_sum > 0`).
    pub maker_volume: Amount,
}

/// NDF VWAP integrity and open-interest guard (`State::ndf_guard`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NdfVwapGuard {
    /// When `true`, NDF daily VWAP closes strictly from eligible SPOT prints (vault and contracted
    /// makers excluded) and drops any day below `daily_volume_floor_mine`.
    pub use_spot_vwap: bool,
    /// Published daily eligible MINE volume floor. Days below this floor do not enter `f.prices`.
    pub daily_volume_floor_mine: Amount,
    /// Open-interest cap as basis points of trailing eligible spot volume (`0` disables).
    pub oi_cap_bps: u32,
    /// Rolling window length (days) for trailing eligible spot volume (`default 30`).
    pub trailing_window_days: u32,
    /// Accumulated eligible SPOT notional (`units`) in the current forward day.
    pub day_eligible_units: Amount,
    /// Accumulated eligible SPOT MINE volume in the current forward day.
    pub day_eligible_mine: Amount,
    /// Accumulated excluded SPOT MINE volume (vault + contracted makers) in the current forward day.
    pub day_excluded_mine: Amount,
    /// Closed days' eligible MINE volumes, oldest first, capped at `trailing_window_days`.
    pub trailing_daily_volumes: Vec<Amount>,
    /// Total count of days dropped for falling under `daily_volume_floor_mine`.
    pub dropped_days: u64,
    /// Contracted market-maker accounts explicitly excluded from NDF VWAP prints.
    pub contracted_makers: BTreeSet<AccountId>,
}

impl NdfVwapGuard {
    /// Sum of trailing closed-day eligible spot volumes plus today's eligible volume.
    #[must_use]
    pub fn trailing_eligible_volume(&self) -> Amount {
        self.trailing_daily_volumes
            .iter()
            .copied()
            .fold(self.day_eligible_mine, add)
    }

    /// Returns `true` if `account` is a published contracted maker excluded from NDF VWAP.
    #[must_use]
    pub fn is_contracted(&self, account: &AccountId) -> bool {
        self.contracted_makers.contains(account)
    }
}

fn ceil_mul_div(a: Amount, b: Amount, d: Amount) -> Option<Amount> {
    let floor = checked_mul_div(a, b, d)?;
    if cmp_products(floor, d, a, b) == Ordering::Less {
        floor.checked_add(1)
    } else {
        Some(floor)
    }
}

/// Computes `anchor * 1.003^step` (asks) or `anchor / 1.003^step` (bids) in exact integer math.
#[must_use]
pub fn hip2_grid_price(anchor: Amount, step: u8, is_ask: bool) -> Option<Amount> {
    if anchor == 0 || step == 0 {
        return None;
    }
    let mut px = anchor;
    for _ in 0..step {
        px = if is_ask {
            ceil_mul_div(px, HIP2_GRID_NUM, HIP2_GRID_DEN)?
        } else {
            checked_mul_div(px, HIP2_GRID_DEN, HIP2_GRID_NUM)?
        };
        if px == 0 {
            return None;
        }
    }
    Some(px)
}

/// Rebuilds `ladder.bids` and `ladder.asks` on the exact 0.3% geometric grid around `mid`.
///
/// Follows Hyperliquid HIP-2: bids exist ONLY when `bid_mine_escrow > 0` and asks exist ONLY when
/// `ask_token_escrow > 0`. The sum of `r.escrow_mine` across `bids` never exceeds `bid_mine_escrow`,
/// and the sum of `r.size_base` across `asks` never exceeds `ask_token_escrow`.
pub fn rebuild_grid(ladder: &mut SpotLadder, mid: Amount) {
    ladder.bids.clear();
    ladder.asks.clear();
    if !ladder.active || mid == 0 || ladder.order_size_base == 0 || ladder.levels_per_side == 0 {
        return;
    }
    ladder.anchor_price = mid;

    // Bids: only funded if quote MINE is seeded.
    let mut mine_left = ladder.bid_mine_escrow;
    for step in 1..=ladder.levels_per_side {
        if mine_left == 0 {
            break;
        }
        let Some(price) = hip2_grid_price(mid, step, false) else {
            break;
        };
        let Some(full_mine) = ceil_mul_div(ladder.order_size_base, price, PRICE_ONE) else {
            break;
        };
        if full_mine == 0 {
            break;
        }
        let (escrow_mine, size_base) = if mine_left >= full_mine {
            (full_mine, ladder.order_size_base)
        } else {
            let partial_base = checked_mul_div(mine_left, PRICE_ONE, price).unwrap_or(0);
            if partial_base == 0 {
                break;
            }
            (mine_left, partial_base)
        };
        mine_left = sub(mine_left, escrow_mine);
        ladder.bids.push(LadderRung {
            price,
            size_base,
            escrow_mine,
        });
    }

    // Asks: only funded if base tokens are escrowed.
    let mut tok_left = ladder.ask_token_escrow;
    for step in 1..=ladder.levels_per_side {
        if tok_left == 0 {
            break;
        }
        let Some(price) = hip2_grid_price(mid, step, true) else {
            break;
        };
        let size_base = tok_left.min(ladder.order_size_base);
        if size_base == 0 {
            break;
        }
        tok_left = sub(tok_left, size_base);
        ladder.asks.push(LadderRung {
            price,
            size_base,
            escrow_mine: 0,
        });
    }
}

/// Activates or updates the shared protocol quoting vault (`ChainInput::VaultConfigure`).
pub(crate) fn configure_vault(
    s: &mut State,
    vault_fee_bps: u32,
    maker_rebate_bps: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if vault_fee_bps > MAX_VAULT_FEE_BPS || maker_rebate_bps > MAX_MAKER_REBATE_BPS {
        return Err(Refusal::BadParam);
    }
    if !s.quoting_vault.enabled {
        s.quoting_vault.initial_capital = add(
            s.quoting_vault.initial_capital,
            s.rule_balance(RuleAccount::Liquidity),
        );
        s.quoting_vault.rebate_epoch = s.epoch;
        s.quoting_vault.last_sample_ms = s.time_ms;
    }
    s.quoting_vault.enabled = true;
    s.quoting_vault.vault_fee_bps = vault_fee_bps;
    s.quoting_vault.maker_rebate_bps = maker_rebate_bps;
    fx.push(Effect::VaultConfigured {
        vault_fee_bps,
        maker_rebate_bps,
        initial_capital: s.quoting_vault.initial_capital,
    });
    Ok(())
}

/// Registers or updates a listed market's per-market vault inventory caps
/// (`ChainInput::VaultRegisterMarket`).
///
/// Listing gate: refuses (`Refusal::VaultCap`) if the vault is disabled, `max_mine_inventory == 0`,
/// or `RuleAccount::Liquidity` cannot cover `min_quote_mine` — a market the vault cannot quote is
/// never listed.
pub(crate) fn register_market(
    s: &mut State,
    market: QuotedMarket,
    max_mine_inventory: Amount,
    max_base_inventory: Amount,
    min_quote_mine: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.quoting_vault.enabled || max_mine_inventory == 0 || min_quote_mine > max_mine_inventory {
        return Err(Refusal::VaultCap);
    }
    let existing = s.vault_markets.get(&market).copied().unwrap_or_default();
    if existing.deployed_mine > max_mine_inventory || existing.base_inventory > max_base_inventory {
        return Err(Refusal::VaultCap);
    }
    let available = add(s.rule_balance(RuleAccount::Liquidity), existing.deployed_mine);
    if available < min_quote_mine {
        return Err(Refusal::VaultCap);
    }
    let updated = VaultMarket {
        max_mine_inventory,
        max_base_inventory,
        min_quote_mine,
        active: true,
        ..existing
    };
    s.vault_markets.insert(market, updated);
    fx.push(Effect::VaultMarketRegistered {
        market,
        max_mine_inventory,
        max_base_inventory,
        min_quote_mine,
    });
    Ok(())
}

/// Checks inventory cap and liquidity balance against `vm` and `vault`.
pub(crate) fn check_market_deploy(
    vault: &ProtocolVault,
    vm: Option<&VaultMarket>,
    liquidity_balance: Amount,
    need_mine: Amount,
) -> Result<(), Refusal> {
    if !vault.enabled {
        return Err(Refusal::VaultCap);
    }
    let vm = vm.ok_or(Refusal::VaultCap)?;
    if !vm.active {
        return Err(Refusal::VaultCap);
    }
    let after = vm
        .deployed_mine
        .checked_add(need_mine)
        .ok_or(Refusal::VaultCap)?;
    if after > vm.max_mine_inventory || liquidity_balance < need_mine {
        return Err(Refusal::VaultCap);
    }
    Ok(())
}

/// Deploys `need_mine` from `liquidity_balance` into `vm` after checking `vault` caps.
pub(crate) fn deploy_market_mine(
    vault: &ProtocolVault,
    vm: &mut VaultMarket,
    liquidity_balance: &mut Amount,
    need_mine: Amount,
) -> Result<(), Refusal> {
    check_market_deploy(vault, Some(vm), *liquidity_balance, need_mine)?;
    if need_mine == 0 {
        return Ok(());
    }
    *liquidity_balance = sub(*liquidity_balance, need_mine);
    vm.deployed_mine = add(vm.deployed_mine, need_mine);
    Ok(())
}

/// Applies `returned_mine` back into `liquidity_balance` and settles `vm`/`vault` realized PnL.
pub(crate) fn apply_market_return(
    vault: &mut ProtocolVault,
    vm: Option<&mut VaultMarket>,
    liquidity_balance: &mut Amount,
    deployed_cost: Amount,
    returned_mine: Amount,
) {
    if returned_mine > 0 {
        *liquidity_balance = add(*liquidity_balance, returned_mine);
    }
    if let Some(vm) = vm {
        vm.deployed_mine = vm.deployed_mine.saturating_sub(deployed_cost);
        if returned_mine >= deployed_cost {
            let profit = returned_mine - deployed_cost;
            vm.realized_profit = add(vm.realized_profit, profit);
            vault.realized_profit = add(vault.realized_profit, profit);
        } else {
            let loss = deployed_cost - returned_mine;
            vm.realized_loss = add(vm.realized_loss, loss);
            vault.realized_loss = add(vault.realized_loss, loss);
        }
    }
}

/// Checks whether the protocol vault can quote `market` with an additional `need_mine` deployment.
pub(crate) fn ensure_can_deploy(
    s: &State,
    market: QuotedMarket,
    need_mine: Amount,
) -> Result<(), Refusal> {
    check_market_deploy(
        &s.quoting_vault,
        s.vault_markets.get(&market),
        s.rule_balance(RuleAccount::Liquidity),
        need_mine,
    )
}

/// Deploys `amount` MINE from `RuleAccount::Liquidity` into `market` under its inventory cap.
pub(crate) fn deploy_mine(
    s: &mut State,
    market: QuotedMarket,
    amount: Amount,
) -> Result<(), Refusal> {
    let mut liquidity = s.rule_balance(RuleAccount::Liquidity);
    let vault = s.quoting_vault;
    let vm = s.vault_markets.get_mut(&market).ok_or(Refusal::VaultCap)?;
    deploy_market_mine(&vault, vm, &mut liquidity, amount)?;
    s.rule[RuleAccount::Liquidity.index()] = liquidity;
    Ok(())
}

/// Returns `returned_mine` from `market` to `RuleAccount::Liquidity`, settling `deployed_delta`
/// of deployed cost basis and recording exact realized profit or loss (the vault can lose money).
pub(crate) fn settle_market_return(
    s: &mut State,
    market: QuotedMarket,
    deployed_cost: Amount,
    returned_mine: Amount,
) {
    let mut liquidity = s.rule_balance(RuleAccount::Liquidity);
    apply_market_return(
        &mut s.quoting_vault,
        s.vault_markets.get_mut(&market),
        &mut liquidity,
        deployed_cost,
        returned_mine,
    );
    s.rule[RuleAccount::Liquidity.index()] = liquidity;
}

/// Voluntary external top-up of ordinary MINE into the shared protocol quoting vault
/// (`TxBody::VaultFund`).
pub(crate) fn fund_vault(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.quoting_vault.enabled {
        return Err(Refusal::VaultCap);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    s.debit(who, amount)?;
    s.rule_add(RuleAccount::Liquidity, amount);
    s.quoting_vault.initial_capital = add(s.quoting_vault.initial_capital, amount);
    fx.push(Effect::VaultFunded {
        account: who,
        amount,
    });
    Ok(())
}

/// Marks or unmarks a contracted market maker excluded from NDF VWAP
/// (`ChainInput::VaultSetContractedMaker`).
pub(crate) fn set_contracted_maker(
    s: &mut State,
    account: AccountId,
    contracted: bool,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if contracted {
        s.ndf_guard.contracted_makers.insert(account);
    } else {
        s.ndf_guard.contracted_makers.remove(&account);
    }
    fx.push(Effect::ContractedMakerSet {
        account,
        contracted,
    });
    Ok(())
}

/// Configures the NDF VWAP settlement and open-interest guard (`ChainInput::NdfConfigureGuard`).
pub(crate) fn configure_ndf_guard(
    s: &mut State,
    use_spot_vwap: bool,
    daily_volume_floor_mine: Amount,
    oi_cap_bps: u32,
    trailing_window_days: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if oi_cap_bps > 100_000 || trailing_window_days == 0 || trailing_window_days > 365 {
        return Err(Refusal::BadParam);
    }
    s.ndf_guard.use_spot_vwap = use_spot_vwap;
    s.ndf_guard.daily_volume_floor_mine = daily_volume_floor_mine;
    s.ndf_guard.oi_cap_bps = oi_cap_bps;
    s.ndf_guard.trailing_window_days = trailing_window_days;
    while s.ndf_guard.trailing_daily_volumes.len() > trailing_window_days as usize {
        s.ndf_guard.trailing_daily_volumes.remove(0);
    }
    fx.push(Effect::NdfGuardConfigured {
        use_spot_vwap,
        daily_volume_floor_mine,
        oi_cap_bps,
        trailing_window_days,
    });
    Ok(())
}

/// Records one SPOT execution print for NDF VWAP settlement.
///
/// Unconditionally excludes any print where `buyer` or `seller` is `None` (protocol vault,
/// forward bank, MM guard) or belongs to `ndf_guard.contracted_makers`.
pub(crate) fn record_spot_print(
    s: &mut State,
    buyer: Option<AccountId>,
    seller: Option<AccountId>,
    price_1e12: Amount,
    mine_volume: Amount,
) {
    if mine_volume == 0 || price_1e12 == 0 {
        return;
    }
    let excluded = match (buyer, seller) {
        (Some(b), Some(sel)) => {
            s.ndf_guard.is_contracted(&b)
                || s.ndf_guard.is_contracted(&sel)
                || s.is_service_key(&b)
                || s.is_service_key(&sel)
        }
        _ => true,
    };
    if excluded {
        s.ndf_guard.day_excluded_mine = add(s.ndf_guard.day_excluded_mine, mine_volume);
        return;
    }
    // Convert `(price_1e12, mine_volume)` into `(units, mine)` matching `forward::day_price`:
    // `day_price(units, mine) = units * forward::SCALE / mine == price_1e12`.
    let clamped_price = price_1e12.min(crate::forward::PRICE_MOST);
    if let Some(units) = checked_mul_div(mine_volume, clamped_price, crate::forward::SCALE) {
        if units > 0 {
            s.ndf_guard.day_eligible_units = add(s.ndf_guard.day_eligible_units, units);
            s.ndf_guard.day_eligible_mine = add(s.ndf_guard.day_eligible_mine, mine_volume);
        }
    }
}

/// Configures and seeds a HIP-2-style SPOT ladder on `asset` (`ChainInput::SpotConfigureLadder`).
///
/// Requires `QuotedMarket::Spot(asset)` to be registered in `vault_markets`. Debits `seed_mine`
/// from `RuleAccount::Liquidity` under the per-market inventory cap.
#[allow(clippy::too_many_arguments)]
pub(crate) fn configure_spot_ladder(
    s: &mut State,
    asset: SpotAsset,
    anchor_price: Amount,
    order_size_base: Amount,
    levels_per_side: u8,
    refresh_ms: u64,
    fee_bps: u32,
    seed_mine: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if anchor_price == 0
        || order_size_base == 0
        || levels_per_side == 0
        || levels_per_side > HIP2_MAX_LEVELS
        || refresh_ms < HIP2_MIN_REFRESH_MS
        || fee_bps > crate::spot::MAX_FEE_BPS
    {
        return Err(Refusal::BadParam);
    }
    let market = QuotedMarket::Spot(asset);
    deploy_mine(s, market, seed_mine)?;
    let mut ladder = s.spot_ladders.get(&asset).cloned().unwrap_or_default();
    ladder.anchor_price = anchor_price;
    ladder.order_size_base = order_size_base;
    ladder.levels_per_side = levels_per_side;
    ladder.refresh_ms = refresh_ms;
    ladder.fee_bps = fee_bps;
    ladder.bid_mine_escrow = add(ladder.bid_mine_escrow, seed_mine);
    ladder.active = true;
    ladder.last_refresh_ms = s.time_ms;
    let mid = s
        .spot_pools
        .get(&asset)
        .and_then(crate::spot::spot_price)
        .unwrap_or(anchor_price);
    rebuild_grid(&mut ladder, mid);
    let bid_levels = ladder.bids.len() as u8;
    let ask_levels = ladder.asks.len() as u8;
    s.spot_ladders.insert(asset, ladder);
    fx.push(Effect::SpotLadderRefreshed {
        asset,
        anchor_price: mid,
        bid_levels,
        ask_levels,
    });
    Ok(())
}

/// Executes an immediate trade against the protocol's HIP-2 SPOT ladder (`TxBody::SpotLadderTrade`).
///
/// - `SpotSide::SellMine`: trader spends `amount` MINE (gross, including fee) to buy base tokens
///   from resting ask rungs on the 0.3% grid.
/// - `SpotSide::SellToken`: trader sells `amount` eligible drop tokens into resting bid rungs on
///   the 0.3% grid and receives net MINE after fee.
///
/// Because the counterparty is the protocol vault, ladder fills are recorded as **excluded** from
/// NDF VWAP. Fees route through the D-495 zero-burn waterfall (`fee_split::route_fee`).
pub(crate) fn trade_spot_ladder(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    side: SpotSide,
    amount: Amount,
    min_out: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if amount == 0 || min_out == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let Some(mut ladder) = s.spot_ladders.get(&asset).cloned() else {
        return Err(Refusal::PoolNotActive);
    };
    if !ladder.active {
        return Err(Refusal::PoolNotActive);
    }
    let market = QuotedMarket::Spot(asset);
    let vm = s.vault_markets.get(&market).copied().ok_or(Refusal::VaultCap)?;

    match side {
        SpotSide::SellMine => {
            if ladder.asks.is_empty() {
                return Err(Refusal::SpotSlippage);
            }
            let fee = part(amount, ladder.fee_bps);
            let mut mine_budget = sub(amount, fee);
            let mut tokens_bought: Amount = 0;
            let mut mine_spent_net: Amount = 0;
            for rung in &mut ladder.asks {
                if mine_budget == 0 {
                    break;
                }
                if rung.size_base == 0 {
                    continue;
                }
                let max_base_affordable =
                    checked_mul_div(mine_budget, PRICE_ONE, rung.price).unwrap_or(0);
                let fill_base = rung.size_base.min(max_base_affordable);
                if fill_base == 0 {
                    break;
                }
                let Some(fill_mine) = ceil_mul_div(fill_base, rung.price, PRICE_ONE) else {
                    break;
                };
                if fill_mine > mine_budget {
                    break;
                }
                rung.size_base = sub(rung.size_base, fill_base);
                mine_budget = sub(mine_budget, fill_mine);
                mine_spent_net = add(mine_spent_net, fill_mine);
                tokens_bought = add(tokens_bought, fill_base);
            }
            if tokens_bought < min_out || tokens_bought == 0 || mine_spent_net == 0 {
                return Err(Refusal::SpotSlippage);
            }
            // Enforce per-market MINE inventory cap on the ladder's bid escrow growth.
            let new_bid_escrow = add(ladder.bid_mine_escrow, mine_spent_net);
            if new_bid_escrow > vm.max_mine_inventory {
                return Err(Refusal::VaultCap);
            }
            let actual_fee = part(add(mine_spent_net, fee), ladder.fee_bps).min(fee);
            let total_debit = add(mine_spent_net, actual_fee);
            s.debit(who, total_debit)?;
            ladder.ask_token_escrow = sub(ladder.ask_token_escrow, tokens_bought);
            ladder.bid_mine_escrow = new_bid_escrow;
            ladder.asks.retain(|r| r.size_base > 0);
            s.spot_ladders.insert(asset, ladder);
            if let Some(vm_mut) = s.vault_markets.get_mut(&market) {
                vm_mut.deployed_mine = new_bid_escrow;
                vm_mut.base_inventory = vm_mut.base_inventory.saturating_sub(tokens_bought);
            }
            crate::spot::unlock_token_pub(s, asset, who, tokens_bought);
            fee_split::route_fee(
                s,
                FeeProduct::Spot(asset),
                Some(market),
                actual_fee,
                true,
                fx,
            );
            // Vault counterparty: explicitly excluded from NDF VWAP.
            if let Some(px) = checked_mul_div(mine_spent_net, 1_000_000_000_000, tokens_bought) {
                record_spot_print(s, Some(who), None, px, mine_spent_net);
            }
            fx.push(Effect::SpotLadderTraded {
                asset,
                account: who,
                side,
                mine_amount: mine_spent_net,
                token_amount: tokens_bought,
                fee: actual_fee,
            });
            Ok(())
        }
        SpotSide::SellToken => {
            if ladder.bids.is_empty() {
                return Err(Refusal::SpotSlippage);
            }
            let mut tok_remaining = amount;
            let mut gross_mine_out: Amount = 0;
            let mut tokens_sold: Amount = 0;
            for rung in &mut ladder.bids {
                if tok_remaining == 0 {
                    break;
                }
                if rung.size_base == 0 || rung.escrow_mine == 0 {
                    continue;
                }
                let fill_base = rung.size_base.min(tok_remaining);
                let fill_mine = checked_mul_div(fill_base, rung.price, PRICE_ONE)
                    .unwrap_or(0)
                    .min(rung.escrow_mine);
                if fill_mine == 0 {
                    break;
                }
                rung.size_base = sub(rung.size_base, fill_base);
                rung.escrow_mine = sub(rung.escrow_mine, fill_mine);
                tok_remaining = sub(tok_remaining, fill_base);
                tokens_sold = add(tokens_sold, fill_base);
                gross_mine_out = add(gross_mine_out, fill_mine);
            }
            let fee = part(gross_mine_out, ladder.fee_bps);
            let net_mine_out = sub(gross_mine_out, fee);
            if net_mine_out < min_out || tokens_sold == 0 || net_mine_out == 0 {
                return Err(Refusal::SpotSlippage);
            }
            let new_ask_escrow = add(ladder.ask_token_escrow, tokens_sold);
            if vm.max_base_inventory > 0 && new_ask_escrow > vm.max_base_inventory {
                return Err(Refusal::VaultCap);
            }
            crate::spot::lock_token_pub(s, asset, who, tokens_sold)?;
            ladder.bid_mine_escrow = sub(ladder.bid_mine_escrow, gross_mine_out);
            ladder.ask_token_escrow = new_ask_escrow;
            ladder.bids.retain(|r| r.size_base > 0 && r.escrow_mine > 0);
            let bid_escrow_after = ladder.bid_mine_escrow;
            s.spot_ladders.insert(asset, ladder);
            if let Some(vm_mut) = s.vault_markets.get_mut(&market) {
                vm_mut.deployed_mine = bid_escrow_after;
                vm_mut.base_inventory = new_ask_escrow;
            }
            s.credit(who, net_mine_out);
            fee_split::route_fee(s, FeeProduct::Spot(asset), Some(market), fee, true, fx);
            if let Some(px) = checked_mul_div(gross_mine_out, 1_000_000_000_000, tokens_sold) {
                record_spot_print(s, None, Some(who), px, gross_mine_out);
            }
            fx.push(Effect::SpotLadderTraded {
                asset,
                account: who,
                side,
                mine_amount: net_mine_out,
                token_amount: tokens_sold,
                fee,
            });
            Ok(())
        }
    }
}

/// Posts or replaces an external maker's resting two-sided quote on `asset`
/// (`TxBody::SpotSetQuote`). Escrows ordinary MINE for the bid and dormant tokens for the ask.
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_maker_quote(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    bid_mine: Amount,
    bid_price: Amount,
    ask_tokens: Amount,
    ask_price: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if !s.spot_pools.contains_key(&asset) && !s.spot_ladders.contains_key(&asset) {
        return Err(Refusal::PoolNotActive);
    }
    if (bid_mine == 0 && ask_tokens == 0)
        || (bid_mine > 0 && bid_price == 0)
        || (ask_tokens > 0 && ask_price == 0)
        || (bid_mine > 0 && ask_tokens > 0 && bid_price >= ask_price)
    {
        return Err(Refusal::BadParam);
    }
    // Refund any previous quote first so the replacement is atomic.
    if let Some(old) = s.spot_quotes.remove(&(asset, who)) {
        if old.bid_mine > 0 {
            s.credit(who, old.bid_mine);
        }
        if old.ask_tokens > 0 {
            crate::spot::unlock_token_pub(s, asset, who, old.ask_tokens);
        }
    }
    if bid_mine > 0 {
        s.debit(who, bid_mine)?;
    }
    if ask_tokens > 0 {
        if let Err(err) = crate::spot::lock_token_pub(s, asset, who, ask_tokens) {
            if bid_mine > 0 {
                s.credit(who, bid_mine);
            }
            return Err(err);
        }
    }
    s.spot_quotes.insert(
        (asset, who),
        MakerQuote {
            bid_mine,
            bid_price,
            ask_tokens,
            ask_price,
            placed_height: s.height,
        },
    );
    fx.push(Effect::SpotQuoteUpdated {
        asset,
        maker: who,
        bid_mine,
        bid_price,
        ask_tokens,
        ask_price,
    });
    Ok(())
}

/// Cancels an external maker's resting SPOT quote and returns all escrowed assets
/// (`TxBody::SpotCancelQuote`).
pub(crate) fn cancel_maker_quote(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let old = s
        .spot_quotes
        .remove(&(asset, who))
        .ok_or(Refusal::WaitingState)?;
    if old.bid_mine > 0 {
        s.credit(who, old.bid_mine);
    }
    if old.ask_tokens > 0 {
        crate::spot::unlock_token_pub(s, asset, who, old.ask_tokens);
    }
    fx.push(Effect::SpotQuoteUpdated {
        asset,
        maker: who,
        bid_mine: 0,
        bid_price: 0,
        ask_tokens: 0,
        ask_price: 0,
    });
    Ok(())
}

/// Crosses an external maker's resting SPOT quote (`TxBody::SpotTakeQuote`).
///
/// Produces an **eligible SPOT print** for NDF VWAP whenever neither `who` nor `maker` is a
/// contracted maker (vault is never a `spot_quotes` maker). Records maker fill volume for depth
/// rebates and routes taker fees through the D-495 zero-burn waterfall.
#[allow(clippy::too_many_arguments)]
pub(crate) fn take_maker_quote(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    maker: AccountId,
    side: SpotSide,
    amount: Amount,
    min_out: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if amount == 0 || min_out == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if who == maker || s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let mut quote = s
        .spot_quotes
        .get(&(asset, maker))
        .copied()
        .ok_or(Refusal::WaitingState)?;
    let fee_bps = s
        .spot_ladders
        .get(&asset)
        .map(|l| l.fee_bps)
        .or_else(|| s.spot_pools.get(&asset).map(|p| p.fee_bps))
        .unwrap_or(25);
    let market = QuotedMarket::Spot(asset);

    match side {
        SpotSide::SellMine => {
            if quote.ask_tokens == 0 || quote.ask_price == 0 {
                return Err(Refusal::WaitingState);
            }
            let fee = part(amount, fee_bps);
            let net_mine = sub(amount, fee);
            let tok_out = checked_mul_div(net_mine, PRICE_ONE, quote.ask_price)
                .unwrap_or(0)
                .min(quote.ask_tokens);
            if tok_out < min_out || tok_out == 0 {
                return Err(Refusal::SpotSlippage);
            }
            let Some(used_mine) = ceil_mul_div(tok_out, quote.ask_price, PRICE_ONE) else {
                return Err(Refusal::SpotSlippage);
            };
            let actual_fee = part(add(used_mine, fee), fee_bps).min(fee);
            let total_debit = add(used_mine, actual_fee);
            if total_debit > amount {
                return Err(Refusal::SpotSlippage);
            }
            s.debit(who, total_debit)?;
            quote.ask_tokens = sub(quote.ask_tokens, tok_out);
            if quote.bid_mine == 0 && quote.ask_tokens == 0 {
                s.spot_quotes.remove(&(asset, maker));
            } else {
                s.spot_quotes.insert((asset, maker), quote);
            }
            s.credit(maker, used_mine);
            crate::spot::unlock_token_pub(s, asset, who, tok_out);
            record_maker_fill(s, maker, used_mine);
            fee_split::route_fee(
                s,
                FeeProduct::Spot(asset),
                Some(market),
                actual_fee,
                true,
                fx,
            );
            // Convert `PRICE_ONE` (10^18) quote price to 10^12 VWAP price scale.
            let price_1e12 = quote.ask_price / 1_000_000;
            record_spot_print(s, Some(who), Some(maker), price_1e12.max(1), used_mine);
            fx.push(Effect::SpotQuoteFilled {
                asset,
                taker: who,
                maker,
                side,
                mine_amount: used_mine,
                token_amount: tok_out,
                fee: actual_fee,
            });
            Ok(())
        }
        SpotSide::SellToken => {
            if quote.bid_mine == 0 || quote.bid_price == 0 {
                return Err(Refusal::WaitingState);
            }
            let gross_mine = checked_mul_div(amount, quote.bid_price, PRICE_ONE)
                .unwrap_or(0)
                .min(quote.bid_mine);
            let fee = part(gross_mine, fee_bps);
            let net_mine = sub(gross_mine, fee);
            if net_mine < min_out || gross_mine == 0 || net_mine == 0 {
                return Err(Refusal::SpotSlippage);
            }
            crate::spot::lock_token_pub(s, asset, who, amount)?;
            quote.bid_mine = sub(quote.bid_mine, gross_mine);
            if quote.bid_mine == 0 && quote.ask_tokens == 0 {
                s.spot_quotes.remove(&(asset, maker));
            } else {
                s.spot_quotes.insert((asset, maker), quote);
            }
            crate::spot::unlock_token_pub(s, asset, maker, amount);
            s.credit(who, net_mine);
            record_maker_fill(s, maker, gross_mine);
            fee_split::route_fee(s, FeeProduct::Spot(asset), Some(market), fee, true, fx);
            let price_1e12 = quote.bid_price / 1_000_000;
            record_spot_print(s, Some(maker), Some(who), price_1e12.max(1), gross_mine);
            fx.push(Effect::SpotQuoteFilled {
                asset,
                taker: who,
                maker,
                side,
                mine_amount: net_mine,
                token_amount: amount,
                fee,
            });
            Ok(())
        }
    }
}

/// Records filled maker notional volume in MINE for the current epoch.
pub(crate) fn record_maker_fill(s: &mut State, maker: AccountId, mine_notional: Amount) {
    if !s.quoting_vault.enabled || mine_notional == 0 {
        return;
    }
    let mut score = s.maker_scores.get(&maker).copied().unwrap_or_default();
    score.maker_volume = add(score.maker_volume, mine_notional);
    s.maker_scores.insert(maker, score);
}

/// Computes the 25 / 50 / 100 bp two-sided depth band weight (`16 / 4 / 1`) for one resting quote
/// relative to `mid`. Returns `0` if outside 100 bp or one-sided.
fn band_weight(distance_bps: Amount) -> Amount {
    if distance_bps <= 25 {
        16
    } else if distance_bps <= 50 {
        4
    } else if distance_bps <= 100 {
        1
    } else {
        0
    }
}

/// Samples resting two-sided quotes across SPOT (`spot_quotes`) and ODDS v1 (`odds_orders`) and
/// credits weighted two-sided depth scores (`16*min(B25,A25) + 4*min(B50,A50) + min(B100,A100)`).
/// One-sided resting orders score `0`.
fn sample_maker_depth(s: &mut State) {
    // 1. SPOT two-sided maker quotes.
    let spot_entries: Vec<((SpotAsset, AccountId), MakerQuote)> = s
        .spot_quotes
        .iter()
        .map(|(k, v)| (*k, *v))
        .collect();
    for ((asset, maker), q) in spot_entries {
        if q.bid_mine == 0 || q.ask_tokens == 0 || q.bid_price == 0 || q.ask_price == 0 {
            continue;
        }
        let mid = s
            .spot_pools
            .get(&asset)
            .and_then(crate::spot::spot_price)
            .or_else(|| s.spot_ladders.get(&asset).map(|l| l.anchor_price))
            .unwrap_or(0);
        if mid == 0 {
            continue;
        }
        let ask_mine = checked_mul_div(q.ask_tokens, q.ask_price, PRICE_ONE).unwrap_or(0);
        let two_sided = q.bid_mine.min(ask_mine);
        if two_sided == 0 {
            continue;
        }
        let bid_dist = checked_mul_div(mid.abs_diff(q.bid_price), BPS, mid).unwrap_or(Amount::MAX);
        let ask_dist = checked_mul_div(q.ask_price.abs_diff(mid), BPS, mid).unwrap_or(Amount::MAX);
        let w = band_weight(bid_dist.max(ask_dist));
        if w > 0 {
            let add_score = two_sided.saturating_mul(w);
            let mut sc = s.maker_scores.get(&maker).copied().unwrap_or_default();
            sc.depth_score_sum = sc.depth_score_sum.saturating_add(add_score);
            sc.samples = sc.samples.saturating_add(1);
            s.maker_scores.insert(maker, sc);
        }
    }

    // 2. ODDS v1 CLOB resting two-sided quotes (per market, per maker).
    let open_markets: Vec<u32> = s
        .odds_markets
        .iter()
        .filter(|(_, m)| m.resolution.is_none())
        .map(|(id, _)| *id)
        .collect();
    for market_id in open_markets {
        let mid_bps = crate::odds_book::midpoint_bps(s, market_id);
        let mut maker_sides: std::collections::BTreeMap<AccountId, ([Amount; 3], [Amount; 3])> =
            std::collections::BTreeMap::new();
        for ((m_id, _), order) in &s.odds_orders {
            if *m_id != market_id {
                continue;
            }
            let crate::odds_book::OddsOrderOwner::Account(maker) = order.owner else {
                continue;
            };
            // Map every order to its effective Yes-side price and whether it bids Yes or asks Yes.
            let (eff_yes_bps, is_yes_bid, notional) = match (order.side, order.outcome) {
                (crate::odds_book::OddsSide::Buy, crate::odds_book::OddsOutcome::Yes) => {
                    (order.price_bps, true, order.escrowed_mine)
                }
                (crate::odds_book::OddsSide::Sell, crate::odds_book::OddsOutcome::No) => {
                    let p = crate::odds_book::ODDS_PRICE_SCALE.saturating_sub(order.price_bps);
                    let n = checked_mul_div(
                        order.remaining_shares,
                        Amount::from(p),
                        Amount::from(crate::odds_book::ODDS_PRICE_SCALE),
                    )
                    .unwrap_or(0);
                    (p, true, n)
                }
                (crate::odds_book::OddsSide::Buy, crate::odds_book::OddsOutcome::No) => {
                    let p = crate::odds_book::ODDS_PRICE_SCALE.saturating_sub(order.price_bps);
                    (p, false, order.escrowed_mine)
                }
                (crate::odds_book::OddsSide::Sell, crate::odds_book::OddsOutcome::Yes) => {
                    let n = checked_mul_div(
                        order.remaining_shares,
                        Amount::from(order.price_bps),
                        Amount::from(crate::odds_book::ODDS_PRICE_SCALE),
                    )
                    .unwrap_or(0);
                    (order.price_bps, false, n)
                }
            };
            let dist = Amount::from(eff_yes_bps.abs_diff(mid_bps));
            let entry = maker_sides.entry(maker).or_insert(([0; 3], [0; 3]));
            let side_arr = if is_yes_bid { &mut entry.0 } else { &mut entry.1 };
            if dist <= 25 {
                side_arr[0] = add(side_arr[0], notional);
                side_arr[1] = add(side_arr[1], notional);
                side_arr[2] = add(side_arr[2], notional);
            } else if dist <= 50 {
                side_arr[1] = add(side_arr[1], notional);
                side_arr[2] = add(side_arr[2], notional);
            } else if dist <= 100 {
                side_arr[2] = add(side_arr[2], notional);
            }
        }
        for (maker, (bids, asks)) in maker_sides {
            let s25 = bids[0].min(asks[0]).saturating_mul(16);
            let s50 = bids[1].min(asks[1]).saturating_mul(4);
            let s100 = bids[2].min(asks[2]);
            let total = s25.saturating_add(s50).saturating_add(s100);
            if total > 0 {
                let mut sc = s.maker_scores.get(&maker).copied().unwrap_or_default();
                sc.depth_score_sum = sc.depth_score_sum.saturating_add(total);
                sc.samples = sc.samples.saturating_add(1);
                s.maker_scores.insert(maker, sc);
            }
        }
    }
}

/// Distributes the epoch's fee-funded `maker_rebate_pool` to two-sided depth makers.
///
/// Scoring: `75% * depth_share + 25% * eligible_volume_share`, where a maker with zero two-sided
/// depth (`depth_score_sum == 0`) gets zero weight (never pays MINE for volume). Any unallocated
/// balance (e.g. zero eligible makers) flows 50/50 to stakers with zero burn.
fn distribute_maker_rebates(s: &mut State, epoch: u64, fx: &mut Vec<Effect>) {
    let pool = core::mem::take(&mut s.quoting_vault.maker_rebate_pool);
    let scores: Vec<(AccountId, MakerScore)> = s.maker_scores.drain_all();
    if pool == 0 {
        return;
    }

    let eligible: Vec<(AccountId, MakerScore)> = scores
        .into_iter()
        .filter(|(_, sc)| sc.depth_score_sum > 0)
        .collect();
    let total_depth: Amount = eligible
        .iter()
        .fold(0u128, |acc, (_, sc)| acc.saturating_add(sc.depth_score_sum));
    if eligible.is_empty() || total_depth == 0 {
        // No eligible two-sided makers: route 50/50 to stakers (never burn, never mint).
        let (product_stakers, mine_stakers) = if s.params.fee_router_enabled {
            crate::fee_router::route(s, crate::types::StakeToken::Perp, pool, fx)
                .expect("perp stake token routes")
        } else {
            let split = fee_split::split_staker_fees(pool);
            s.revenue.mine_today = add(s.revenue.mine_today, pool);
            split
        };
        fee_split::record_staker_split(s, FeeProduct::Ndf, product_stakers, mine_stakers);
        fx.push(Effect::MakerRebatesDistributed {
            epoch,
            total_paid: 0,
            makers_paid: 0,
            unallocated_to_stakers: pool,
        });
        return;
    }

    let total_vol: Amount = eligible
        .iter()
        .fold(0u128, |acc, (_, sc)| acc.saturating_add(sc.maker_volume));

    let mut weights: Vec<(AccountId, Amount)> = Vec::with_capacity(eligible.len());
    let mut weight_sum: Amount = 0;
    for (maker, sc) in eligible {
        let depth_part = mul_div(
            sc.depth_score_sum,
            SCORE_SCALE,
            total_depth,
        );
        let vol_part = if total_vol > 0 {
            mul_div(sc.maker_volume, SCORE_SCALE, total_vol)
        } else {
            depth_part
        };
        let combined = add(
            part(depth_part, MAKER_DEPTH_WEIGHT_BPS),
            part(vol_part, MAKER_VOLUME_WEIGHT_BPS),
        );
        if combined > 0 {
            weight_sum = add(weight_sum, combined);
            weights.push((maker, combined));
        }
    }

    let mut total_paid: Amount = 0;
    let mut makers_paid: u32 = 0;
    if weight_sum > 0 {
        for (maker, w) in weights {
            let pay = mul_div(pool, w, weight_sum);
            if pay > 0 {
                s.credit(maker, pay);
                total_paid = add(total_paid, pay);
                makers_paid = makers_paid.saturating_add(1);
            }
        }
    }
    let remainder = sub(pool, total_paid);
    if remainder > 0 {
        // Rounding dust returns to MINE stakers (never burned).
        if s.params.fee_router_enabled {
            let _ = crate::fee_router::route(s, crate::types::StakeToken::Mine, remainder, fx);
        } else {
            s.revenue.mine_today = add(s.revenue.mine_today, remainder);
        }
    }
    s.quoting_vault.rebates_paid_total = add(s.quoting_vault.rebates_paid_total, total_paid);
    fx.push(Effect::MakerRebatesDistributed {
        epoch,
        total_paid,
        makers_paid,
        unallocated_to_stakers: remainder,
    });
}

/// Head-of-block clock for the shared protocol vault:
/// 1. Refreshes every HIP-2 SPOT ladder whose `refresh_ms >= 3_000` interval has elapsed.
/// 2. Samples two-sided depth scores for external makers on SPOT and ODDS v1.
/// 3. Settles epoch maker rebates when `s.epoch > s.quoting_vault.rebate_epoch`.
pub(crate) fn clock(s: &mut State, fx: &mut Vec<Effect>) {
    // 1. Operator-free HIP-2 SPOT ladder refresh (>= 3s cadence).
    let assets: Vec<SpotAsset> = s.spot_ladders.keys().copied().collect();
    for asset in assets {
        let should_refresh = s.spot_ladders.get(&asset).is_some_and(|l| {
            l.active
                && s.time_ms
                    >= l.last_refresh_ms
                        .saturating_add(l.refresh_ms.max(HIP2_MIN_REFRESH_MS))
        });
        if !should_refresh {
            continue;
        }
        let pool_mid = s.spot_pools.get(&asset).and_then(crate::spot::spot_price);
        if let Some(mut ladder) = s.spot_ladders.get(&asset).cloned() {
            let mid = pool_mid.unwrap_or(ladder.anchor_price);
            ladder.last_refresh_ms = s.time_ms;
            rebuild_grid(&mut ladder, mid);
            let bid_levels = ladder.bids.len() as u8;
            let ask_levels = ladder.asks.len() as u8;
            s.spot_ladders.insert(asset, ladder);
            fx.push(Effect::SpotLadderRefreshed {
                asset,
                anchor_price: mid,
                bid_levels,
                ask_levels,
            });
        }
    }

    if !s.quoting_vault.enabled {
        return;
    }

    // 2. Sample two-sided maker depth when the sample interval has elapsed (or first sample).
    if s.time_ms
        >= s.quoting_vault
            .last_sample_ms
            .saturating_add(DEFAULT_DEPTH_SAMPLE_MS)
        || (s.quoting_vault.last_sample_ms == 0 && (!s.spot_quotes.is_empty() || !s.odds_orders.is_empty()))
    {
        s.quoting_vault.last_sample_ms = s.time_ms;
        sample_maker_depth(s);
    }

    // 3. Epoch boundary: pay fee-funded two-sided depth maker rebates.
    if s.epoch > s.quoting_vault.rebate_epoch {
        let settled_epoch = s.quoting_vault.rebate_epoch;
        s.quoting_vault.rebate_epoch = s.epoch;
        distribute_maker_rebates(s, settled_epoch, fx);
    }
}

/// Total dormant drop tokens of `asset` held by the HIP-2 ladder and external maker quotes.
pub(crate) fn escrowed_tokens(s: &State, asset: SpotAsset) -> Amount {
    let mut total = s
        .spot_ladders
        .get(&asset)
        .map_or(0, |l| l.ask_token_escrow);
    for ((a, _), q) in &s.spot_quotes {
        if *a == asset {
            total = add(total, q.ask_tokens);
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hip2_grid_steps_by_exact_30_bps() {
        let mid = PRICE_ONE;
        let ask1 = hip2_grid_price(mid, 1, true).expect("ask1");
        let ask2 = hip2_grid_price(mid, 2, true).expect("ask2");
        let bid1 = hip2_grid_price(mid, 1, false).expect("bid1");
        assert_eq!(ask1, PRICE_ONE * 1_003 / 1_000);
        assert!(ask2 > ask1);
        assert!(bid1 < mid);
        assert_eq!(bid1, PRICE_ONE * 1_000 / 1_003);
    }

    #[test]
    fn hip2_ladder_omits_bids_when_unseeded() {
        let mut ladder = SpotLadder {
            anchor_price: PRICE_ONE,
            order_size_base: 10 * crate::MINE,
            levels_per_side: 5,
            refresh_ms: HIP2_MIN_REFRESH_MS,
            bid_mine_escrow: 0,
            ask_token_escrow: 50 * crate::MINE,
            active: true,
            ..SpotLadder::default()
        };
        rebuild_grid(&mut ladder, PRICE_ONE);
        assert!(ladder.bids.is_empty(), "HIP-2 bids require quote asset seed");
        assert_eq!(ladder.asks.len(), 5);
    }
}
