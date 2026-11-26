//! 4-Phase Drop Graduation Protocol (`Hybrid Design B` + `Rule G-Bound`).
//!
//! Every new drop launches earn-only and non-transferable (`GradStage::EarnOnly`, no `SpotPool`),
//! accumulates net ordinary-`MINE` protocol fees into a dedicated `40%` graduation escrow using
//! exact sub-basis-point remainder carry, triggers a commit-reveal uniform-price reverse Treasury
//! auction at `F_cum >= F_trigger`, enforces anti-cartel dispersion gates (`K_min >= 10`,
//! `HHI <= 2_500 bps`, `P* <= P_max`, and `15%` per-wallet award cap), and seeds a protocol-owned
//! constant-product `SpotPool` at `P_spot(0) == P*` (`0` wei drift).

use crate::art_hash::sha256;
use crate::effect::{Effect, Refusal};
use crate::num::{
    add, add_wide, checked_mul_div, cmp_wide, div_rem_wide, mul_wide, part, sub, Amount, BPS,
};
use crate::params::{MINE, PRICE_ONE};
use crate::spot::{
    build_genesis_biz_pool, isqrt_product, SpotPool, MAX_FEE_BPS, MINIMUM_LIQUIDITY,
    MIN_INITIAL_MINE_SEED, MIN_INITIAL_TOKEN_SEED, PROTOCOL_LOCKED_LP_ACCOUNT,
};
use crate::state::State;
use crate::types::{business_ids, AccountId, RuleAccount, SpotAsset, StakeToken};

/// Domain separator for Phase-3 reverse-auction sealed ask commitments.
pub const GRAD_COMMIT_DOMAIN: &[u8] = b"PRRP_GRAD_ASK_V1";

/// Default Phase-2 commit window duration in epochs (`12h` at 20-minute epochs).
pub const DEFAULT_COMMIT_EPOCHS: u64 = 36;

/// Default Phase-2 reveal window duration in epochs (`6h` at 20-minute epochs).
pub const DEFAULT_REVEAL_EPOCHS: u64 = 18;

/// Maximum sealed ask commitments admitted per drop auction (`D-505` bounded block work).
pub const MAX_COMMITS_PER_DROP: u32 = 4_096;

/// Phase-1 `Hybrid Design B` share routed to global `veMINE` in basis points (`50%`).
pub const PHASE1_VEMINE_BPS: u16 = 5_000;

/// Phase-1 `Hybrid Design B` share escrowed toward AMM seeding in basis points (`40%`).
pub const PHASE1_ESCROW_BPS: u16 = 4_000;

/// Phase-1 `Hybrid Design B` share routed to `veDROP` in basis points (`10%`).
pub const PHASE1_VEDROP_BPS: u16 = 1_000;

/// Default minimum valid reverse-auction ask price (`0.05 MINE / DROP`).
pub const DEFAULT_P_MIN: Amount = PRICE_ONE / 20;

/// Default reserve ceiling price (`5.00 MINE / DROP`).
pub const DEFAULT_P_MAX: Amount = 5 * PRICE_ONE;

/// Default minimum distinct winning earners required to clear graduation.
pub const DEFAULT_K_MIN: u32 = 10;

/// Default maximum integer Herfindahl-Hirschman Index in basis points (`0.25`).
pub const DEFAULT_HHI_MAX_BPS: u16 = 2_500;

/// Default US-Treasury-style per-wallet reverse-auction fill cap in basis points (`15%` of `B`).
pub const DEFAULT_MAX_AWARD_BPS: u16 = 1_500;

/// Default minimum fraction of budget `B` that must clear (`50%`).
pub const DEFAULT_FILL_MIN_BPS: u16 = 5_000;

/// Default slash applied to unrevealed auction commitments (`2%` burned, `98%` unlocked).
pub const DEFAULT_UNREVEALED_SLASH_BPS: u16 = 200;

/// Default `F_trigger` step-up on failed auction rollover (`+25%` of `base_f_trigger`).
pub const DEFAULT_ROLLOVER_STEP_BPS: u16 = 2_500;

/// Maximum rollover threshold growth steps (`4` steps at `+25%` = `<= 2x` base threshold, V4.2 R6).
pub const MAX_ROLLOVER_STEPS: u32 = 4;

/// Minimum locked drop quantity per reverse-auction commit (`1` whole DROP unit, V4.2 R6).
pub const MIN_COMMIT_DROP_QTY: Amount = MINE;

/// Minimum notional value (`lock_qty * ask / PRICE_ONE >= 1 MINE`) per revealed ask (V4.2 R6).
pub const MIN_COMMIT_NOTIONAL_MINE: Amount = MINE;

/// Refundable ordinary-MINE anti-grief bond per reverse-auction commit (`5 MINE`, V4.2 R6).
/// Returned on valid reveal (or slot eviction); forfeited on non-reveal.
pub const COMMIT_BOND_MINE: Amount = 5 * MINE;

/// Maximum `GraduationTreasury` auction match as a share of organic `grad_escrow_mine` (`40%`, V4 Guard A).
/// Ensures `P*` is computed strictly from `grad_escrow + <=40%` Treasury match rather than
/// over-subsidizing `P* = 5 MINE` from `GraduationTreasury` when organic escrow is small.
pub const GRAD_TREASURY_MATCH_BPS: u16 = 4_000;

/// Computes `(b_budget, treasury_match)` strictly from organic `grad_escrow_mine` plus at most
/// `40%` `GraduationTreasury` match (V4 Guard A). Half of `grad_escrow + treasury_match` pays
/// clearing sellers at `P*` and the matching half seeds the `SpotPool` at `P_spot(0) == P*`.
pub fn effective_auction_budget(
    grad_escrow_mine: Amount,
    auction_budget: Amount,
    treasury_balance: Amount,
) -> (Amount, Amount) {
    let max_match = part(grad_escrow_mine, u32::from(GRAD_TREASURY_MATCH_BPS));
    let treasury_match = max_match.min(treasury_balance);
    let total_pool = add(grad_escrow_mine, treasury_match);
    let b_budget = (total_pool / 2).min(auction_budget);
    (b_budget, treasury_match)
}

/// Micro-Lab tier cumulative fee trigger (`2,500 MINE`).
pub const MICRO_F_TRIGGER: Amount = 2_500 * MINE;

/// Micro-Lab tier reverse-auction budget (`1,000 MINE`).
pub const MICRO_BUDGET: Amount = 1_000 * MINE;

/// Standard tier cumulative fee trigger (`10,000 MINE`).
pub const STANDARD_F_TRIGGER: Amount = 10_000 * MINE;

/// Standard tier reverse-auction budget (`4,000 MINE`).
pub const STANDARD_BUDGET: Amount = 4_000 * MINE;

/// Flagship tier cumulative fee trigger (`50,000 MINE`).
pub const FLAGSHIP_F_TRIGGER: Amount = 50_000 * MINE;

/// Flagship tier reverse-auction budget (`20,000 MINE`).
pub const FLAGSHIP_BUDGET: Amount = 20_000 * MINE;

/// Lifecycle phase of a drop under the 4-Phase Drop Graduation Protocol.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum GradStage {
    /// Phase 1: Earn-only, non-transferable issuance with `50/40/10` fee routing.
    #[default]
    EarnOnly = 0,
    /// Phase 2a: Sealed reverse-auction commit window open.
    AuctionCommit = 1,
    /// Phase 2b: Sealed reverse-auction reveal window open.
    AuctionReveal = 2,
    /// Phase 4: Cleared uniform-price auction, protocol-owned `SpotPool` live, transferable.
    Graduated = 3,
}

impl GradStage {
    /// Canonical single-byte encoding tag.
    pub const fn tag(self) -> u8 {
        match self {
            Self::EarnOnly => 0,
            Self::AuctionCommit => 1,
            Self::AuctionReveal => 2,
            Self::Graduated => 3,
        }
    }

    /// Reconstructs a [`GradStage`] from its single-byte tag.
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::EarnOnly),
            1 => Some(Self::AuctionCommit),
            2 => Some(Self::AuctionReveal),
            3 => Some(Self::Graduated),
            _ => None,
        }
    }
}

/// Standardized drop graduation tier specifying `(F_trigger, B_budget)` (`B = 0.40 * F_trigger`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum GradTier {
    /// Rapid agent mechanism tests and mini-worlds (`F_trigger = 2,500 MINE`, `B = 1,000 MINE`).
    #[default]
    Micro = 0,
    /// Standard strategy and creative worlds (`F_trigger = 10,000 MINE`, `B = 4,000 MINE`).
    Standard = 1,
    /// Core network pillars (`F_trigger = 50,000 MINE`, `B = 20,000 MINE`).
    Flagship = 2,
}

impl GradTier {
    /// Canonical single-byte encoding tag.
    pub const fn tag(self) -> u8 {
        match self {
            Self::Micro => 0,
            Self::Standard => 1,
            Self::Flagship => 2,
        }
    }

    /// Reconstructs a [`GradTier`] from its single-byte tag.
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Micro),
            1 => Some(Self::Standard),
            2 => Some(Self::Flagship),
            _ => None,
        }
    }

    /// Returns `(f_trigger, auction_budget)` in MINE wei for this tier.
    pub const fn params(self) -> (Amount, Amount) {
        match self {
            Self::Micro => (MICRO_F_TRIGGER, MICRO_BUDGET),
            Self::Standard => (STANDARD_F_TRIGGER, STANDARD_BUDGET),
            Self::Flagship => (FLAGSHIP_F_TRIGGER, FLAGSHIP_BUDGET),
        }
    }
}

/// Per-drop graduation ledger and auction configuration (`State::drop_graduations`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropGraduation {
    /// Current 4-phase lifecycle stage.
    pub stage: GradStage,
    /// Initial fee trigger threshold (`F_trigger`).
    pub base_f_trigger: Amount,
    /// Active fee trigger threshold (advances by `+25%` of `base_f_trigger` on rollover).
    pub current_f_trigger: Amount,
    /// Target reverse-auction budget `B` (`0.40 * base_f_trigger`).
    pub auction_budget: Amount,
    /// Cumulative verified ordinary-MINE fees routed through this drop.
    pub cum_net_fees: Amount,
    /// Ring-fenced Phase-1 MINE escrow accumulated for AMM seeding (`<= auction_budget`).
    pub grad_escrow_mine: Amount,
    /// Sub-basis-point remainder carry (`0..10_000`) for exact `40%` escrow accumulation.
    pub grad_escrow_bps_rem: u16,
    /// Sub-basis-point remainder carry (`0..15_000`) for exact `50%` `veMINE` routing.
    pub ve_mine_bps_rem: u16,
    /// Epoch at which the active commit window closes and reveal opens.
    pub commit_end_epoch: u64,
    /// Epoch at which the active reveal window closes and clearing runs.
    pub reveal_end_epoch: u64,
    /// Commit window length in epochs.
    pub commit_epochs: u64,
    /// Reveal window length in epochs.
    pub reveal_epochs: u64,
    /// Minimum valid reverse-auction ask price (`PRICE_ONE` scale).
    pub p_min: Amount,
    /// Maximum valid reverse-auction ask price (`PRICE_ONE` scale).
    pub p_max: Amount,
    /// Minimum distinct filled winners required to graduate.
    pub k_min: u32,
    /// Maximum allowed integer HHI in basis points (`0..=10_000`).
    pub hhi_max_bps: u16,
    /// Per-wallet auction fill cap in basis points of `B` (`0` disables).
    pub max_award_bps: u16,
    /// Minimum share of budget `B` that must clear in basis points.
    pub fill_min_bps: u16,
    /// Slash applied to unrevealed commit quantities in basis points.
    pub unrevealed_slash_bps: u16,
    /// Rollover `F_trigger` increment in basis points of `base_f_trigger`.
    pub rollover_step_bps: u16,
    /// Number of commits currently stored for the active auction round.
    pub commit_count: u32,
    /// Total drop units currently locked in `State::grad_commits` for this asset.
    pub escrowed_drop: Amount,
    /// Cumulative drop units permanently burned by unrevealed-ask slashing.
    pub burned_drop: Amount,
    /// Number of failed auction rollovers experienced by this drop.
    pub rollover_count: u32,
    /// Final uniform clearing price `P*` (`PRICE_ONE` scale) once graduated.
    pub clearing_price: Amount,
    /// Total drop units `Q*` acquired and seeded into the `SpotPool` once graduated.
    pub cleared_tokens: Amount,
    /// Total MINE `M_spent` paid to auction winners once graduated.
    pub cleared_mine: Amount,
}

impl Default for DropGraduation {
    fn default() -> Self {
        Self::from_tier(GradTier::Micro)
    }
}

impl DropGraduation {
    /// Builds a fresh Phase-1 graduation record for `tier`.
    pub const fn from_tier(tier: GradTier) -> Self {
        let (f_trigger, budget) = tier.params();
        Self {
            stage: GradStage::EarnOnly,
            base_f_trigger: f_trigger,
            current_f_trigger: f_trigger,
            auction_budget: budget,
            cum_net_fees: 0,
            grad_escrow_mine: 0,
            grad_escrow_bps_rem: 0,
            ve_mine_bps_rem: 0,
            commit_end_epoch: 0,
            reveal_end_epoch: 0,
            commit_epochs: DEFAULT_COMMIT_EPOCHS,
            reveal_epochs: DEFAULT_REVEAL_EPOCHS,
            p_min: DEFAULT_P_MIN,
            p_max: DEFAULT_P_MAX,
            k_min: DEFAULT_K_MIN,
            hhi_max_bps: DEFAULT_HHI_MAX_BPS,
            max_award_bps: DEFAULT_MAX_AWARD_BPS,
            fill_min_bps: DEFAULT_FILL_MIN_BPS,
            unrevealed_slash_bps: DEFAULT_UNREVEALED_SLASH_BPS,
            rollover_step_bps: DEFAULT_ROLLOVER_STEP_BPS,
            commit_count: 0,
            escrowed_drop: 0,
            burned_drop: 0,
            rollover_count: 0,
            clearing_price: 0,
            cleared_tokens: 0,
            cleared_mine: 0,
        }
    }
}

/// Sealed ask commitment stored in `State::grad_commits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct GradCommit {
    /// Domain-separated SHA-256 commitment (`ask_commit_hash`).
    pub commit_hash: [u8; 32],
    /// Drop units locked into auction escrow when committing.
    pub locked_qty: Amount,
    /// Whether the seller revealed `(ask_price, qty, salt)` matching `commit_hash`.
    pub revealed: bool,
    /// Revealed ask price in MINE per drop unit (`PRICE_ONE` scale).
    pub ask_price: Amount,
    /// Refundable ordinary-MINE bond held while unrevealed (`COMMIT_BOND_MINE`, V4.2 R6).
    pub bond_mine: Amount,
}

/// Computes the canonical SHA-256 commitment for a sealed Phase-3 reverse-auction ask.
pub fn ask_commit_hash(
    genesis_ms: u64,
    asset: SpotAsset,
    who: AccountId,
    ask_price: Amount,
    qty: Amount,
    salt: [u8; 32],
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(GRAD_COMMIT_DOMAIN);
    buf.extend_from_slice(&genesis_ms.to_be_bytes());
    match asset {
        SpotAsset::Edge => buf.push(0),
        SpotAsset::Biz(b) => {
            buf.push(1);
            buf.extend_from_slice(&b.0.to_be_bytes());
        }
    }
    buf.extend_from_slice(&who.0);
    buf.extend_from_slice(&ask_price.to_be_bytes());
    buf.extend_from_slice(&qty.to_be_bytes());
    buf.extend_from_slice(&salt);
    sha256(&buf)
}

/// Maps a [`StakeToken`] to its corresponding [`SpotAsset`].
pub const fn spot_asset_of(product: StakeToken) -> Option<SpotAsset> {
    match product {
        StakeToken::Edge => Some(SpotAsset::EDGE),
        StakeToken::Perp => Some(SpotAsset::PERP),
        StakeToken::Rake => Some(SpotAsset::RAKE),
        StakeToken::Myth => Some(SpotAsset::MYTH),
        StakeToken::Art => Some(SpotAsset::ART),
        StakeToken::Meme => Some(SpotAsset::MEME),
        StakeToken::Mine | StakeToken::Odds => None,
    }
}

/// Maps a [`SpotAsset`] to its corresponding [`StakeToken`], if any.
pub fn stake_token_of(asset: SpotAsset) -> Option<StakeToken> {
    match asset {
        SpotAsset::Edge => Some(StakeToken::Edge),
        SpotAsset::Biz(b) => StakeToken::from_business(b),
    }
}

/// Initializes the 6 active earn-only genesis drops (`EDGE`, `PERP`, `RAKE`, `MYTH`, `ART`,
/// `MEME`) when `s.params.drop_graduation_enabled` is true (`D-435` un-defers `07 MEME` under
/// canonical ticker auctions + locked `meme_curve.rs` curves with zero Day-0 `10M MINE` pool
/// drain). Leaves `ODDS` inactive and seeds zero Day-0 `SpotPool`s.
pub(crate) fn genesis(s: &mut State) {
    if !s.params.drop_graduation_enabled {
        return;
    }
    for b in [
        business_ids::RAKE,
        business_ids::MYTH,
        business_ids::ART,
        business_ids::MEME,
    ] {
        if !s.biz_pools.contains_key(&b) {
            let mut ledger = build_genesis_biz_pool(s, b, 1);
            ledger.manifest.ownership_asset.transferable = false;
            s.biz_pools.insert(b, ledger);
        }
    }
    if let Some(perp_pool) = s.biz_pools.get_mut(&business_ids::PERP) {
        perp_pool.manifest.ownership_asset.transferable = false;
    }

    let genesis_drops = [
        (SpotAsset::EDGE, GradTier::Flagship),
        (SpotAsset::PERP, GradTier::Flagship),
        (SpotAsset::RAKE, GradTier::Flagship),
        (SpotAsset::MYTH, GradTier::Flagship),
        (SpotAsset::ART, GradTier::Standard),
        (SpotAsset::MEME, GradTier::Standard),
    ];
    for (asset, tier) in genesis_drops {
        s.drop_graduations
            .insert(asset, DropGraduation::from_tier(tier));
    }
}

/// Registers a new experimental drop in `GradStage::EarnOnly` (`ChainInput::GradRegisterDrop`).
pub(crate) fn register_drop(
    s: &mut State,
    asset: SpotAsset,
    tier: GradTier,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.params.drop_graduation_enabled {
        return Err(Refusal::NotAllowed);
    }
    if s.drop_graduations.contains_key(&asset) || s.spot_pools.contains_key(&asset) {
        return Err(Refusal::SpotPoolExists);
    }
    if let SpotAsset::Biz(b) = asset {
        if b == business_ids::ODDS {
            return Err(Refusal::NotAllowed);
        }
        let pool = s.biz_pools.get_mut(&b).ok_or(Refusal::NoSuchPool)?;
        if matches!(
            pool.manifest.lifecycle.state,
            crate::biz::PoolState::Proposed | crate::biz::PoolState::Retired
        ) {
            return Err(Refusal::PoolNotActive);
        }
        pool.manifest.ownership_asset.transferable = false;
    }
    let grad = DropGraduation::from_tier(tier);
    s.drop_graduations.insert(asset, grad);
    fx.push(Effect::GradAuctionOpened {
        asset,
        stage: GradStage::EarnOnly,
        f_trigger: grad.current_f_trigger,
        budget: grad.auction_budget,
    });
    Ok(())
}

/// Whether `asset`'s ownership tokens are currently transferable (and permitted in `SpotPool`s).
pub fn is_transferable(s: &State, asset: SpotAsset) -> bool {
    if s.params.receipts_non_transferable {
        return false;
    }
    if s.params.drop_graduation_enabled {
        if let Some(grad) = s.drop_graduations.get(&asset) {
            return grad.stage == GradStage::Graduated;
        }
    }
    match asset {
        SpotAsset::Edge => true,
        SpotAsset::Biz(b) => s
            .biz_pools
            .get(&b)
            .is_some_and(|p| p.manifest.ownership_asset.transferable),
    }
}

/// Whether `asset` is actively managed by `drop_graduations` and has not yet graduated.
pub fn is_in_pre_graduation(s: &State, asset: SpotAsset) -> bool {
    s.params.drop_graduation_enabled
        && s.drop_graduations
            .get(&asset)
            .is_some_and(|g| g.stage != GradStage::Graduated)
}

/// Total drop units of `asset` held in active auction commit escrow plus permanently slashed burns.
pub fn escrowed_and_burned_tokens(s: &State, asset: SpotAsset) -> Amount {
    s.drop_graduations
        .get(&asset)
        .map_or(0, |g| add(g.escrowed_drop, g.burned_drop))
}

/// Total MINE currently held in Phase-1 `grad_escrow_mine` and active commit bonds across all drops.
pub fn total_escrowed_mine(s: &State) -> Amount {
    let mut sum: Amount = 0;
    for grad in s.drop_graduations.values() {
        sum = add(sum, grad.grad_escrow_mine);
    }
    for commit in s.grad_commits.values() {
        sum = add(sum, commit.bond_mine);
    }
    sum
}

/// Eligible (unlocked) drop token supply currently available to participate in graduation.
pub fn eligible_drop_supply(s: &State, asset: SpotAsset) -> Amount {
    match asset {
        SpotAsset::Edge => s.house.supply,
        SpotAsset::Biz(b) => s.biz_pools.get(&b).map_or(0, |p| p.supply),
    }
}

/// Exact Phase-1 Hybrid Design B split (`50% veMINE / 40% grad_escrow / 10% veDROP`) with
/// sub-basis-point remainder carry so `2-wei` or `1-wei` fee splitting cannot starve escrow.
///
/// Guarantees `to_escrow + to_vemine + to_vedrop == fee` and `to_escrow <= escrow_room`.
pub fn split_phase1_fee(
    fee: Amount,
    escrow_room: Amount,
    escrow_rem: &mut u16,
    ve_mine_rem: &mut u16,
) -> (Amount, Amount, Amount) {
    if fee == 0 {
        return (0, 0, 0);
    }
    let escrow_num = add_wide(
        mul_wide(fee, u128::from(PHASE1_ESCROW_BPS)),
        (0, u128::from(*escrow_rem)),
    );
    let (raw_escrow, next_escrow_rem) =
        div_rem_wide(escrow_num.0, escrow_num.1, BPS).expect("divisor is 10_000");
    let to_escrow = raw_escrow.min(escrow_room);
    *escrow_rem = if to_escrow == escrow_room {
        0
    } else {
        next_escrow_rem as u16
    };

    let vm_num = add_wide(
        mul_wide(fee, u128::from(PHASE1_VEMINE_BPS)),
        (0, u128::from(*ve_mine_rem)),
    );
    let (raw_vm, next_vm_rem) =
        div_rem_wide(vm_num.0, vm_num.1, BPS).expect("divisor is 10_000");
    let avail = fee - to_escrow;
    let to_vemine = if raw_vm <= avail {
        *ve_mine_rem = next_vm_rem as u16;
        raw_vm
    } else {
        // Only reachable on single-wei calls when escrow receives its rounded-up 1 wei; carry the
        // unpaid 1-wei veMINE entitlement forward cleanly inside `ve_mine_bps_rem`.
        let deficit = raw_vm - avail;
        let carry = deficit
            .saturating_mul(BPS)
            .saturating_add(next_vm_rem)
            .min(u128::from(u16::MAX));
        *ve_mine_rem = carry as u16;
        avail
    };
    let to_vedrop = fee - to_escrow - to_vemine;
    (to_escrow, to_vemine, to_vedrop)
}

/// Intercepts `fee_router::route` for drops in `GradStage::EarnOnly` when `grad_escrow < budget`.
///
/// Returns `Some((to_vedrop, to_vemine))` if Phase-1 escrow absorbed part of the fee, or `None`
/// once `grad_escrow_mine >= auction_budget` (automatically stepping up to full `D-495` routing).
pub(crate) fn route_phase1_fee(
    s: &mut State,
    asset: SpotAsset,
    product: Option<StakeToken>,
    fee: Amount,
    fx: &mut Vec<Effect>,
) -> Option<(Amount, Amount)> {
    if !s.params.drop_graduation_enabled || fee == 0 {
        return None;
    }
    if product.is_none() {
        if let SpotAsset::Biz(b) = asset {
            if let Some(p) = s.biz_pools.get_mut(&b) {
                p.fees_today = add(p.fees_today, fee);
            }
        }
    }
    let grad = s.drop_graduations.get_mut(&asset)?;
    if grad.stage == GradStage::Graduated {
        return None;
    }
    grad.cum_net_fees = add(grad.cum_net_fees, fee);
    // V4.2 R11: while a drop is NOT yet `Graduated`, never fall through to post-grad `50% veDROP`.
    // When `grad_escrow` is already full or an auction is open (`AuctionCommit`/`AuctionReveal`),
    // redirect the `40%` escrow leg to `veMINE` (`90% veMINE / 10% veDROP`).
    let (to_escrow, to_vemine, to_vedrop) =
        if grad.stage == GradStage::EarnOnly && grad.grad_escrow_mine < grad.auction_budget {
            let escrow_room = grad.auction_budget - grad.grad_escrow_mine;
            let (e, vm, vd) = split_phase1_fee(
                fee,
                escrow_room,
                &mut grad.grad_escrow_bps_rem,
                &mut grad.ve_mine_bps_rem,
            );
            grad.grad_escrow_mine = add(grad.grad_escrow_mine, e);
            (e, vm, vd)
        } else {
            let vd = part(fee, u32::from(PHASE1_VEDROP_BPS));
            (0, sub(fee, vd), vd)
        };
    let escrow_total = grad.grad_escrow_mine;
    let cum_net_fees = grad.cum_net_fees;

    let stream_epochs = s.params.ve_stream_epochs;
    let mut mine_pool = s.ve_pools.get(&StakeToken::Mine).copied().unwrap_or_default();
    if let Some(tok) = product.filter(|t| *t != StakeToken::Mine) {
        let mut prod_pool = s.ve_pools.get(&tok).copied().unwrap_or_default();
        crate::fee_router::credit_ve_bucket(&mut prod_pool, to_vedrop, stream_epochs);
        crate::fee_router::credit_ve_bucket(&mut mine_pool, to_vemine, stream_epochs);
        s.ve_pools.insert(tok, prod_pool);
        s.ve_pools.insert(StakeToken::Mine, mine_pool);
        fx.push(Effect::GradFeeEscrowed {
            asset,
            to_escrow,
            to_vemine,
            to_vedrop,
            escrow_total,
            cum_net_fees,
        });
        fx.push(Effect::FeeRouted {
            product: tok,
            product_share: to_vedrop,
            mine_share: to_vemine,
        });
        Some((to_vedrop, to_vemine))
    } else {
        // Custom drop without a fixed `StakeToken` variant routes the non-escrow leg to `veMINE`.
        let mine_total = add(to_vemine, to_vedrop);
        crate::fee_router::credit_ve_bucket(&mut mine_pool, mine_total, stream_epochs);
        s.ve_pools.insert(StakeToken::Mine, mine_pool);
        fx.push(Effect::GradFeeEscrowed {
            asset,
            to_escrow,
            to_vemine: mine_total,
            to_vedrop: 0,
            escrow_total,
            cum_net_fees,
        });
        fx.push(Effect::FeeRouted {
            product: StakeToken::Mine,
            product_share: 0,
            mine_share: mine_total,
        });
        Some((0, mine_total))
    }
}

/// **`Rule G-Bound`:** routes `100%` of bound starter-grant `MINE` fees directly to global `veMINE`
/// (`0` drop units issued, `0` added to `F_cum`, `0` to `grad_escrow`, `0` to `veDROP`).
pub fn route_bound_fee(s: &mut State, fee: Amount, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    if fee == 0 {
        return Ok(());
    }
    crate::fee_router::route(s, StakeToken::Mine, fee, fx)?;
    Ok(())
}

/// Phase 3a: locks `lock_qty` eligible drop tokens (`>= 1 DROP`) plus refundable `5 MINE` bond
/// and stores a sealed ask commitment. When at `MAX_COMMITS_PER_DROP`, evicts the strictly
/// smallest locked commit if the newcomer is strictly larger (V4.2 R6).
pub(crate) fn commit_ask(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    commit_hash: [u8; 32],
    lock_qty: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.params.drop_graduation_enabled || s.is_service_key(&who) || s.params.keys.bots.contains(&who)
    {
        return Err(Refusal::NotAllowed);
    }
    if lock_qty == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if lock_qty < MIN_COMMIT_DROP_QTY {
        return Err(Refusal::BadParam);
    }
    let Some(grad) = s.drop_graduations.get(&asset).copied() else {
        return Err(Refusal::NoSuchPool);
    };
    if grad.stage != GradStage::AuctionCommit {
        return Err(Refusal::NotAllowed);
    }
    if s.grad_commits.contains_key(&(asset, who)) {
        return Err(Refusal::PoolAdmission);
    }
    let evict_target = if grad.commit_count >= MAX_COMMITS_PER_DROP {
        let keys = s.grad_commits.keys_in_range(
            &(asset, AccountId([0u8; 32])),
            &(asset, AccountId([0xffu8; 32])),
            usize::MAX,
        );
        let mut smallest: Option<(Amount, AccountId)> = None;
        for (_, acct) in keys {
            if let Some(rec) = s.grad_commits.get(&(asset, acct)) {
                let replace = match smallest {
                    None => true,
                    Some((min_q, min_acct)) => {
                        rec.locked_qty < min_q || (rec.locked_qty == min_q && acct > min_acct)
                    }
                };
                if replace {
                    smallest = Some((rec.locked_qty, acct));
                }
            }
        }
        match smallest {
            Some((min_q, acct)) if lock_qty > min_q => Some(acct),
            _ => return Err(Refusal::PoolAdmission),
        }
    } else {
        None
    };

    // Refuse-before-mutate: check bond affordability before locking drop tokens or evicting.
    let acct_check = s.accounts.get(&who).ok_or(Refusal::NoAccount)?;
    crate::ledger::spendable_unchecked(acct_check, COMMIT_BOND_MINE)?;

    match asset {
        SpotAsset::Edge => crate::house::lock_edge_to_ve(s, who, lock_qty)?,
        SpotAsset::Biz(b) => crate::biz::lock_units_to_ve(s, b, who, lock_qty)?,
    }
    s.debit(who, COMMIT_BOND_MINE)?;

    if let Some(evicted) = evict_target {
        if let Some(old) = s.grad_commits.remove(&(asset, evicted)) {
            unlock_drop(s, asset, evicted, old.locked_qty);
            if old.bond_mine > 0 {
                s.credit(evicted, old.bond_mine);
            }
            if let Some(g) = s.drop_graduations.get_mut(&asset) {
                g.commit_count = g.commit_count.saturating_sub(1);
                g.escrowed_drop = sub(g.escrowed_drop, old.locked_qty);
            }
        }
    }

    s.grad_commits.insert(
        (asset, who),
        GradCommit {
            commit_hash,
            locked_qty: lock_qty,
            revealed: false,
            ask_price: 0,
            bond_mine: COMMIT_BOND_MINE,
        },
    );
    let g = s
        .drop_graduations
        .get_mut(&asset)
        .expect("drop graduation entry checked above");
    g.commit_count += 1;
    g.escrowed_drop = add(g.escrowed_drop, lock_qty);

    fx.push(Effect::GradAskCommitted {
        asset,
        account: who,
        locked_qty: lock_qty,
    });
    Ok(())
}

/// Phase 3b: reveals `(ask_price, qty, salt)` against an existing sealed commitment, validating
/// `qty * ask_price / PRICE_ONE >= 1 MINE` and returning the refundable `5 MINE` bond (V4.2 R6).
pub(crate) fn reveal_ask(
    s: &mut State,
    who: AccountId,
    asset: SpotAsset,
    ask_price: Amount,
    qty: Amount,
    salt: [u8; 32],
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.params.drop_graduation_enabled {
        return Err(Refusal::NotAllowed);
    }
    let Some(grad) = s.drop_graduations.get(&asset).copied() else {
        return Err(Refusal::NoSuchPool);
    };
    if grad.stage != GradStage::AuctionReveal {
        return Err(Refusal::NotAllowed);
    }
    let Some(mut commit) = s.grad_commits.get(&(asset, who)).copied() else {
        return Err(Refusal::NothingPending);
    };
    if commit.revealed {
        return Err(Refusal::NotAllowed);
    }
    if qty == 0 || qty != commit.locked_qty || qty < MIN_COMMIT_DROP_QTY {
        return Err(Refusal::BadParam);
    }
    let notional = checked_mul_div(qty, ask_price, PRICE_ONE).unwrap_or(0);
    if notional < MIN_COMMIT_NOTIONAL_MINE {
        return Err(Refusal::BadParam);
    }
    let expected = ask_commit_hash(s.params.genesis_ms, asset, who, ask_price, qty, salt);
    if expected != commit.commit_hash {
        return Err(Refusal::BadParam);
    }
    let bond = core::mem::take(&mut commit.bond_mine);
    commit.revealed = true;
    commit.ask_price = ask_price;
    s.grad_commits.insert((asset, who), commit);
    if bond > 0 {
        s.credit(who, bond);
    }
    fx.push(Effect::GradAskRevealed {
        asset,
        account: who,
        ask_price,
        qty,
    });
    Ok(())
}

/// Block-close state machine driver: advances eligible drops through `EarnOnly -> AuctionCommit ->
/// AuctionReveal -> Graduated` (or safe rollover).
pub(crate) fn clock(s: &mut State, fx: &mut Vec<Effect>) {
    if !s.params.drop_graduation_enabled {
        return;
    }
    let assets: Vec<SpotAsset> = s.drop_graduations.keys().copied().collect();
    for asset in assets {
        let Some(grad) = s.drop_graduations.get(&asset).copied() else {
            continue;
        };
        match grad.stage {
            GradStage::EarnOnly => {
                let treasury = s.rule_balance(RuleAccount::GraduationTreasury);
                let (b_budget, _) = effective_auction_budget(
                    grad.grad_escrow_mine,
                    grad.auction_budget,
                    treasury,
                );
                let min_match_needed =
                    part(grad.auction_budget, u32::from(GRAD_TREASURY_MATCH_BPS));
                let hybrid_ready =
                    treasury >= min_match_needed && grad.grad_escrow_mine >= grad.auction_budget;
                let self_funded_ready =
                    treasury < min_match_needed && b_budget >= MIN_INITIAL_MINE_SEED;
                // V4.2 R6: earn-lock trigger hold — do not open an auction (or incur phantom rollover
                // penalties) until total eligible unlocked supply reaches `MIN_INITIAL_TOKEN_SEED`.
                let supply_ready = eligible_drop_supply(s, asset) >= MIN_INITIAL_TOKEN_SEED;
                if grad.cum_net_fees >= grad.current_f_trigger
                    && (hybrid_ready || self_funded_ready)
                    && supply_ready
                {
                    let commit_end = s.epoch.saturating_add(grad.commit_epochs);
                    let reveal_end = commit_end.saturating_add(grad.reveal_epochs);
                    let g = s
                        .drop_graduations
                        .get_mut(&asset)
                        .expect("drop graduation present");
                    g.stage = GradStage::AuctionCommit;
                    g.commit_end_epoch = commit_end;
                    g.reveal_end_epoch = reveal_end;
                    fx.push(Effect::GradAuctionOpened {
                        asset,
                        stage: GradStage::AuctionCommit,
                        f_trigger: g.current_f_trigger,
                        budget: b_budget,
                    });
                }
            }
            GradStage::AuctionCommit => {
                if s.epoch >= grad.commit_end_epoch {
                    let g = s
                        .drop_graduations
                        .get_mut(&asset)
                        .expect("drop graduation present");
                    g.stage = GradStage::AuctionReveal;
                    fx.push(Effect::GradAuctionOpened {
                        asset,
                        stage: GradStage::AuctionReveal,
                        f_trigger: g.current_f_trigger,
                        budget: g.auction_budget,
                    });
                }
            }
            GradStage::AuctionReveal => {
                if s.epoch >= grad.reveal_end_epoch {
                    clear_graduation_auction(s, asset, fx);
                }
            }
            GradStage::Graduated => {}
        }
    }
}

fn unlock_drop(s: &mut State, asset: SpotAsset, who: AccountId, amount: Amount) {
    if amount == 0 {
        return;
    }
    match asset {
        SpotAsset::Edge => crate::house::unlock_edge_from_ve(s, who, amount),
        SpotAsset::Biz(b) => crate::biz::unlock_units_from_ve(s, b, who, amount),
    }
}

fn ceil_mul_div_256(a: Amount, b: Amount, d: Amount) -> Option<Amount> {
    let (hi, lo) = mul_wide(a, b);
    let (q, rem) = div_rem_wide(hi, lo, d)?;
    if rem > 0 {
        q.checked_add(1)
    } else {
        Some(q)
    }
}

/// Applies the US-Treasury-style per-wallet fill cap (`floor(max_wallet_mine * PRICE_ONE / px)`).
fn capped_qty(qty: Amount, px: Amount, max_wallet_mine: Amount) -> Amount {
    if max_wallet_mine == 0 {
        return qty;
    }
    let cap = checked_mul_div(max_wallet_mine, PRICE_ONE, px).unwrap_or(Amount::MAX);
    qty.min(cap)
}

/// Computes `sum_i ceil(capped_qty(q_i, px, max_wallet_mine) * px / PRICE_ONE)` without overflow.
fn capped_cost_at_price(
    asks: &[(Amount, AccountId, Amount)],
    px: Amount,
    max_wallet_mine: Amount,
) -> Option<Amount> {
    let mut sum: Amount = 0;
    for &(_ask_px, _acct, qty) in asks {
        let q_eff = capped_qty(qty, px, max_wallet_mine);
        let cost = ceil_mul_div_256(q_eff, px, PRICE_ONE)?;
        sum = sum.checked_add(cost)?;
    }
    Some(sum)
}

/// Computes exact integer Herfindahl-Hirschman Index `floor(10_000 * sum(q_i^2) / (sum q_i)^2)`
/// in pure 256-bit arithmetic with zero floating-point math.
pub fn compute_hhi_bps(fills: &[(AccountId, Amount)]) -> u16 {
    let mut q_star: Amount = 0;
    let mut sum_sq: (u128, u128) = (0, 0);
    for &(_, q) in fills {
        if q == 0 {
            continue;
        }
        q_star = q_star.saturating_add(q);
        sum_sq = add_wide(sum_sq, mul_wide(q, q));
    }
    if q_star == 0 {
        return BPS as u16;
    }
    let denom = mul_wide(q_star, q_star);
    let (lo_hi, lo_lo) = mul_wide(sum_sq.1, BPS);
    let hi_prod = mul_wide(sum_sq.0, BPS);
    if hi_prod.0 != 0 {
        return BPS as u16;
    }
    let Some(num_hi) = hi_prod.1.checked_add(lo_hi) else {
        return BPS as u16;
    };
    let num = (num_hi, lo_lo);

    let mut lo = 0u16;
    let mut hi = BPS as u16;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let m = u128::from(mid);
        let d_lo = mul_wide(denom.1, m);
        let d_hi = mul_wide(denom.0, m);
        let fits = if d_hi.0 != 0 {
            false
        } else if let Some(prod_hi) = d_hi.1.checked_add(d_lo.0) {
            cmp_wide((prod_hi, d_lo.1), num) != core::cmp::Ordering::Greater
        } else {
            false
        };
        if fits {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

fn forfeit_commit_bond(s: &mut State, asset: SpotAsset, bond: Amount) {
    if bond == 0 {
        return;
    }
    let overflow = if let Some(g) = s.drop_graduations.get_mut(&asset) {
        let room = g.auction_budget.saturating_sub(g.grad_escrow_mine);
        let to_escrow = bond.min(room);
        g.grad_escrow_mine = add(g.grad_escrow_mine, to_escrow);
        bond - to_escrow
    } else {
        bond
    };
    if overflow > 0 {
        s.rule_add(RuleAccount::GraduationTreasury, overflow);
    }
}

fn settle_commits_on_rollover(s: &mut State, asset: SpotAsset) {
    let slash_bps = s
        .drop_graduations
        .get(&asset)
        .map_or(DEFAULT_UNREVEALED_SLASH_BPS, |g| g.unrevealed_slash_bps);
    let accounts: Vec<AccountId> = s
        .grad_commits
        .keys_in_range(&(asset, AccountId([0u8; 32])), &(asset, AccountId([0xffu8; 32])), usize::MAX)
        .into_iter()
        .map(|(_, who)| who)
        .collect();
    let mut burned: Amount = 0;
    let mut forfeited_bonds: Amount = 0;
    for who in accounts {
        let Some(rec) = s.grad_commits.remove(&(asset, who)) else {
            continue;
        };
        let mut unlock = rec.locked_qty;
        if !rec.revealed {
            if unlock > 0 {
                let slash = part(unlock, u32::from(slash_bps));
                burned = add(burned, slash);
                unlock = sub(unlock, slash);
            }
            forfeited_bonds = add(forfeited_bonds, rec.bond_mine);
        } else if rec.bond_mine > 0 {
            s.credit(who, rec.bond_mine);
        }
        unlock_drop(s, asset, who, unlock);
    }
    if let Some(g) = s.drop_graduations.get_mut(&asset) {
        g.burned_drop = add(g.burned_drop, burned);
        g.escrowed_drop = 0;
        g.commit_count = 0;
    }
    forfeit_commit_bond(s, asset, forfeited_bonds);
}

fn rollback_to_earn_only(s: &mut State, asset: SpotAsset, fx: &mut Vec<Effect>) {
    settle_commits_on_rollover(s, asset);
    let g = s
        .drop_graduations
        .get_mut(&asset)
        .expect("drop graduation present");
    g.rollover_count = g.rollover_count.saturating_add(1);
    // V4.2 R6: cap rollover threshold growth at `MAX_ROLLOVER_STEPS` (`4` steps => `<= 2x` base).
    let steps = g.rollover_count.min(MAX_ROLLOVER_STEPS);
    let extra = part(
        g.base_f_trigger,
        u32::from(g.rollover_step_bps).saturating_mul(steps),
    );
    g.current_f_trigger = add(g.base_f_trigger, extra);
    g.commit_end_epoch = 0;
    g.reveal_end_epoch = 0;
    g.stage = GradStage::EarnOnly;
    let new_f_trigger = g.current_f_trigger;
    let rollover_count = g.rollover_count;
    fx.push(Effect::GradAuctionRolledOver {
        asset,
        new_f_trigger,
        rollover_count,
    });
}

/// Phase 3 & 4 clearing: deterministic uniform-price reverse Treasury auction with `15%`
/// per-wallet award cap, `K_min`, exact integer `HHI`, `P_max`, and zero-drift `SpotPool` seeding.
pub fn clear_graduation_auction(s: &mut State, asset: SpotAsset, fx: &mut Vec<Effect>) {
    let Some(grad) = s.drop_graduations.get(&asset).copied() else {
        return;
    };
    if grad.stage != GradStage::AuctionReveal {
        return;
    }

    let treasury = s.rule_balance(RuleAccount::GraduationTreasury);
    let (b_budget, treasury_match) =
        effective_auction_budget(grad.grad_escrow_mine, grad.auction_budget, treasury);
    if b_budget < MIN_INITIAL_MINE_SEED {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    let commit_keys = s.grad_commits.keys_in_range(
        &(asset, AccountId([0u8; 32])),
        &(asset, AccountId([0xffu8; 32])),
        usize::MAX,
    );
    let mut valid_asks: Vec<(Amount, AccountId, Amount)> = Vec::new();
    for (a, who) in commit_keys {
        if let Some(rec) = s.grad_commits.get(&(a, who)) {
            if rec.revealed
                && rec.ask_price >= grad.p_min
                && rec.ask_price <= grad.p_max
                && rec.locked_qty > 0
            {
                valid_asks.push((rec.ask_price, who, rec.locked_qty));
            }
        }
    }

    if (valid_asks.len() as u32) < grad.k_min {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    // Canonical deterministic sort: (ask_price ASC, AccountId ASC).
    valid_asks.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    // Group into distinct price levels.
    let mut level_ranges: Vec<(Amount, usize, usize)> = Vec::new();
    for (idx, &(px, _, _)) in valid_asks.iter().enumerate() {
        match level_ranges.last_mut() {
            Some((last_px, _, end)) if *last_px == px => {
                *end = idx + 1;
            }
            _ => level_ranges.push((px, idx, idx + 1)),
        }
    }

    let max_wallet_mine = if grad.max_award_bps > 0 {
        part(b_budget, u32::from(grad.max_award_bps))
    } else {
        0
    };

    // V4.2 R6: O(N log N) binary search over distinct price levels (replaces O(N^2) prefix scan).
    // `capped_cost_at_price(&valid_asks[..end], px, max_wallet_mine)` is monotonically non-decreasing
    // with `l_idx` because adding asks and raising `px` only increase or preserve each ask's capped cost.
    let mut l_star: Option<usize> = None;
    let mut lo_lvl: usize = 0;
    let mut hi_lvl: usize = level_ranges.len();
    while lo_lvl < hi_lvl {
        let mid = lo_lvl + (hi_lvl - lo_lvl) / 2;
        let (px, _, end) = level_ranges[mid];
        if capped_cost_at_price(&valid_asks[..end], px, max_wallet_mine)
            .is_some_and(|cost| cost <= b_budget)
        {
            l_star = Some(mid);
            lo_lvl = mid + 1;
        } else {
            hi_lvl = mid;
        }
    }

    let mut fills: Vec<(AccountId, Amount)> = Vec::new();
    let clearing_px: Amount;

    if l_star == Some(level_ranges.len() - 1) {
        // Case 1 (V4.2 R6): whole revealed book fits inside budget — clear at budget-implied
        // `min(highest_ask, b_budget / total_qty)` rather than blindly clearing at max submitted ask.
        let highest_ask = level_ranges[level_ranges.len() - 1].0;
        let total_qty = valid_asks.iter().fold(0u128, |acc, &(_, _, q)| add(acc, q));
        let budget_implied = checked_mul_div(b_budget, PRICE_ONE, total_qty).unwrap_or(highest_ask);
        clearing_px = highest_ask.min(budget_implied);
        for &(ask_px, acct, qty) in &valid_asks {
            if ask_px <= clearing_px {
                let q = capped_qty(qty, clearing_px, max_wallet_mine);
                if q > 0 {
                    fills.push((acct, q));
                }
            }
        }
    } else {
        let next_idx = l_star.map_or(0, |l_idx| l_idx + 1);
        let (next_px, next_start, next_end) = level_ranges[next_idx];
        let infra_slice = l_star.map_or(&[][..], |l_idx| &valid_asks[..level_ranges[l_idx].2]);
        let infra_cost_at_next = capped_cost_at_price(infra_slice, next_px, max_wallet_mine);

        if infra_cost_at_next.is_some_and(|c| c < b_budget) {
            // Case 2A: marginal level clears partially pro-rata at `P* = next_px`.
            clearing_px = next_px;
            let mut infra_qty: Amount = 0;
            for &(_px, acct, qty) in infra_slice {
                let q = capped_qty(qty, clearing_px, max_wallet_mine);
                if q > 0 {
                    fills.push((acct, q));
                    infra_qty = add(infra_qty, q);
                }
            }
            let q_max_total = checked_mul_div(b_budget, PRICE_ONE, clearing_px).unwrap_or(0);
            let rem_budget_qty = q_max_total.saturating_sub(infra_qty);

            let marg_slice = &valid_asks[next_start..next_end];
            let mut marg_eff: Vec<(AccountId, Amount)> = Vec::with_capacity(marg_slice.len());
            let mut marg_sum: Amount = 0;
            for &(_px, acct, qty) in marg_slice {
                let q = capped_qty(qty, clearing_px, max_wallet_mine);
                if q > 0 {
                    marg_eff.push((acct, q));
                    marg_sum = add(marg_sum, q);
                }
            }
            let q_marg = marg_sum.min(rem_budget_qty);
            if q_marg > 0 && marg_sum > 0 {
                let mut base_fills: Vec<(AccountId, Amount, Amount)> =
                    Vec::with_capacity(marg_eff.len());
                let mut allocated: Amount = 0;
                for (acct, eff_q) in marg_eff {
                    let f_i = checked_mul_div(eff_q, q_marg, marg_sum).unwrap_or(0);
                    allocated = add(allocated, f_i);
                    base_fills.push((acct, f_i, eff_q));
                }
                let mut dust = q_marg.saturating_sub(allocated);
                for (acct, f_i, eff_q) in base_fills {
                    let extra = if dust > 0 && f_i < eff_q {
                        dust -= 1;
                        1
                    } else {
                        0
                    };
                    let tot_i = add(f_i, extra);
                    if tot_i > 0 {
                        fills.push((acct, tot_i));
                    }
                }
            }
        } else {
            // Case 2B: budget kink sits between `P_{l_star}` and `next_px`; binary search the
            // largest uniform clearing price where inframarginal capped costs stay `<= b_budget`.
            let Some(l_idx) = l_star else {
                rollback_to_earn_only(s, asset, fx);
                return;
            };
            let mut lo = level_ranges[l_idx].0;
            let mut hi = next_px.min(grad.p_max);
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                if capped_cost_at_price(infra_slice, mid, max_wallet_mine)
                    .is_some_and(|c| c <= b_budget)
                {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            clearing_px = lo;
            for &(_px, acct, qty) in infra_slice {
                let q = capped_qty(qty, clearing_px, max_wallet_mine);
                if q > 0 {
                    fills.push((acct, q));
                }
            }
        }
    }

    if clearing_px < grad.p_min || clearing_px > grad.p_max {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    fills.sort_by_key(|a| a.0);
    let q_total_fills: Amount = fills.iter().fold(0u128, |acc, &(_, q)| add(acc, q));
    // V4.2 R6: K_min >= 10 material fill gate — count only fills >= 1% of Q* (`q * 100 >= Q*`),
    // blocking the 4-whale + 6-dust bypass.
    let material_winners = fills
        .iter()
        .filter(|&&(_, q)| {
            q > 0 && cmp_wide(mul_wide(q, 100), (0, q_total_fills)) != core::cmp::Ordering::Less
        })
        .count() as u32;
    if material_winners < grad.k_min {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    let hhi_bps = compute_hhi_bps(&fills);
    if hhi_bps > grad.hhi_max_bps {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    let mut q_star: Amount = 0;
    let mut total_mine_paid: Amount = 0;
    let mut payouts: Vec<(AccountId, Amount, Amount)> = Vec::with_capacity(fills.len());
    for &(acct, q_sold) in &fills {
        let Some(mine_out) = checked_mul_div(q_sold, clearing_px, PRICE_ONE) else {
            rollback_to_earn_only(s, asset, fx);
            return;
        };
        q_star = add(q_star, q_sold);
        total_mine_paid = add(total_mine_paid, mine_out);
        payouts.push((acct, q_sold, mine_out));
    }

    let Some(amm_mine) = ceil_mul_div_256(q_star, clearing_px, PRICE_ONE) else {
        rollback_to_earn_only(s, asset, fx);
        return;
    };

    let min_req_spend = part(b_budget, u32::from(grad.fill_min_bps));
    if total_mine_paid < min_req_spend
        || total_mine_paid > b_budget
        || amm_mine > b_budget
        || amm_mine < MIN_INITIAL_MINE_SEED
        || q_star < MIN_INITIAL_TOKEN_SEED
    {
        rollback_to_earn_only(s, asset, fx);
        return;
    }
    let total_spent = add(total_mine_paid, amm_mine);
    if total_spent > add(grad.grad_escrow_mine, treasury_match) {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    let lp_total = isqrt_product(amm_mine, q_star);
    if lp_total <= MINIMUM_LIQUIDITY {
        rollback_to_earn_only(s, asset, fx);
        return;
    }

    // All dispersion and depth gates passed: settle commits atomically and seed the `SpotPool`.
    let commit_accounts: Vec<AccountId> = s
        .grad_commits
        .keys_in_range(&(asset, AccountId([0u8; 32])), &(asset, AccountId([0xffu8; 32])), usize::MAX)
        .into_iter()
        .map(|(_, who)| who)
        .collect();
    let mut burned_now: Amount = 0;
    let mut forfeited_bonds: Amount = 0;
    for who in commit_accounts {
        let Some(rec) = s.grad_commits.remove(&(asset, who)) else {
            continue;
        };
        if !rec.revealed {
            let slash = part(rec.locked_qty, u32::from(grad.unrevealed_slash_bps));
            burned_now = add(burned_now, slash);
            forfeited_bonds = add(forfeited_bonds, rec.bond_mine);
            unlock_drop(s, asset, who, sub(rec.locked_qty, slash));
        } else {
            if rec.bond_mine > 0 {
                s.credit(who, rec.bond_mine);
            }
            let sold = payouts
                .binary_search_by_key(&who, |(acct, _, _)| *acct)
                .map_or(0, |i| payouts[i].1);
            unlock_drop(s, asset, who, sub(rec.locked_qty, sold));
        }
    }
    if forfeited_bonds > 0 {
        s.rule_add(RuleAccount::GraduationTreasury, forfeited_bonds);
    }

    // V4 Guard A: fund clearing payouts + AMM seed from organic `grad_escrow_mine` first, drawing
    // at most `treasury_match <= 40% * grad_escrow_mine` from `GraduationTreasury`.
    let treasury_spent = total_spent.saturating_sub(grad.grad_escrow_mine);
    let escrow_spent = sub(total_spent, treasury_spent);
    if treasury_spent > 0 {
        s.rule_sub(RuleAccount::GraduationTreasury, treasury_spent);
    }
    let g = s
        .drop_graduations
        .get_mut(&asset)
        .expect("drop graduation present");
    g.grad_escrow_mine = sub(g.grad_escrow_mine, escrow_spent);

    for (acct, _q_sold, mine_out) in &payouts {
        if *mine_out > 0 {
            s.credit(*acct, *mine_out);
        }
    }

    // Route any unspent Phase-1 escrow excess cleanly into `veDROP` (or `veMINE` if no `StakeToken`).
    let leftover_escrow = {
        let g = s
            .drop_graduations
            .get_mut(&asset)
            .expect("drop graduation present");
        g.escrowed_drop = 0;
        g.commit_count = 0;
        g.burned_drop = add(g.burned_drop, burned_now);
        g.grad_escrow_bps_rem = 0;
        let excess = g.grad_escrow_mine;
        g.grad_escrow_mine = 0;
        excess
    };
    if leftover_escrow > 0 {
        let target_tok = stake_token_of(asset).unwrap_or(StakeToken::Mine);
        let stream_epochs = s.params.ve_stream_epochs;
        let mut pool = s.ve_pools.get(&target_tok).copied().unwrap_or_default();
        crate::fee_router::credit_ve_bucket(&mut pool, leftover_escrow, stream_epochs);
        s.ve_pools.insert(target_tok, pool);
    }

    // Flip `transferable = true` and seed the protocol-owned constant-product AMM (`P_spot(0) == P*`).
    if let SpotAsset::Biz(b) = asset {
        if let Some(p) = s.biz_pools.get_mut(&b) {
            p.manifest.ownership_asset.transferable = true;
        }
    }
    let fee_bps = s.params.swap_fee_bps.min(MAX_FEE_BPS);
    let holder_fee_bps = fee_bps / 2;
    let locked_lp = sub(lp_total, MINIMUM_LIQUIDITY);
    s.spot_pools.insert(
        asset,
        SpotPool {
            mine_reserve: amm_mine,
            token_reserve: q_star,
            lp_supply: lp_total,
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
            last_twap_price: clearing_px,
            lp_reward_index: 0,
            lp_reward_reserve: 0,
            lp_eligible_shares: 0,
        },
    );
    s.spot_lp
        .insert((asset, PROTOCOL_LOCKED_LP_ACCOUNT), locked_lp);

    let g = s
        .drop_graduations
        .get_mut(&asset)
        .expect("drop graduation present");
    g.stage = GradStage::Graduated;
    g.clearing_price = clearing_px;
    g.cleared_tokens = q_star;
    g.cleared_mine = total_mine_paid;

    fx.push(Effect::GradAuctionCleared {
        asset,
        clearing_price: clearing_px,
        tokens_acquired: q_star,
        mine_paid: total_mine_paid,
        amm_mine_seeded: amm_mine,
        distinct_winners: payouts.len() as u32,
        hhi_bps,
    });
}
