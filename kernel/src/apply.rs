//! The transition function. One block in, one state out, and nothing else: no clock but the
//! block's time, no randomness but the block's beacon, no I/O.

use crate::effect::{Effect, Refusal};
use crate::input::{BlockInputs, ChainInput, Change, Item, Signed, TableInput, Tx, TxBody};
use crate::keys::{self, Cost, Counted};
use crate::num::{add, Amount};
use crate::state::{BridgeIssuerMode, Instructions, Notice, State};
use crate::types::{
    AccountId, Asset, AssetId, BusinessId, Lobby, Owner, PlaceHolder, RuleAccount, SpotAsset,
    TableId,
};
use crate::{day, forward, instruct, market, mining, owners, spot, staking, tables};

/// Applies one block to a state and returns the new state with what the block did.
///
/// This is the whole kernel: everything that can move MINE or Embers happens inside this call,
/// and the result depends on nothing but the two arguments. It never fails. A block with the wrong
/// height or a time before the last block's is refused whole and the state comes back unchanged;
/// an item that breaks a rule is refused alone and the rest of the block goes on.
///
/// In debug builds every invariant in `invariants` is checked on the way out, and a breach stops
/// the process.
pub fn apply(state: &State, inputs: &BlockInputs) -> (State, Vec<Effect>) {
    apply_with_max_version(state, inputs, crate::state::MAX_SUPPORTED_RULES_VERSION)
}

/// Applies one block under an explicit upper bound on supported rules versions.
///
/// Production callers use [`apply`], which pins `max_supported_version` to
/// [`crate::state::MAX_SUPPORTED_RULES_VERSION`]. Tests use this entry point to exercise
/// deterministic activation of a future rules version alongside refusal on an older binary.
pub fn apply_with_max_version(
    state: &State,
    inputs: &BlockInputs,
    max_supported_version: u32,
) -> (State, Vec<Effect>) {
    let mut next = state.clone();
    let effects = apply_in_place_with_max_version(&mut next, inputs, max_supported_version);
    (next, effects)
}

/// `apply`, changing the state where it stands. The node uses this to avoid copying the state.
pub fn apply_in_place(s: &mut State, inputs: &BlockInputs) -> Vec<Effect> {
    apply_in_place_with_max_version(s, inputs, crate::state::MAX_SUPPORTED_RULES_VERSION)
}

fn apply_in_place_with_max_version(
    s: &mut State,
    inputs: &BlockInputs,
    max_supported_version: u32,
) -> Vec<Effect> {
    #[cfg(all(debug_assertions, not(kani)))]
    let before = s.clone();
    let effects = step_with_max_version(s, inputs, max_supported_version);
    #[cfg(all(debug_assertions, not(kani)))]
    if let Err(breach) = crate::invariants::check_block(&before, s, &effects) {
        panic!(
            "kernel invariant broken at height {}: {breach:?}",
            inputs.height
        );
    }
    effects
}

/// One leaf of the kernel's state: a key of one of its keyed collections, or everything that is
/// not kept by key. These are the leaves the node hashes into its state root
/// (`docs/build/NODE.md`, section 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// An account, in `State::accounts`.
    Account(AccountId),
    /// Custody state for one account.
    Custody(AccountId),
    /// An account's mining shares of an hour not yet final, in `State::shares`.
    Share(u64, AccountId),
    /// A held buy-in, in `State::holds`.
    Hold(Lobby, AccountId),
    /// A seated table, in `State::tables`.
    Table(TableId),
    /// A delegation, in `State::sessions`.
    Session(AccountId),
    /// An account's session keys, in `State::keys`.
    Keys(AccountId),
    /// A stake, in `State::stakes`.
    Stake(AccountId),
    /// A waiting swap, in `State::waiting`.
    Waiting(AccountId),
    /// What an account played today, in `State::revenue.played_today`.
    PlayedToday(AccountId),
    /// What an account played on closed days not yet paid, in `State::revenue.played_closed`.
    PlayedClosed(AccountId),
    /// The forward on MINE's launch price and the rewards not yet paid: `State::forward` and
    /// `State::rewards`.
    Forward,
    /// An account's shares of the forward, in `State::positions`.
    Position(AccountId),
    /// A settled contract of the forward that still has positions to pay, in `State::settled`.
    Settled(u32),
    /// A queued NDF house winner, in `State::fwd_queue`.
    FwdQueue(u64),
    /// An open NDF house obligation, in `State::fwd_obligations`.
    FwdObligation(u64),
    /// The house bank, `State::house`.
    HouseBank,
    /// An open house book, in `State::house_rounds`.
    HouseRound(u64),
    /// An open shared round, in `State::house_shared`.
    HouseShared(u64),
    /// A queued winner, in `State::house_queue`.
    HouseQueue(u64),
    /// A table's open exposure, in `State::house_tables`.
    HouseTable(crate::types::GameId),
    /// An account's EDGE, in `State::house_edge`.
    HouseEdge(AccountId),
    /// EDGE pending by its finalization day, in `State::house_pending`.
    HousePending(u64),
    /// The index after a day's close, in `State::house_closes`.
    HouseClose(u64),
    /// A game's jackpot pool, in `State::house_pools`.
    HousePool(crate::types::GameId),
    /// An account's casino day, in `State::house_days`.
    HouseDay(AccountId),
    /// The Hearth, `State::hearth`.
    Hearth,
    /// A business pool's ledger and manifest, in `State::biz_pools`.
    BizPool(crate::types::BusinessId),
    /// An open obligation, in `State::biz_obligations`.
    BizObligation(crate::types::BusinessId, u64),
    /// An unfunded claim, in `State::biz_queue`.
    BizQueue(crate::types::BusinessId, u64),
    /// A funded claim, in `State::biz_claims`.
    BizClaim(crate::types::BusinessId, u64),
    /// An account's holding in a pool, in `State::biz_accounts`.
    BizAccount(crate::types::BusinessId, AccountId),
    /// Units pending eligibility, in `State::biz_pending`.
    BizPending(crate::types::BusinessId, u64),
    /// The index after a close, in `State::biz_closes`.
    BizClose(crate::types::BusinessId, u64),
    /// A product's entry, in `State::biz_products`.
    BizProduct(crate::types::BusinessId, crate::types::ProductId),
    /// A product's open worst case, in `State::biz_exposure`.
    BizExposure(crate::types::BusinessId, crate::types::ProductId),
    /// A payee's unpaid fees, in `State::biz_payables`.
    BizPayable(crate::types::BusinessId, crate::biz::PayeeRef),
    /// A receipt, in `State::biz_receipts`.
    BizReceipt(crate::biz::ReceiptKey),
    /// A product's window bucket, in `State::biz_windows`.
    BizWindow(crate::types::BusinessId, crate::types::ProductId, u64),
    /// A PERP listing's rules and aggregates, in `State::perp_markets`.
    PerpMarket(crate::types::ProductId),
    /// A PERP position's product leaf, in `State::perp_positions`.
    PerpPosition(crate::types::BusinessId, u64),
    /// A PERP position's liquidation index row, in `State::perp_open`.
    PerpOpen(crate::types::ProductId, u32, u8, crate::num::Amount, u64),
    /// A match's rake sums and records, in `State::biz_matches`.
    BizMatch(crate::types::BusinessId, crate::types::ProductId, u64),
    /// The singleton MEME market leaf.
    MemeMarket,
    /// A balance of the traded MEME launch coin.
    MemeHolder(AccountId),
    /// A curated ART release leaf, in `State::art_releases`.
    ArtRelease(u32),
    /// A serialized ART edition leaf, in `State::art_tokens`.
    ArtToken(u32, u32),
    /// An on-chain ART release script metadata leaf, in `State::art_release_scripts`.
    ArtReleaseScript(u32),
    /// One chunk of an on-chain ART release script bundle, in `State::art_release_script_chunks`.
    ArtReleaseScriptChunk(u32, u32),
    /// An on-chain ART dependency library leaf, in `State::art_dependencies`.
    ArtDependency(u32),
    /// One chunk of an on-chain ART dependency library, in `State::art_dep_chunks`.
    ArtDependencyChunk(u32, u32),
    /// A drop-token spot pool, in `State::spot_pools`.
    SpotPool(crate::types::SpotAsset),
    /// An account's LP shares in a spot pool, in `State::spot_lp`.
    SpotLp(crate::types::SpotAsset, AccountId),
    /// An account's permissionless LP reward state in `State::spot_lp_rewards`.
    SpotLpReward(crate::types::SpotAsset, AccountId),
    /// A resting limit order on a spot pool, in `State::spot_limits`.
    SpotLimit(crate::types::SpotAsset, AccountId),
    /// The rule-bound market-maker rebalancing guard, `State::mm_guard` (leaf `kG`).
    MmGuard,
    /// An external/bridged asset balance, in `State::external_balances` (leaf `kB`).
    ExternalBalance(AccountId, AssetId),
    /// Global bridge state, `State::bridge` (leaf `kX`).
    Bridge,
    /// A validator economic bond, in `State::validator_bonds` (leaf `kY`).
    ValidatorBond(AccountId),
    /// An external oracle price feed, in `State::oracle_feeds` (leaf `kF`).
    OracleFeed(u32),
    /// A 256-serial word of the ART burn bitmap, in `State::art_burn_bitmap` (leaf `ka\x03`).
    ArtBurnBitmap(u32, u32),
    /// A 4 KiB bitset nullifier page of the D-437 loss-claim airdrop, in `State::loss_claim_nullifiers`.
    LossClaimNullifier(u16),
    /// The D-437 Season 1 1-year linear points-farming state leaf, `State::season1_points` (leaf `kL\x02`).
    Season1Points,
    /// A 4 KiB bitset nullifier page of the D-437 Season 1 points pool, in `State::season1_points_nullifiers` (leaf `kL\x03`).
    Season1PointsNullifier(u16),
    /// A unified vote-escrow token pool, in `State::ve_pools` (D-495).
    VePool(crate::types::StakeToken),
    /// A unified vote-escrow position, in `State::ve_locks` (D-495).
    VeLock(crate::types::StakeToken, AccountId),
    /// A scheduled vote-escrow epoch delta, in `State::ve_epoch_deltas` (`FR24-035`).
    VeEpochDelta(crate::types::StakeToken, u64),
    /// A ref-counted vote-escrow epoch snapshot, in `State::ve_epoch_snapshots` (`FR24-035`).
    VeEpochSnapshot(crate::types::StakeToken, u64),
    /// Shared protocol quoting vault state, `State::quoting_vault` (leaf `kVg`).
    QuotingVault,
    /// Per-market protocol vault cap and PnL, in `State::vault_markets` (leaf `kVm`).
    VaultMarket(crate::quoting_vault::QuotedMarket),
    /// Unified D-495 fee split ledger by product, in `State::fee_splits` (leaf `kVf`).
    FeeSplit(crate::fee_split::FeeProduct),
    /// Operator-free HIP-2 SPOT ladder, in `State::spot_ladders` (leaf `kVl`).
    SpotLadder(crate::types::SpotAsset),
    /// External maker's resting two-sided SPOT quote, in `State::spot_quotes` (leaf `kVq`).
    SpotQuote(crate::types::SpotAsset, AccountId),
    /// Per-epoch maker depth rebate score, in `State::maker_scores` (leaf `kVs`).
    MakerScore(AccountId),
    /// NDF VWAP and open-interest guard, `State::ndf_guard` (leaf `kVn`).
    NdfGuard,
    /// Curated ODDS v1 binary order-book market, in `State::odds_markets` (leaf `kDm`).
    OddsMarket(u32),
    /// Resting limit order on an ODDS v1 book, in `State::odds_orders` (leaf `kDo`).
    OddsOrder(u32, u64),
    /// Account share position on an ODDS v1 market, in `State::odds_positions` (leaf `kDp`).
    OddsPosition(u32, AccountId),
    /// Dated ODDS v1 season standings, in `State::odds_seasons` (leaf `kDs`).
    OddsSeason(u32),
    /// Per-drop graduation state machine, in `State::drop_graduations` (leaf `kGr`).
    DropGraduation(crate::types::SpotAsset),
    /// Sealed reverse-auction ask commitment, in `State::grad_commits` (leaf `kGc`).
    GradCommit(crate::types::SpotAsset, AccountId),
    /// Active canonical `07 MEME` ticker English auction, in `State::meme_auctions` (leaf `kMa`).
    MemeAuction(crate::meme_curve::TickerKey),
    /// Graduated canonical `07 MEME` ticker curve market, in `State::meme_tickers` (leaf `kMt`).
    MemeTicker(crate::meme_curve::TickerKey),
    /// Canonical `07 MEME` ticker token balance, in `State::meme_ticker_holders` (leaf `kMh`).
    MemeTickerHolder(crate::meme_curve::TickerKey, AccountId),
    /// Everything else: the clock, the supply, the rule-bound accounts, the parameters, the
    /// latches, the pool, the bank, the day's sums, the ladder, the notices and the sets. The
    /// height is among them, so every block that is not refused whole changes this leaf.
    Globals,
}

/// `apply_in_place`, also returning the leaves the block changed: exactly the keys whose value
/// after the block is not what it was before, in order. A key that was changed and changed back,
/// or made and removed, inside the block is not among them. The node rehashes these and nothing
/// else (`docs/build/NODE.md`, section 4).
///
/// The cost is a copy of each value the block touches, at its first touch. The rules that walk a
/// whole collection (the stakes that are due at a day's start, the last batch) touch all of it.
pub fn apply_tracked(s: &mut State, inputs: &BlockInputs) -> (Vec<Effect>, Vec<Key>) {
    s.accounts.record();
    s.custody.record();
    s.shares.record();
    s.holds.record();
    s.tables.record();
    s.sessions.record();
    s.keys.record();
    s.stakes.record();
    s.waiting.record();
    s.revenue.played_today.record();
    s.revenue.played_closed.record();
    s.positions.record();
    s.settled.record();
    s.fwd_queue.record();
    s.fwd_obligations.record();
    s.house_rounds.record();
    s.house_shared.record();
    s.house_queue.record();
    s.house_tables.record();
    s.house_edge.record();
    s.house_pending.record();
    s.house_closes.record();
    s.house_pools.record();
    s.house_days.record();
    s.biz_pools.record();
    s.biz_obligations.record();
    s.biz_queue.record();
    s.biz_claims.record();
    s.biz_accounts.record();
    s.biz_pending.record();
    s.biz_closes.record();
    s.biz_products.record();
    s.biz_exposure.record();
    s.biz_payables.record();
    s.biz_receipts.record();
    s.biz_windows.record();
    s.perp_markets.record();
    s.perp_positions.record();
    s.perp_open.record();
    s.biz_matches.record();
    s.meme_markets.record();
    s.meme_holders.record();
    s.art_releases.record();
    s.art_tokens.record();
    s.art_release_scripts.record();
    s.art_release_script_chunks.record();
    s.art_dependencies.record();
    s.art_dep_chunks.record();
    s.spot_pools.record();
    s.spot_lp.record();
    s.spot_lp_rewards.record();
    s.spot_limits.record();
    s.external_balances.record();
    s.validator_bonds.record();
    s.oracle_feeds.record();
    s.art_burn_bitmap.record();
    s.loss_claim_nullifiers.record();
    s.season1_points_nullifiers.record();
    s.ve_pools.record();
    s.ve_locks.record();
    s.ve_epoch_deltas.record();
    s.ve_epoch_snapshots.record();
    s.vault_markets.record();
    s.fee_splits.record();
    s.spot_ladders.record();
    s.spot_quotes.record();
    s.maker_scores.record();
    s.odds_markets.record();
    s.odds_orders.record();
    s.odds_positions.record();
    s.odds_seasons.record();
    s.drop_graduations.record();
    s.grad_commits.record();
    s.meme_auctions.record();
    s.meme_tickers.record();
    s.meme_ticker_holders.record();
    let house_was = s.house;
    let hearth_was = s.hearth;
    let forward_was = (s.forward.clone(), s.rewards);
    let mm_guard_was = s.mm_guard.clone();
    let bridge_was = s.bridge;
    let quoting_vault_was = s.quoting_vault;
    let ndf_guard_was = s.ndf_guard.clone();
    let season1_points_was = s.season1_points;
    let effects = apply_in_place(s, inputs);
    let mut changed: Vec<Key> = Vec::new();
    changed.extend(s.accounts.changed().into_iter().map(Key::Account));
    changed.extend(s.custody.changed().into_iter().map(Key::Custody));
    changed.extend(
        s.shares
            .changed()
            .into_iter()
            .map(|(e, id)| Key::Share(e, id)),
    );
    changed.extend(
        s.holds
            .changed()
            .into_iter()
            .map(|(l, id)| Key::Hold(l, id)),
    );
    changed.extend(s.tables.changed().into_iter().map(Key::Table));
    changed.extend(s.sessions.changed().into_iter().map(Key::Session));
    changed.extend(s.keys.changed().into_iter().map(Key::Keys));
    changed.extend(s.stakes.changed().into_iter().map(Key::Stake));
    changed.extend(s.waiting.changed().into_iter().map(Key::Waiting));
    changed.extend(
        s.revenue
            .played_today
            .changed()
            .into_iter()
            .map(Key::PlayedToday),
    );
    changed.extend(
        s.revenue
            .played_closed
            .changed()
            .into_iter()
            .map(Key::PlayedClosed),
    );
    if forward_was != (s.forward.clone(), s.rewards) {
        changed.push(Key::Forward);
    }
    changed.extend(s.positions.changed().into_iter().map(Key::Position));
    changed.extend(s.settled.changed().into_iter().map(Key::Settled));
    changed.extend(s.fwd_queue.changed().into_iter().map(Key::FwdQueue));
    changed.extend(
        s.fwd_obligations
            .changed()
            .into_iter()
            .map(Key::FwdObligation),
    );
    if house_was != s.house {
        changed.push(Key::HouseBank);
    }
    changed.extend(s.house_rounds.changed().into_iter().map(Key::HouseRound));
    changed.extend(s.house_shared.changed().into_iter().map(Key::HouseShared));
    changed.extend(s.house_queue.changed().into_iter().map(Key::HouseQueue));
    changed.extend(s.house_tables.changed().into_iter().map(Key::HouseTable));
    changed.extend(s.house_edge.changed().into_iter().map(Key::HouseEdge));
    changed.extend(s.house_pending.changed().into_iter().map(Key::HousePending));
    changed.extend(s.house_closes.changed().into_iter().map(Key::HouseClose));
    changed.extend(s.house_pools.changed().into_iter().map(Key::HousePool));
    changed.extend(s.house_days.changed().into_iter().map(Key::HouseDay));
    if hearth_was != s.hearth {
        changed.push(Key::Hearth);
    }
    changed.extend(s.biz_pools.changed().into_iter().map(Key::BizPool));
    changed.extend(
        s.biz_obligations
            .changed()
            .into_iter()
            .map(|(b, n)| Key::BizObligation(b, n)),
    );
    changed.extend(
        s.biz_queue
            .changed()
            .into_iter()
            .map(|(b, n)| Key::BizQueue(b, n)),
    );
    changed.extend(
        s.biz_claims
            .changed()
            .into_iter()
            .map(|(b, n)| Key::BizClaim(b, n)),
    );
    changed.extend(
        s.biz_accounts
            .changed()
            .into_iter()
            .map(|(b, id)| Key::BizAccount(b, id)),
    );
    changed.extend(
        s.biz_pending
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizPending(b, p)),
    );
    changed.extend(
        s.biz_closes
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizClose(b, p)),
    );
    changed.extend(
        s.biz_products
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizProduct(b, p)),
    );
    changed.extend(
        s.biz_exposure
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizExposure(b, p)),
    );
    changed.extend(
        s.biz_payables
            .changed()
            .into_iter()
            .map(|(b, y)| Key::BizPayable(b, y)),
    );
    changed.extend(s.biz_receipts.changed().into_iter().map(Key::BizReceipt));
    changed.extend(
        s.biz_windows
            .changed()
            .into_iter()
            .map(|(b, p, w)| Key::BizWindow(b, p, w)),
    );
    changed.extend(s.perp_markets.changed().into_iter().map(Key::PerpMarket));
    changed.extend(
        s.perp_positions
            .changed()
            .into_iter()
            .map(|(b, n)| Key::PerpPosition(b, n)),
    );
    changed.extend(
        s.perp_open
            .changed()
            .into_iter()
            .map(|(m, c, sb, bound, n)| Key::PerpOpen(m, c, sb, bound, n)),
    );
    changed.extend(
        s.biz_matches
            .changed()
            .into_iter()
            .map(|(b, p, m)| Key::BizMatch(b, p, m)),
    );
    changed.extend(
        s.meme_markets
            .changed()
            .into_iter()
            .map(|_| Key::MemeMarket),
    );
    changed.extend(s.meme_holders.changed().into_iter().map(Key::MemeHolder));
    changed.extend(s.art_releases.changed().into_iter().map(Key::ArtRelease));
    changed.extend(
        s.art_tokens
            .changed()
            .into_iter()
            .map(|(r, ser)| Key::ArtToken(r, ser)),
    );
    changed.extend(
        s.art_release_scripts
            .changed()
            .into_iter()
            .map(Key::ArtReleaseScript),
    );
    changed.extend(
        s.art_release_script_chunks
            .changed()
            .into_iter()
            .map(|(r, idx)| Key::ArtReleaseScriptChunk(r, idx)),
    );
    changed.extend(
        s.art_dependencies
            .changed()
            .into_iter()
            .map(Key::ArtDependency),
    );
    changed.extend(
        s.art_dep_chunks
            .changed()
            .into_iter()
            .map(|(d, idx)| Key::ArtDependencyChunk(d, idx)),
    );
    changed.extend(s.spot_pools.changed().into_iter().map(Key::SpotPool));
    changed.extend(
        s.spot_lp
            .changed()
            .into_iter()
            .map(|(a, id)| Key::SpotLp(a, id)),
    );
    changed.extend(
        s.spot_lp_rewards
            .changed()
            .into_iter()
            .map(|(a, id)| Key::SpotLpReward(a, id)),
    );
    changed.extend(
        s.spot_limits
            .changed()
            .into_iter()
            .map(|(a, id)| Key::SpotLimit(a, id)),
    );
    changed.extend(s.ve_pools.changed().into_iter().map(Key::VePool));
    changed.extend(
        s.ve_locks
            .changed()
            .into_iter()
            .map(|(t, id)| Key::VeLock(t, id)),
    );
    changed.extend(
        s.ve_epoch_deltas
            .changed()
            .into_iter()
            .map(|(t, e)| Key::VeEpochDelta(t, e)),
    );
    changed.extend(
        s.ve_epoch_snapshots
            .changed()
            .into_iter()
            .map(|(t, e)| Key::VeEpochSnapshot(t, e)),
    );
    if mm_guard_was != s.mm_guard {
        changed.push(Key::MmGuard);
    }
    changed.extend(
        s.external_balances
            .changed()
            .into_iter()
            .map(|(id, asset)| Key::ExternalBalance(id, asset)),
    );
    if bridge_was != s.bridge {
        changed.push(Key::Bridge);
    }
    changed.extend(
        s.validator_bonds
            .changed()
            .into_iter()
            .map(Key::ValidatorBond),
    );
    changed.extend(s.oracle_feeds.changed().into_iter().map(Key::OracleFeed));
    changed.extend(
        s.art_burn_bitmap
            .changed()
            .into_iter()
            .map(|(r, w)| Key::ArtBurnBitmap(r, w)),
    );
    changed.extend(
        s.loss_claim_nullifiers
            .changed()
            .into_iter()
            .map(Key::LossClaimNullifier),
    );
    if season1_points_was != s.season1_points {
        changed.push(Key::Season1Points);
    }
    changed.extend(
        s.season1_points_nullifiers
            .changed()
            .into_iter()
            .map(Key::Season1PointsNullifier),
    );
    if quoting_vault_was != s.quoting_vault {
        changed.push(Key::QuotingVault);
    }
    changed.extend(s.vault_markets.changed().into_iter().map(Key::VaultMarket));
    changed.extend(s.fee_splits.changed().into_iter().map(Key::FeeSplit));
    changed.extend(s.spot_ladders.changed().into_iter().map(Key::SpotLadder));
    changed.extend(
        s.spot_quotes
            .changed()
            .into_iter()
            .map(|(a, id)| Key::SpotQuote(a, id)),
    );
    changed.extend(s.maker_scores.changed().into_iter().map(Key::MakerScore));
    if ndf_guard_was != s.ndf_guard {
        changed.push(Key::NdfGuard);
    }
    changed.extend(s.odds_markets.changed().into_iter().map(Key::OddsMarket));
    changed.extend(
        s.odds_orders
            .changed()
            .into_iter()
            .map(|(m, o)| Key::OddsOrder(m, o)),
    );
    changed.extend(
        s.odds_positions
            .changed()
            .into_iter()
            .map(|(m, id)| Key::OddsPosition(m, id)),
    );
    changed.extend(s.odds_seasons.changed().into_iter().map(Key::OddsSeason));
    changed.extend(
        s.drop_graduations
            .changed()
            .into_iter()
            .map(Key::DropGraduation),
    );
    changed.extend(
        s.grad_commits
            .changed()
            .into_iter()
            .map(|(a, id)| Key::GradCommit(a, id)),
    );
    changed.extend(
        s.meme_auctions
            .changed()
            .into_iter()
            .map(Key::MemeAuction),
    );
    changed.extend(s.meme_tickers.changed().into_iter().map(Key::MemeTicker));
    changed.extend(
        s.meme_ticker_holders
            .changed()
            .into_iter()
            .map(|(t, id)| Key::MemeTickerHolder(t, id)),
    );
    // A block refused whole changes nothing. Any other block moves the height.
    if !matches!(effects.as_slice(), [Effect::BlockRefused(_)]) {
        changed.push(Key::Globals);
    }
    (effects, changed)
}

/// How much of each lane a block has used.
#[derive(Default)]
struct Lanes {
    general: u32,
    play: u32,
    mining: u32,
}

/// The transition itself, without the debug check around it.
#[allow(dead_code)]
pub(crate) fn step(s: &mut State, inputs: &BlockInputs) -> Vec<Effect> {
    step_with_max_version(s, inputs, crate::state::MAX_SUPPORTED_RULES_VERSION)
}

/// Height-gated activation and dispatch by active `rules_version` (`docs/build/UPGRADES.md`).
///
/// Activation depends on the pending notice, the next height, and the parent timestamp. If the active version for this height exceeds `max_supported_version`, the
/// block is refused whole with [`Refusal::UnsupportedRulesVersion`] and state is untouched.
fn step_with_max_version(
    s: &mut State,
    inputs: &BlockInputs,
    max_supported_version: u32,
) -> Vec<Effect> {
    let mut fx = Vec::new();
    if s.height.checked_add(1) != Some(inputs.height) {
        fx.push(Effect::BlockRefused(Refusal::WrongHeight));
        return fx;
    }
    if inputs.time_ms < s.time_ms {
        fx.push(Effect::BlockRefused(Refusal::TimeWentBack));
        return fx;
    }
    let activating = s
        .pending_upgrade
        .filter(|u| u.due(inputs.height, s.time_ms));
    let active_version = activating.map_or(s.rules_version, |u| u.rules_version);
    if active_version < crate::state::INITIAL_RULES_VERSION
        || active_version > max_supported_version
    {
        fx.push(Effect::BlockRefused(Refusal::UnsupportedRulesVersion));
        return fx;
    }
    if let Some(upgrade) = activating {
        s.rules_version = upgrade.rules_version;
        // The state's layout moves with the rules: a version that brings a new schema switches
        // the encoder at the same height, so every validator writes the new leaves from here on.
        s.schema_version =
            crate::state::schema_of(upgrade.rules_version).unwrap_or(s.schema_version);
        s.pending_upgrade = None;
        fx.push(Effect::RulesActivated {
            rules_version: upgrade.rules_version,
            height: inputs.height,
        });
    }
    match active_version {
        // Version 1 rules (and future versions until specialized handlers branch here).
        1 => step_v1(s, inputs, fx),
        _ => step_v1(s, inputs, fx),
    }
}

/// Version-1 block transition logic.
fn step_v1(s: &mut State, inputs: &BlockInputs, mut fx: Vec<Effect>) -> Vec<Effect> {
    // 1. The clock. The pool's reserves as the last block left them count toward the day's average
    //    price for as long as they stood.
    let elapsed = inputs.time_ms - s.time_ms;
    if !s.ending.done {
        let r = &mut s.revenue;
        r.price_mine_today = r
            .price_mine_today
            .saturating_add(s.pool.mine.saturating_mul(elapsed as Amount));
        r.price_embers_today = r
            .price_embers_today
            .saturating_add(s.pool.embers.saturating_mul(elapsed as Amount));
    }
    s.height = inputs.height;
    s.time_ms = inputs.time_ms;
    let prev_epoch = s.epoch;
    s.epoch = s.params.epoch_at(inputs.time_ms);
    if s.params.fee_router_enabled && s.epoch > prev_epoch {
        let settled_epoch = s.epoch - 1;
        let boundary_ms = s
            .params
            .genesis_ms
            .saturating_add(s.epoch.saturating_mul(s.params.epoch_ms));
        staking::settle_epoch(s, settled_epoch, boundary_ms, &mut fx);
    }
    let today = s.params.day_of(s.epoch);
    if today > s.day {
        let (passed, from) = (today - s.day, s.day);
        s.day = today;
        day::roll(s, passed, &mut fx);
        // House mode's daily closes (EDGE-1 section 3.2), one for each day that ended.
        crate::house::closes(s, from, today, &mut fx);
    } else if !s.stake_expiries.is_empty() {
        // Bounded drain for any due stake expiries that overflowed a single 256-entry batch.
        staking::release_due(s);
    }
    // Announced changes whose epoch has come hold from this block on (GDD 10.6).
    changes_due(s, &mut fx);
    // The business pools: what time made due lands (amendments, wind-downs), and each pool's
    // closes run on its own cadence (`biz::closes`; docs/build/BUSINESS-POOL.md).
    crate::biz::closes(s, &mut fx);
    // 2. Tables that may not stay open: all of them across a gap, and any past its limit.
    tables::sweep(s, elapsed > s.params.gap_ms, &mut fx);
    // The forward's days that closed, and in a staged launch the bank's trade.
    forward::clock(s, &inputs.seed, &mut fx);
    // 3. The end of incubation, at the announced epoch or the backstop.
    if !s.ending.done && s.epoch >= s.ending_epoch() {
        market::last_batch(s, &mut fx);
        forward::end(s, &mut fx);
    }
    // 4. The hour's beacon: the bank's trade, and the hour of the day's payment.
    if let Some(beacon) = &inputs.beacon {
        if let Err(why) = market::beacon(s, beacon, &mut fx) {
            fx.push(Effect::BeaconRefused(why));
        }
    }
    // Derive this block's ART reveal/tie-break entropy from the unbiasable chain beacon
    // (`State::last_beacon`) mixed with the consensus view draw (`BlockInputs::seed`) via BLAKE3,
    // and automatically reveal a bounded slice of committed ART editions whose `reveal_height`
    // has arrived (`AUD-03`). Because `reveal_height >= mint_height + 1`, this entropy did not
    // exist when the mint committed.
    let art_entropy = crate::art::derive_beacon_entropy(&s.last_beacon, &inputs.seed);
    crate::art::reveal_due(s, &art_entropy, &mut fx);
    // Rule-bound MM rebalancing guard (D-307): runs after the forward's clock/end/beacon and
    // BEFORE `perp::clock` so manipulative moves on SPOT or NDF pools are damped before PERP
    // liquidation boundaries are evaluated.
    crate::mm_guard::clock(s, &mut fx);
    // Shared protocol quoting vault clock: refreshes HIP-2 SPOT ladders (>= 3s cadence), samples
    // two-sided maker depth, and distributes fee-funded epoch maker rebates.
    crate::quoting_vault::clock(s, &mut fx);
    // ODDS v1 clock: resolves dated season checkpoints from on-chain standings and voids markets
    // past their hard resolution deadline.
    crate::odds_book::clock(s, &mut fx);
    // The PERP product's head segment (PERP-PRODUCT §7.1): after the forward's clock, its end
    // and the bank's trade — so the mark it takes is one no item of the block could move —
    // and before the block's items, so a fill prices at the head mark the clock left.
    crate::perp::clock(s, &mut fx);
    // 5. The block's items, in the block's order.
    let mut lanes = Lanes::default();
    for (i, item) in inputs.items.iter().enumerate() {
        let done = match item {
            Item::Tx(tx) => transact(
                s,
                tx,
                Signed::Account,
                tx.signer,
                &art_entropy,
                &mut lanes,
                i as u32,
                &mut fx,
            ),
            Item::Session { key, tx } => {
                transact_for(s, *key, tx, &art_entropy, &mut lanes, i as u32, &mut fx)
            }
            Item::Owner { by, home, tx } => transact(
                s,
                tx,
                Signed::Owner(*by),
                *home,
                &art_entropy,
                &mut lanes,
                i as u32,
                &mut fx,
            ),
            Item::Table(input) => table(s, input, i as u32, &mut fx),
            Item::Mining(close) => {
                if lanes.mining >= s.params.mining_lane {
                    Err(Refusal::LaneFull)
                } else {
                    lanes.mining += 1;
                    mining::close(s, close, &mut fx)
                }
            }
            Item::Minute(minute) => {
                if lanes.mining >= s.params.mining_lane {
                    Err(Refusal::LaneFull)
                } else {
                    lanes.mining += 1;
                    mining::minute(s, minute, &mut fx)
                }
            }
            Item::Check(check) => {
                if lanes.mining >= s.params.mining_lane {
                    Err(Refusal::LaneFull)
                } else {
                    lanes.mining += 1;
                    mining::check(s, check, &mut fx)
                }
            }
            // A first check is bounded by the node's lane of answers, which carries the
            // proof it comes from, and touches one account's few open hours.
            Item::FirstCheck(first) => mining::first_check(s, first, &mut fx),
            Item::Chain(input) => chain(s, input, i as u32, &mut fx),
        };
        if let Err(why) = done {
            fx.push(Effect::Refused {
                item: i as u32,
                why,
            });
        }
    }
    // The casino's rounds that may not stay open, after the items: a round whose seed this
    // block carries settles on its outcome first (`house::sweep`).
    crate::house::sweep(s, elapsed > s.params.gap_ms, &mut fx);
    // 6. The prologue's latches.
    latch(s, &mut fx);
    // 7. The closed day's payment, at its hour.
    if s.revenue.pending && s.opened.staking && s.epoch >= day::pay_epoch(s) {
        day::pay(s, &mut fx);
    }
    // 8. Every swap of the block, at one price.
    market::clear(s, &mut fx);
    // 9. Every drop-token spot swap of the block, at one price per pool.
    spot::clear(s, &mut fx);
    // 10. Every curated ART burn, mint, and secondary P2P buy of the block, cleared uniformly once
    //     per block using BLAKE3 batch-committed tie-breaks and two-phase delayed reveal (`AUD-03`).
    crate::art::clear(s, &art_entropy, &mut fx);
    // 11. Every MEME curve buy and sell of the block, cleared at one uniform buy price and one
    //     uniform sell price (eliminating intra-block sandwiching, D-505 / D-435).
    crate::meme_curve::clear_batch(s, &mut fx);
    crate::meme_curve::clear_ticker_batch(s, &mut fx);
    // 12. 4-Phase Drop Graduation state machine (Phase 2 triggers, commit-reveal windows,
    //     Phase 3 uniform-price clearing, and Phase 4 protocol-owned SpotPool seeding).
    crate::graduation::clock(s, &mut fx);
    fx
}

/// Checks whether a staged H3 module requiring `rules_version_required` (e.g., `2` for ODDS v1
/// and on-chain MYTH) is active under `State::rules_version` (D-505).
pub fn check_h3_module_active(s: &State, rules_version_required: u32) -> Result<(), Refusal> {
    if s.rules_version < rules_version_required {
        return Err(Refusal::RulesVersionInactive);
    }
    Ok(())
}

/// Opens each part of the prologue by rule, once (GDD 9.2).
fn latch(s: &mut State, fx: &mut Vec<Effect>) {
    if !s.opened.faucet && s.rule_balance(RuleAccount::Faucet) >= s.params.faucet_opens_at {
        s.opened.faucet = true;
        fx.push(Effect::Opened(1));
    }
    if s.opened.tables_day == 0 && s.rule_balance(RuleAccount::Bots) >= s.params.tables_open_at {
        s.opened.tables_day = s.day + 1;
        fx.push(Effect::Opened(2));
    }
    if !s.opened.staking
        && s.opened.tables_day > 0
        && s.day >= s.opened.tables_day - 1 + s.params.staking_after_days
    {
        s.opened.staking = true;
        fx.push(Effect::Opened(3));
    }
}

/// The most changes that may wait at once: a notice is a release of the binary, and few run together.
const MOST_NOTICES: usize = 16;

/// Announces a change of a parameter (GDD 10.6), or schedules or cancels a height-gated rules
/// upgrade (`docs/build/UPGRADES.md`). Only the parameters `Change` names can change, and only
/// after their notice: seven days for grant counts and daily budgets, thirty for what a staker has
/// to price.
///
/// A `Change::RulesUpgrade` names the next version only (`s.rules_version + 1`) at a height at
/// least `upgrade_lead_blocks` ahead, and only while no other upgrade waits; so no one notice can
/// stop the chain sooner than a week out, or name a version no binary will ever know. Naming the
/// version already active cancels the upgrade that waits.
fn announce(
    s: &mut State,
    change: Change,
    epoch: u64,
    admin: Option<bool>,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    use crate::state::{ADMIN_DELAY_MS, RULES_NOTICE_MS};

    if let Change::RulesUpgrade {
        rules_version,
        height,
    } = change
    {
        if admin.is_none() && rules_version == s.rules_version {
            let pending = s.pending_upgrade.take().ok_or(Refusal::BadNotice)?;
            fx.push(Effect::UpgradeCancelled {
                rules_version: pending.rules_version,
                height: pending.height,
            });
            return Ok(());
        }
        let (lead_blocks, lead_ms) = match admin {
            Some(true) => (1, ADMIN_DELAY_MS),
            Some(false) => (s.params.upgrade_lead_blocks.max(1), RULES_NOTICE_MS),
            None => (s.params.upgrade_lead_blocks.max(1), 0),
        };
        let earliest = s
            .height
            .checked_add(lead_blocks)
            .ok_or(Refusal::BadNotice)?;
        let not_before_ms = if lead_ms == 0 {
            0
        } else {
            s.time_ms.checked_add(lead_ms).ok_or(Refusal::BadNotice)?
        };
        if s.pending_upgrade.is_some()
            || s.rules_version.checked_add(1) != Some(rules_version)
            || height < earliest
        {
            return Err(Refusal::BadNotice);
        }
        s.pending_upgrade = Some(crate::state::PendingUpgrade {
            rules_version,
            height,
            not_before_ms,
        });
        fx.push(Effect::UpgradeScheduled {
            rules_version,
            height,
        });
        return Ok(());
    }
    let p = &s.params;
    let (days, in_range) = match change {
        Change::FirstGrantsADay(_) | Change::DailyLightsADay(_) | Change::BotsDailyBudget(_) => {
            (p.notice_short_days, true)
        }
        // The rake is 2% with half burned, frozen: only the split of the rest can move.
        Change::RakeSplit {
            places_bps,
            stakers_bps,
        } => (
            p.notice_long_days,
            places_bps.checked_add(stakers_bps) == Some(p.rake_places_bps + p.rake_stakers_bps),
        ),
        Change::CreditKeepPpb(ppb) => (p.notice_long_days, ppb <= 1_000_000_000),
        Change::BoostExtraBps(_) => (p.notice_long_days, true),
        Change::RulesUpgrade { .. } => unreachable!("handled above"),
    };
    let earliest = s.epoch.saturating_add(days.saturating_mul(p.day_epochs));
    if admin.is_some() {
        let due = epoch
            .checked_mul(p.epoch_ms)
            .and_then(|ms| p.genesis_ms.checked_add(ms))
            .ok_or(Refusal::BadNotice)?;
        if admin == Some(true)
            || due
                .checked_sub(s.time_ms)
                .is_none_or(|delay| delay < ADMIN_DELAY_MS)
            || s.notices
                .iter()
                .any(|n| n.change == change && n.epoch == epoch)
        {
            return Err(Refusal::BadNotice);
        }
    }
    if !in_range || epoch < earliest || s.notices.len() >= MOST_NOTICES {
        return Err(Refusal::BadNotice);
    }
    s.notices.push(Notice { change, epoch });
    Ok(())
}

fn cancel_admin_notice(
    s: &mut State,
    change: Change,
    epoch: u64,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if let Change::RulesUpgrade {
        rules_version,
        height,
    } = change
    {
        let pending = s
            .pending_upgrade
            .filter(|u| u.rules_version == rules_version && u.height == height)
            .ok_or(Refusal::BadNotice)?;
        s.pending_upgrade = None;
        fx.push(Effect::UpgradeCancelled {
            rules_version: pending.rules_version,
            height: pending.height,
        });
    } else {
        let index = s
            .notices
            .iter()
            .position(|n| n.change == change && n.epoch == epoch)
            .ok_or(Refusal::BadNotice)?;
        s.notices.remove(index);
    }
    Ok(())
}

/// Brings into force every announced change whose epoch has come, in the order announced.
fn changes_due(s: &mut State, fx: &mut Vec<Effect>) {
    if s.notices.iter().all(|n| n.epoch > s.epoch) {
        return;
    }
    let notices = core::mem::take(&mut s.notices);
    for notice in notices {
        if notice.epoch > s.epoch {
            s.notices.push(notice);
            continue;
        }
        let p = &mut s.params;
        match notice.change {
            Change::FirstGrantsADay(n) => p.first_grants_a_day = n,
            Change::DailyLightsADay(n) => p.daily_lights_a_day = n,
            Change::BotsDailyBudget(budget) => p.bots_daily_budget = budget,
            Change::RakeSplit {
                places_bps,
                stakers_bps,
            } => {
                p.rake_places_bps = places_bps;
                p.rake_stakers_bps = stakers_bps;
            }
            Change::CreditKeepPpb(ppb) => p.credit_keep_ppb = ppb,
            Change::BoostExtraBps(bps) => p.boost_extra_bps = bps,
            Change::RulesUpgrade { .. } => {}
        }
        fx.push(Effect::Changed(notice.change));
    }
}

/// One transaction signed by an owner of the account it acts for: the key the account is named
/// by (`Signed::Account`, whose home is the account), or an owner whose proof the node checked
/// (`Signed::Owner`, with the account that owner names by itself). The lanes and the allowances
/// stand in for fees: a transaction that passes them spends its nonce and its allowance whether
/// or not its own rule then refuses it.
///
/// A signer that is not an owner of the account changes nothing at all: anyone can name any
/// account, and the account's nonce is its owners' sequence (`owners.rs`).
#[allow(clippy::too_many_arguments)]
fn transact(
    s: &mut State,
    tx: &Tx,
    signed: Signed,
    home: AccountId,
    art_entropy: &[u8; 32],
    lanes: &mut Lanes,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let who = tx.signer;
    let account = s.accounts.get(&who).ok_or(Refusal::NoAccount)?;
    let by = match signed {
        Signed::Owner(owner) => owner,
        _ => Owner::Key(who.0),
    };
    if !s.owns(&who, &by, &home, s.height) {
        return Err(Refusal::NotOwner);
    }
    if account.nonce != tx.nonce || account.nonce == u64::MAX {
        return Err(Refusal::BadNonce);
    }
    let play = matches!(
        tx.body,
        TxBody::Enter { .. } | TxBody::Leave { .. } | TxBody::HouseBet { .. }
    );
    // Once the allowance the account's owners share is spent, the strongest owner's removals
    // and cancellings are paid for from a small allowance of its own (`owners::spare`).
    let mut from_spare = false;
    if play {
        if lanes.play >= s.params.play_lane {
            return Err(Refusal::LaneFull);
        }
    } else {
        if lanes.general >= s.params.general_lane {
            return Err(Refusal::LaneFull);
        }
        let used = if account.lane.general_epoch == s.epoch {
            account.lane.general
        } else {
            0
        };
        if used >= s.allowance_of(&who) {
            if !owners::spare(s, &who, &by, &tx.body) {
                return Err(Refusal::AllowanceSpent);
            }
            from_spare = true;
        }
    }
    let epoch = s.epoch;
    let account = s.account(who);
    account.nonce += 1;
    if play {
        lanes.play += 1;
    } else if from_spare {
        lanes.general += 1;
        owners::spend_spare(s, who);
    } else {
        lanes.general += 1;
        if account.lane.general_epoch != epoch {
            account.lane.general_epoch = epoch;
            account.lane.general = 0;
        }
        account.lane.general += 1;
    }
    // A change that waited and whose height has come is written down before anything is asked.
    owners::settle(s, who);
    if matches!(by, Owner::Passkey(_)) && !owners::may_prompt(s, &who, &tx.body) {
        return Err(Refusal::NeedsKey);
    }
    carry_out(s, tx, signed, art_entropy, item, fx)
}

/// One transaction signed by a session key of the account it acts for (`keys.rs`).
///
/// A key the account does not have, or one that has expired, changes nothing at all. Past the
/// key's own nonce, its nonce and one of the account's allowance are spent whether or not the
/// transaction is then refused. The account's nonce is never touched, so a session key cannot
/// race what an owner sends; the allowance is one count for the account's owners and all its
/// keys, and the strongest owner's spare allowance pays for a revocation once it is spent
/// (`owners::spare`).
fn transact_for(
    s: &mut State,
    key: AccountId,
    tx: &Tx,
    art_entropy: &[u8; 32],
    lanes: &mut Lanes,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let who = tx.signer;
    if s.custody.contains_key(&who) {
        return Err(Refusal::NotOwner);
    }
    if !s.accounts.contains_key(&who) {
        return Err(Refusal::NoAccount);
    }
    // A grant that waited for this key and whose height has come is written into the ring by
    // the key's first transaction.
    let due = s
        .keys
        .get(&who)
        .and_then(|ring| ring.due_grant(s.height))
        .is_some_and(|grant| grant.key == key);
    if due {
        owners::settle(s, who);
    }
    let live = s
        .keys
        .get(&who)
        .and_then(|ring| ring.get(&key))
        .copied()
        .ok_or(Refusal::NoSuchKey)?;
    if keys::is_expired(s.height, live.expires) {
        return Err(Refusal::KeyExpired);
    }
    if live.nonce != tx.nonce || live.nonce == u64::MAX {
        return Err(Refusal::BadNonce);
    }
    let play = matches!(
        tx.body,
        TxBody::Enter { .. } | TxBody::Leave { .. } | TxBody::HouseBet { .. }
    );
    if play {
        if lanes.play >= s.params.play_lane {
            return Err(Refusal::LaneFull);
        }
    } else {
        if lanes.general >= s.params.general_lane {
            return Err(Refusal::LaneFull);
        }
        // The allowance is the account's, one count for its owners and every session key
        // together: what MINE at stake buys, it buys once.
        let used = s
            .accounts
            .get(&who)
            .filter(|account| account.lane.general_epoch == s.epoch)
            .map_or(0, |account| account.lane.general);
        if used >= s.allowance_of(&who) {
            return Err(Refusal::AllowanceSpent);
        }
    }
    let (epoch, day) = (s.epoch, s.key_day());
    if !play {
        let account = s.account(who);
        if account.lane.general_epoch != epoch {
            account.lane.general_epoch = epoch;
            account.lane.general = 0;
        }
        account.lane.general += 1;
    }
    let scope = live.scope;
    // The key's nonce, its own count of what it sent this epoch and its day move here; what it
    // spends and tips is counted by `count_key`, the one other place a session key's record
    // changes outside `keys::authorise` and `keys::revoke`.
    {
        let live = session_key(s, who, key)?;
        live.nonce += 1;
        if play {
            lanes.play += 1;
        } else {
            lanes.general += 1;
            if live.general_epoch != epoch {
                live.general_epoch = epoch;
                live.general = 0;
            }
            live.general += 1;
        }
        if live.day != day {
            live.day = day;
            live.spent = 0;
            live.tipped = 0;
        }
    }
    let (needs, cost) = keys::price(s, &tx.body)?;
    if scope & needs != needs {
        return Err(Refusal::OutOfScope);
    }
    check_key(s, who, key, cost)?;
    carry_out(s, tx, Signed::Session(key), art_entropy, item, fx)?;
    // Counted only once the transaction's own rule has carried it out: a refusal moved nothing.
    count_key(s, who, key, cost)
}

/// Whether what `cost` counts fits the session key's day as it stands now: its own limit or tip
/// allowance, and, for a key a passkey granted at once, the account's count of every such key
/// against what one prompt may grant (`keys::Prompted`). A day that has turned counts from
/// nothing.
fn check_key(s: &State, who: AccountId, key: AccountId, cost: Cost) -> Result<(), Refusal> {
    let day = s.key_day();
    let live = s
        .keys
        .get(&who)
        .and_then(|ring| ring.get(&key))
        .ok_or(Refusal::NoSuchKey)?;
    let (spent, tipped) = if live.day == day {
        (live.spent, live.tipped)
    } else {
        (0, 0)
    };
    let amount = cost.amount;
    let (all_spent, all_tipped) = match s.keys.get(&who).map(|ring| ring.prompted) {
        Some(all) if all.day == day => (all.spent, all.tipped),
        _ => (0, 0),
    };
    let (most_spent, most_tipped) = if live.prompted {
        s.prompt_ceilings()
    } else {
        (Amount::MAX, Amount::MAX)
    };
    match cost.kind {
        Counted::Free => {}
        Counted::Spend => {
            if spent.checked_add(amount).is_none_or(|all| all > live.limit)
                || all_spent
                    .checked_add(amount)
                    .is_none_or(|all| all > most_spent)
            {
                return Err(Refusal::OverLimit);
            }
        }
        Counted::Tip => {
            if tipped.checked_add(amount).is_none_or(|all| all > live.tips)
                || all_tipped
                    .checked_add(amount)
                    .is_none_or(|all| all > most_tipped)
            {
                return Err(Refusal::OverTips);
            }
        }
    }
    Ok(())
}

/// Counts `cost` in the session key's day, and in the account's count of keys a passkey
/// granted at once, after [`check_key`] passed and the spend was carried out.
fn count_key(s: &mut State, who: AccountId, key: AccountId, cost: Cost) -> Result<(), Refusal> {
    let day = s.key_day();
    let amount = cost.amount;
    let live = session_key(s, who, key)?;
    if live.day != day {
        live.day = day;
        live.spent = 0;
        live.tipped = 0;
    }
    match cost.kind {
        Counted::Free => {}
        Counted::Spend => live.spent = add(live.spent, amount),
        Counted::Tip => live.tipped = add(live.tipped, amount),
    }
    let prompted = live.prompted;
    if prompted && cost.kind != Counted::Free {
        if let Some(ring) = s.keys.get_mut(&who) {
            let all = &mut ring.prompted;
            if all.day != day {
                *all = keys::Prompted {
                    day,
                    spent: 0,
                    tipped: 0,
                };
            }
            match cost.kind {
                Counted::Free => {}
                Counted::Spend => all.spent = add(all.spent, amount),
                Counted::Tip => all.tipped = add(all.tipped, amount),
            }
        }
    }
    Ok(())
}

/// A raise of an open house round (a double, an ODDS), locked from the round's own account. One
/// a session key sent is new risk the account takes on now, so it counts against that key's day
/// and terms as they stand at the raise, as a book's stake did at acceptance (the chain digest's
/// finding 1): a book opened on an earlier day, or under terms since lowered, carries no room
/// forward. The account's own signature counts against no key.
fn raise(
    s: &mut State,
    round: u64,
    amount: Amount,
    key: Option<AccountId>,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(key) = key else {
        return crate::house::raise(s, round, amount, fx);
    };
    let who = s
        .house_rounds
        .get(&round)
        .ok_or(Refusal::HouseRound)?
        .account;
    let cost = Cost::spend(amount);
    check_key(s, who, key, cost)?;
    crate::house::raise(s, round, amount, fx)?;
    count_key(s, who, key, cost)
}

/// The record of a session key that is known to be in its account's ring.
fn session_key(
    s: &mut State,
    account: AccountId,
    key: AccountId,
) -> Result<&mut keys::SessionKey, Refusal> {
    s.keys
        .get_mut(&account)
        .and_then(|ring| ring.keys.iter_mut().find(|k| k.key == key))
        .ok_or(Refusal::NoSuchKey)
}

/// A transaction's own rule, for the account it acts for.
fn carry_out(
    s: &mut State,
    tx: &Tx,
    signed: Signed,
    art_entropy: &[u8; 32],
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let who = tx.signer;
    match &tx.body {
        TxBody::Custody(call) if signed == Signed::Account && !s.is_service_key(&who) => {
            crate::custody::apply(s, who, call, item, fx)
        }
        TxBody::Custody(_) => Err(Refusal::NotOwner),
        TxBody::Transfer {
            to,
            asset,
            amount,
            tag: _,
        } => transfer(s, who, *to, *asset, *amount),
        TxBody::Invite { to, amount } => invite(s, who, *to, *amount),
        TxBody::FaucetGrant { to, daily } => grant(s, who, *to, *daily),
        TxBody::Enter { lobby } => tables::enter(s, who, *lobby),
        TxBody::Leave { lobby } => tables::leave(s, who, *lobby),
        TxBody::HouseBet {
            round,
            game,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            long,
            shared,
            returns,
            feed,
            hand,
        } => crate::house::bet(
            s,
            who,
            &crate::house::Book {
                round: *round,
                game: *game,
                stake: *stake,
                most_stake: *most_stake,
                max_profit: *max_profit,
                cost: *cost,
                cost_frac: *cost_frac,
                long: *long,
                shared: *shared,
                returns: returns.clone(),
                feed: *feed,
                hand: *hand,
            },
        ),
        TxBody::HouseClaim => crate::house::claim(s, who, fx),
        TxBody::HouseFund { amount } => crate::house::fund(s, who, *amount, fx),
        TxBody::HearthGive { amount } => crate::hearth::give(s, who, *amount, fx),
        TxBody::HearthTake => crate::hearth::take(s, who, fx),
        TxBody::HearthLeave { amount } => crate::hearth::leave(s, who, *amount, fx),
        TxBody::Delegate {
            key,
            budget,
            expires_epoch,
            agent_bps,
        } => tables::delegate(s, who, *key, *budget, *expires_epoch, *agent_bps),
        TxBody::Revoke { key } => tables::revoke(s, who, *key),
        TxBody::Stake { amount, months } => staking::stake(s, who, *amount, *months),
        TxBody::Unstake { amount } => staking::unstake(s, who, *amount),
        TxBody::ChooseTerm { months } => staking::choose_term(s, who, *months),
        TxBody::ExtendLock { months } => staking::extend(s, who, *months),
        TxBody::Swap {
            sell,
            amount,
            min_out,
        } => market::swap(s, who, *sell, *amount, *min_out),
        TxBody::SetWaiting {
            sell,
            amount,
            min_out,
            then_stake,
        } => market::set_waiting(s, who, *sell, *amount, *min_out, *then_stake),
        TxBody::CancelWaiting => market::cancel_waiting(s, who),
        TxBody::FwdOpen { side, mine, least } => forward::trade(s, who, *side, *mine, *least, fx),
        TxBody::FwdClose {
            side,
            shares,
            least,
        } => forward::close_shares(s, who, *side, *shares, *least, fx),
        TxBody::FwdClaim => forward::claim(s, who, fx),
        TxBody::FwdPayOut { account } => forward::claim(s, *account, fx),
        TxBody::FwdFund { amount } => forward::fund(s, who, *amount, fx),
        TxBody::FwdHouseOpen {
            id,
            side,
            margin,
            max_profit,
        } => forward::house_open(s, who, *id, *side, *margin, *max_profit),
        TxBody::Instruct(i) => instruct::set(s, who, *i),
        TxBody::Authorise { by, grant } => keys::authorise(s, who, signed, *by, grant),
        TxBody::RevokeKey { by, key } => keys::revoke(s, who, signed, *by, *key),
        // A session key never reaches these: `keys::price` refuses it first.
        TxBody::AddOwner { owner } => owners::add(s, who, owner_of(who, signed)?, *owner),
        TxBody::RemoveOwner { owner } => owners::remove(s, who, owner_of(who, signed)?, *owner),
        TxBody::CancelOwnerChange => owners::cancel(s, who, owner_of(who, signed)?),
        TxBody::AuthoriseLater { grant } => owners::later(s, who, owner_of(who, signed)?, grant),
        TxBody::PoolClaim { business } => crate::biz::claim(s, *business, who, fx),
        TxBody::PoolCollect { business, claim } => {
            crate::biz::collect(s, *business, who, *claim, fx)
        }
        TxBody::PoolFund { business, amount } => crate::biz::fund(s, *business, who, *amount, fx),
        // The PERP product's user verbs (PERP-PRODUCT §4.2): the verb's own gates run before
        // any pool call, so a refusal leaves every leaf as it stood.
        TxBody::Perp { call } => crate::perp::tx(s, who, call, item, fx),
        TxBody::PoolPayPayable { business, payee } => {
            crate::biz::pay_payable(s, *business, *payee, fx)
        }
        TxBody::MemeSwap {
            side,
            amount,
            min_out,
        } => crate::meme_curve::swap(s, who, *side, *amount, *min_out),
        TxBody::ArtMint {
            release,
            count,
            max_cost,
        } => crate::art::mint(s, who, *release, *count, *max_cost),
        TxBody::ArtBurn {
            release,
            serial,
            min_proceeds,
        } => crate::art::burn(s, who, *release, *serial, *min_proceeds),
        TxBody::ArtTransfer {
            release,
            serial,
            to,
        } => crate::art::transfer(s, who, *release, *serial, *to, fx),
        TxBody::ArtList {
            release,
            serial,
            ask,
        } => crate::art::list(s, who, *release, *serial, *ask, fx),
        TxBody::ArtListCurvePlus {
            release,
            serial,
            premium,
        } => crate::art::list_curve_plus(s, who, *release, *serial, *premium, fx),
        TxBody::ArtUnlist { release, serial } => crate::art::unlist(s, who, *release, *serial, fx),
        TxBody::ArtBuy {
            release,
            serial,
            max_price,
        } => crate::art::buy(s, who, *release, *serial, *max_price),
        TxBody::SpotAddLiquidity {
            asset,
            mine_amount,
            token_amount,
            min_lp,
        } => spot::add_liquidity(s, who, *asset, *mine_amount, *token_amount, *min_lp, fx),
        TxBody::SpotRemoveLiquidity {
            asset,
            lp_shares,
            min_mine,
            min_token,
        } => spot::remove_liquidity(s, who, *asset, *lp_shares, *min_mine, *min_token, fx),
        TxBody::SpotSwap {
            asset,
            side,
            amount,
            min_out,
        } => spot::swap(s, who, *asset, *side, *amount, *min_out),
        TxBody::SpotSetLimit {
            asset,
            side,
            amount,
            min_out,
        } => spot::set_limit(s, who, *asset, *side, *amount, *min_out),
        TxBody::SpotCancelLimit { asset } => spot::cancel_limit(s, who, *asset),
        TxBody::SpotClaimLpRewards { asset } => spot::claim_lp_rewards(s, who, *asset, fx),
        TxBody::ArtReveal { release, serial } => {
            crate::art::reveal(s, who, *release, *serial, art_entropy, fx)
        }
        TxBody::TransferAsset { asset, to, amount } => {
            transfer_asset(s, who, *asset, *to, *amount)
        }
        TxBody::BridgeBurn {
            asset,
            amount,
            l1_recipient,
        } => bridge_burn(s, who, *asset, *amount, *l1_recipient, fx),
        TxBody::ClaimLossAirdrop {
            index,
            amount,
            verified_volume,
            verified_loss,
            proof,
        } => claim_loss_airdrop(
            s,
            who,
            *index,
            *amount,
            *verified_volume,
            *verified_loss,
            proof,
            fx,
        ),
        TxBody::SweepExpired { kind, key } => sweep_expired(s, who, *kind, key, fx),
        TxBody::VeLock {
            token,
            amount,
            months,
            auto_extend,
        } => staking::ve_lock(s, who, *token, *amount, *months, *auto_extend, fx),
        TxBody::VeExtend { token, months } => staking::ve_extend(s, who, *token, *months, fx),
        TxBody::VeSetAutoExtend { token, enabled } => {
            staking::ve_set_auto_extend(s, who, *token, *enabled, fx)
        }
        TxBody::VeWithdraw { token } => staking::ve_withdraw(s, who, *token, fx),
        TxBody::VeClaim { token } => staking::ve_claim(s, who, *token, fx),
        TxBody::TransferToken { token, to, amount } => {
            staking::transfer_product_token(s, who, *token, *to, *amount, fx)
        }
        TxBody::VaultFund { amount } => crate::quoting_vault::fund_vault(s, who, *amount, fx),
        TxBody::SpotLadderTrade {
            asset,
            side,
            amount,
            min_out,
        } => crate::quoting_vault::trade_spot_ladder(s, who, *asset, *side, *amount, *min_out, fx),
        TxBody::SpotSetQuote {
            asset,
            bid_mine,
            bid_price,
            ask_tokens,
            ask_price,
        } => crate::quoting_vault::set_maker_quote(
            s,
            who,
            *asset,
            *bid_mine,
            *bid_price,
            *ask_tokens,
            *ask_price,
            fx,
        ),
        TxBody::SpotCancelQuote { asset } => {
            crate::quoting_vault::cancel_maker_quote(s, who, *asset, fx)
        }
        TxBody::SpotTakeQuote {
            asset,
            maker,
            side,
            amount,
            min_out,
        } => crate::quoting_vault::take_maker_quote(
            s, who, *asset, *maker, *side, *amount, *min_out, fx,
        ),
        TxBody::OddsPlaceOrder {
            market_id,
            side,
            outcome,
            price_bps,
            shares,
        } => crate::odds_book::place_order(
            s, who, *market_id, *side, *outcome, *price_bps, *shares, fx,
        ),
        TxBody::OddsCancelOrder {
            market_id,
            order_id,
        } => crate::odds_book::cancel_order(s, who, *market_id, *order_id, fx),
        TxBody::OddsClaim { market_id } => crate::odds_book::claim(s, who, *market_id, fx),
        TxBody::GradCommitAsk {
            asset,
            commit_hash,
            lock_qty,
        } => crate::graduation::commit_ask(s, who, *asset, *commit_hash, *lock_qty, fx),
        TxBody::GradRevealAsk {
            asset,
            ask_price,
            qty,
            salt,
        } => crate::graduation::reveal_ask(s, who, *asset, *ask_price, *qty, *salt, fx),
        TxBody::MemeOpenAuction {
            ticker,
            opening_bid_wei,
        } => crate::meme_curve::open_auction(s, who, ticker, *opening_bid_wei, fx),
        TxBody::MemeBid { ticker, bid_wei } => {
            crate::meme_curve::bid(s, who, ticker, *bid_wei, fx)
        }
        TxBody::MemeFinalizeAuction { ticker } => {
            crate::meme_curve::finalize_auction(s, who, ticker, fx)
        }
        TxBody::MemeTickerSwap {
            ticker,
            side,
            amount,
            min_out,
        } => crate::meme_curve::ticker_swap(s, who, ticker, *side, *amount, *min_out),
        TxBody::ClaimSeason1Points {
            index,
            amount,
            proof,
        } => claim_season1_points(s, who, *index, *amount, proof, fx),
    }
}

/// The owner a transaction was signed by, for what only an owner may ask.
fn owner_of(who: AccountId, signed: Signed) -> Result<Owner, Refusal> {
    match signed {
        Signed::Account => Ok(Owner::Key(who.0)),
        Signed::Owner(owner) => Ok(owner),
        Signed::Session(_) => Err(Refusal::NotOwner),
    }
}

/// A transfer moves exactly what it names, and no account spends what it does not hold (invariant 4).
fn transfer(
    s: &mut State,
    from: AccountId,
    to: AccountId,
    asset: Asset,
    amount: Amount,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if from == to {
        return Err(Refusal::SelfTransfer);
    }
    // The project's service keys hold no money of their own and take none.
    if s.is_service_key(&from) || s.is_service_key(&to) {
        return Err(Refusal::NotAllowed);
    }
    match asset {
        Asset::Mine => {
            check_mine_destination(s, to, amount)?;
            s.debit(from, amount)?;
            s.credit(to, amount);
        }
        Asset::Ember => {
            if s.ember_ended() {
                return Err(Refusal::EmberEnded);
            }
            if s.is_barred(&from) || s.is_barred(&to) {
                return Err(Refusal::NotAllowed);
            }
            if !s.accounts.contains_key(&to) {
                return Err(Refusal::NoSuchReceiver);
            }
            s.debit_embers(from, amount)?;
            s.credit_embers(to, amount);
        }
    }
    Ok(())
}

pub(crate) fn check_mine_destination(
    s: &State,
    to: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if s.is_service_key(&to) {
        return Err(Refusal::NotAllowed);
    }
    if !s.accounts.contains_key(&to) && amount < s.params.min_new_account {
        return Err(Refusal::NewAccountTooSmall);
    }
    Ok(())
}

/// Checks whether the bridge is active and unpaused (`Refusal::BridgeDisabled` otherwise).
pub(crate) fn check_bridge_active(bridge: &crate::state::BridgeState) -> Result<(), Refusal> {
    if bridge.paused || bridge.issuer_mode == BridgeIssuerMode::Disabled {
        return Err(Refusal::BridgeDisabled);
    }
    Ok(())
}

/// Validates and applies `bridge_burn` rate-limit and supply accounting against `bridge`.
pub(crate) fn bridge_burn_accounting(
    bridge: &mut crate::state::BridgeState,
    time_ms: u64,
    bal: Amount,
    amount: Amount,
) -> Result<Amount, Refusal> {
    check_bridge_active(bridge)?;
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let hour = time_ms / 3_600_000;
    let day = time_ms / 86_400_000;
    let hour_out = if bridge.last_hour == hour {
        bridge.hour_out
    } else {
        0
    };
    let day_out = if bridge.last_day == day {
        bridge.day_out
    } else {
        0
    };
    let next_hour_out = hour_out.checked_add(amount).ok_or(Refusal::OverLimit)?;
    let next_day_out = day_out.checked_add(amount).ok_or(Refusal::OverLimit)?;
    if (bridge.hourly_out_cap > 0 && next_hour_out > bridge.hourly_out_cap)
        || (bridge.daily_out_cap > 0 && next_day_out > bridge.daily_out_cap)
    {
        return Err(Refusal::OverLimit);
    }
    let remaining = bal.checked_sub(amount).ok_or(Refusal::Insufficient)?;
    let next_burned = bridge
        .total_burned
        .checked_add(amount)
        .ok_or(Refusal::OverLimit)?;
    if next_burned > bridge.total_minted {
        return Err(Refusal::Insufficient);
    }
    if bridge.last_hour != hour {
        bridge.last_hour = hour;
        bridge.hour_in = 0;
    }
    bridge.hour_out = next_hour_out;
    bridge.last_day = day;
    bridge.day_out = next_day_out;
    bridge.total_burned = next_burned;
    Ok(remaining)
}

/// Unified `AssetId` transfer (`AssetId::MINE` delegates to native MINE transfer; external assets
/// move inside `State::external_balances`, deleting zero entries, while bridge is active, D-505).
pub(crate) fn transfer_asset(
    s: &mut State,
    from: AccountId,
    asset: AssetId,
    to: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if asset == AssetId::MINE {
        return transfer(s, from, to, Asset::Mine, amount);
    }
    check_bridge_active(&s.bridge)?;
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if from == to {
        return Err(Refusal::SelfTransfer);
    }
    if s.is_service_key(&from) || s.is_service_key(&to) {
        return Err(Refusal::NotAllowed);
    }
    let bal = s
        .external_balances
        .get(&(from, asset))
        .copied()
        .unwrap_or(0);
    let remaining = bal.checked_sub(amount).ok_or(Refusal::Insufficient)?;
    let dst = s.external_balances.get(&(to, asset)).copied().unwrap_or(0);
    let next_dst = dst.checked_add(amount).ok_or(Refusal::OverLimit)?;
    if remaining == 0 {
        s.external_balances.remove(&(from, asset));
    } else {
        s.external_balances.insert((from, asset), remaining);
    }
    s.external_balances.insert((to, asset), next_dst);
    Ok(())
}

/// Burns a bridged external asset for L1 withdrawal while the bridge is enabled and unpaused (D-505).
pub(crate) fn bridge_burn(
    s: &mut State,
    who: AccountId,
    asset: AssetId,
    amount: Amount,
    l1_recipient: [u8; 32],
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    check_bridge_active(&s.bridge)?;
    if asset == AssetId::MINE || s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let bal = s
        .external_balances
        .get(&(who, asset))
        .copied()
        .unwrap_or(0);
    let remaining = bridge_burn_accounting(&mut s.bridge, s.time_ms, bal, amount)?;
    if remaining == 0 {
        s.external_balances.remove(&(who, asset));
    } else {
        s.external_balances.insert((who, asset), remaining);
    }
    fx.push(Effect::BridgeBurned {
        asset,
        account: who,
        amount,
        l1_recipient,
    });
    Ok(())
}

/// Canonical SHA-256 leaf digest for the D-497 bitset loss-claim airdrop (Fable V4.2 R9:
/// commits `verified_volume` and `verified_loss` for on-chain rate and VLR verification).
pub fn loss_claim_leaf(
    index: u32,
    account: AccountId,
    amount: Amount,
    verified_volume: Amount,
    verified_loss: Amount,
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(112);
    buf.extend_from_slice(b"draupnir/loss-claim/leaf/v2");
    buf.extend_from_slice(&index.to_be_bytes());
    buf.extend_from_slice(&account.0);
    buf.extend_from_slice(&amount.to_be_bytes());
    buf.extend_from_slice(&verified_volume.to_be_bytes());
    buf.extend_from_slice(&verified_loss.to_be_bytes());
    crate::art_hash::sha256(&buf)
}

/// Canonical SHA-256 internal node digest for the D-497 bitset loss-claim Merkle tree.
pub fn loss_claim_node(left: [u8; 32], right: [u8; 32]) -> [u8; 32] {
    let mut buf = Vec::with_capacity(96);
    buf.extend_from_slice(b"draupnir/loss-claim/node/v1");
    buf.extend_from_slice(&left);
    buf.extend_from_slice(&right);
    crate::art_hash::sha256(&buf)
}

/// Verifies a SHA-256 Merkle proof for `(index, account, amount, verified_volume, verified_loss)`
/// against `root` (D-497 / Fable V4.2 R9).
pub fn verify_loss_claim_proof(
    root: [u8; 32],
    index: u32,
    account: AccountId,
    amount: Amount,
    verified_volume: Amount,
    verified_loss: Amount,
    proof: &[[u8; 32]],
) -> bool {
    if proof.len() > 32 {
        return false;
    }
    let mut cur = loss_claim_leaf(index, account, amount, verified_volume, verified_loss);
    let mut idx = u64::from(index);
    for &sibling in proof {
        cur = if idx & 1 == 0 {
            loss_claim_node(cur, sibling)
        } else {
            loss_claim_node(sibling, cur)
        };
        idx >>= 1;
    }
    idx == 0 && cur == root
}

/// Validates loss-claim snapshot cutoff, rate cap, and VLR ceiling against `params` (Fix 1).
pub fn validate_loss_claim_config(
    params: &crate::params::Params,
    cfg: &crate::state::LossClaimConfig,
) -> Result<(), Refusal> {
    if cfg.snapshot_cutoff_ms > 0 && cfg.snapshot_cutoff_ms > params.genesis_ms {
        return Err(Refusal::LossClaimInvalid);
    }
    if params.loss_claim_max_rate_bps > 0 && cfg.max_rate_bps > params.loss_claim_max_rate_bps {
        return Err(Refusal::LossClaimInvalid);
    }
    if params.loss_claim_max_vlr > 0 && cfg.max_vlr > params.loss_claim_max_vlr {
        return Err(Refusal::LossClaimInvalid);
    }
    Ok(())
}

/// Validates an individual loss-claim leaf's payout rate and volume-to-loss ratio (`VLR`, Fix 1).
pub fn verify_loss_claim_eligibility(
    params: &crate::params::Params,
    cfg: &crate::state::LossClaimConfig,
    claimed: Amount,
    volume: Amount,
    loss: Amount,
) -> Result<(), Refusal> {
    validate_loss_claim_config(params, cfg)?;
    if claimed == 0 || loss == 0 {
        return Err(Refusal::LossClaimInvalid);
    }
    let eff_rate = match (cfg.max_rate_bps, params.loss_claim_max_rate_bps) {
        (0, p) => p,
        (c, 0) => c,
        (c, p) => c.min(p),
    };
    if eff_rate > 0
        && crate::num::cmp_products(
            claimed,
            crate::num::BPS,
            loss,
            Amount::from(eff_rate),
        ) == core::cmp::Ordering::Greater
    {
        return Err(Refusal::LossClaimInvalid);
    }
    let eff_vlr = match (cfg.max_vlr, params.loss_claim_max_vlr) {
        (0, p) => p,
        (c, 0) => c,
        (c, p) => c.min(p),
    };
    if eff_vlr > 0 && volume > loss.saturating_mul(Amount::from(eff_vlr)) {
        return Err(Refusal::LossClaimInvalid);
    }
    Ok(())
}

/// Maps a 32-bit loss-claim leaf index to `(page_idx, byte_idx, bit_mask)` with bounds check so
/// `page_idx` never silently truncates `u32 -> u16` for `index >= 2^31`.
pub(crate) fn loss_claim_slot(index: u32) -> Result<(u16, usize, u8), Refusal> {
    let page_idx = u16::try_from(index / 32_768).map_err(|_| Refusal::LossClaimInvalid)?;
    let bit_in_page = (index % 32_768) as usize;
    let byte_idx = bit_in_page / 8;
    let mask = 1u8 << (bit_in_page % 8);
    Ok((page_idx, byte_idx, mask))
}

/// Pure accounting transition for a Merkle-verified D-497 loss-claim airdrop.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_loss_claim_accounting(
    cfg: &mut crate::state::LossClaimConfig,
    rule: &mut [Amount; 17],
    slot_byte: &mut u8,
    mask: u8,
    amount: Amount,
    param_ve_lock_bps: u16,
    liquid_acct: &mut crate::state::Account,
    ve_pool: &mut staking::VePool,
    ve_lock: &mut staking::VeLock,
    time_ms: u64,
    epoch: u64,
    max_months: u8,
    ve_warmup_epochs: u64,
) -> Result<(Amount, Amount), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if (*slot_byte & mask) != 0 {
        return Err(Refusal::LossClaimInvalid);
    }
    let next_total = cfg
        .claimed_total
        .checked_add(amount)
        .ok_or(Refusal::LossClaimInvalid)?;
    if next_total > cfg.pool_cap {
        return Err(Refusal::LossClaimInvalid);
    }
    let loss_idx = RuleAccount::LossClaim.index();
    if rule[loss_idx] < amount {
        return Err(Refusal::Insufficient);
    }
    *slot_byte |= mask;
    cfg.claimed_total = next_total;
    rule[loss_idx] -= amount;
    let eff_ve_bps = if cfg.ve_lock_bps > 0 {
        cfg.ve_lock_bps
    } else {
        param_ve_lock_bps
    }
    .min(10_000);
    let locked_part = crate::num::part(amount, u32::from(eff_ve_bps));
    let liquid_part = amount - locked_part;
    if liquid_part > 0 {
        liquid_acct.receive(epoch, liquid_part);
    }
    if locked_part > 0 {
        staking::apply_ve_lock_allocation(
            ve_pool,
            ve_lock,
            locked_part,
            max_months,
            false,
            time_ms,
            epoch,
            max_months,
            ve_warmup_epochs,
            staking::LockOrigin::LossClaim,
        );
    }
    Ok((liquid_part, locked_part))
}

/// Executes the post-Merkle-proof settlement of a verified D-497 loss-claim airdrop.
pub(crate) fn settle_loss_claim_verified(
    s: &mut State,
    who: AccountId,
    index: u32,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let mut cfg = s.loss_claim.ok_or(Refusal::LossClaimInvalid)?;
    validate_loss_claim_config(&s.params, &cfg)?;
    if s.height > cfg.expires_height {
        return Err(Refusal::LossClaimInvalid);
    }
    let (page_idx, byte_idx, mask) = loss_claim_slot(index)?;
    let mut page = s
        .loss_claim_nullifiers
        .get(&page_idx)
        .copied()
        .unwrap_or([0u8; 4096]);
    let mut rule = s.rule;
    let mut liquid_acct = s.accounts.get(&who).cloned().unwrap_or_else(|| crate::state::Account {
        born_day: s.day,
        credits_day: s.day,
        ..crate::state::Account::default()
    });
    if s.ve_locks.contains_key(&(crate::types::StakeToken::Mine, who)) {
        staking::settle_and_unregister_lock(s, crate::types::StakeToken::Mine, who);
    }
    let mut ve_pool = s
        .ve_pools
        .get(&crate::types::StakeToken::Mine)
        .copied()
        .unwrap_or_default();
    let mut ve_lock = s
        .ve_locks
        .get(&(crate::types::StakeToken::Mine, who))
        .copied()
        .unwrap_or_default();
    let (liquid_part, locked_part) = apply_loss_claim_accounting(
        &mut cfg,
        &mut rule,
        &mut page[byte_idx],
        mask,
        amount,
        s.params.loss_claim_ve_lock_bps,
        &mut liquid_acct,
        &mut ve_pool,
        &mut ve_lock,
        s.time_ms,
        s.epoch,
        s.params.max_months,
        s.params.ve_warmup_epochs,
    )?;
    s.loss_claim_nullifiers.insert(page_idx, page);
    s.loss_claim = Some(cfg);
    s.rule = rule;
    if liquid_part > 0 {
        if !s.accounts.contains_key(&who) {
            s.born.insert((s.day, who));
        }
        s.accounts.insert(who, liquid_acct);
    }
    if locked_part > 0 {
        s.ve_locks.insert((crate::types::StakeToken::Mine, who), ve_lock);
        s.ve_pools.insert(crate::types::StakeToken::Mine, ve_pool);
        staking::register_lock(s, crate::types::StakeToken::Mine, who);
        fx.push(Effect::VeLocked {
            account: who,
            token: crate::types::StakeToken::Mine,
            amount: locked_part,
            unlock_ms: ve_lock.unlock_ms,
            auto_extend: false,
        });
    } else if s.ve_locks.contains_key(&(crate::types::StakeToken::Mine, who)) {
        staking::register_lock(s, crate::types::StakeToken::Mine, who);
    }
    fx.push(Effect::LossClaimed {
        index,
        account: who,
        amount,
    });
    Ok(())
}

/// Claims a D-497 bitset loss-claim airdrop allocation from `RuleAccount::LossClaim`.
#[allow(clippy::too_many_arguments)]
fn claim_loss_airdrop(
    s: &mut State,
    who: AccountId,
    index: u32,
    amount: Amount,
    verified_volume: Amount,
    verified_loss: Amount,
    proof: &[[u8; 32]],
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let cfg = s.loss_claim.ok_or(Refusal::LossClaimInvalid)?;
    verify_loss_claim_eligibility(&s.params, &cfg, amount, verified_volume, verified_loss)?;
    if s.height > cfg.expires_height {
        return Err(Refusal::LossClaimInvalid);
    }
    let (page_idx, byte_idx, mask) = loss_claim_slot(index)?;
    if s.loss_claim_nullifiers
        .get(&page_idx)
        .is_some_and(|p| (p[byte_idx] & mask) != 0)
    {
        return Err(Refusal::LossClaimInvalid);
    }
    if !verify_loss_claim_proof(
        cfg.merkle_root,
        index,
        who,
        amount,
        verified_volume,
        verified_loss,
        proof,
    ) {
        return Err(Refusal::LossClaimInvalid);
    }
    settle_loss_claim_verified(s, who, index, amount, fx)
}

/// On-chain D-437 Season 1 linear release ceiling at timestamp `now_ms`:
/// `floor(pool_cap * min(elapsed_days, 365) / 365)` where
/// `elapsed_days = now_ms.saturating_sub(launch_ms) / 86_400_000`.
///
/// Guarantees zero early drain before `launch_ms + 1 day`, exact daily linear release over 365
/// days, and a hard ceiling of `pool_cap` (`<= 100,000,000 * MINE`).
#[must_use]
pub fn season1_release_ceiling(pool_cap: Amount, launch_ms: u64, now_ms: u64) -> Amount {
    if now_ms < launch_ms || pool_cap == 0 {
        return 0;
    }
    let elapsed_days =
        ((now_ms - launch_ms) / crate::state::SEASON1_DAY_MS).min(crate::state::SEASON1_RELEASE_DAYS);
    crate::num::mul_div(
        pool_cap,
        u128::from(elapsed_days),
        u128::from(crate::state::SEASON1_RELEASE_DAYS),
    )
}

/// Canonical SHA-256 leaf digest for the D-437 Season 1 points-farming Merkle pool.
#[must_use]
pub fn season1_points_leaf(index: u32, account: AccountId, amount: Amount) -> [u8; 32] {
    let mut buf = Vec::with_capacity(80);
    buf.extend_from_slice(b"draupnir/season1-points/leaf/v1");
    buf.extend_from_slice(&index.to_be_bytes());
    buf.extend_from_slice(&account.0);
    buf.extend_from_slice(&amount.to_be_bytes());
    crate::art_hash::sha256(&buf)
}

/// Canonical SHA-256 internal node digest for the D-437 Season 1 points-farming Merkle tree.
#[must_use]
pub fn season1_points_node(left: [u8; 32], right: [u8; 32]) -> [u8; 32] {
    let mut buf = Vec::with_capacity(96);
    buf.extend_from_slice(b"draupnir/season1-points/node/v1");
    buf.extend_from_slice(&left);
    buf.extend_from_slice(&right);
    crate::art_hash::sha256(&buf)
}

/// Verifies a SHA-256 Merkle proof for `(index, account, amount)` against `root` (D-437 Season 1).
#[must_use]
pub fn verify_season1_points_proof(
    root: [u8; 32],
    index: u32,
    account: AccountId,
    amount: Amount,
    proof: &[[u8; 32]],
) -> bool {
    if proof.len() > 32 {
        return false;
    }
    let mut cur = season1_points_leaf(index, account, amount);
    let mut idx = u64::from(index);
    for &sibling in proof {
        cur = if idx & 1 == 0 {
            season1_points_node(cur, sibling)
        } else {
            season1_points_node(sibling, cur)
        };
        idx >>= 1;
    }
    idx == 0 && cur == root
}

/// Claims a D-437 Season 1 points allocation from `RuleAccount::Season1Points`, strictly
/// enforcing the 365-day linear release ceiling and keeping `supply.mined` untouched.
fn claim_season1_points(
    s: &mut State,
    who: AccountId,
    index: u32,
    amount: Amount,
    proof: &[[u8; 32]],
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let mut cfg = s.season1_points.ok_or(Refusal::Season1PointsInvalid)?;
    if cfg.expires_height > 0 && s.height > cfg.expires_height {
        return Err(Refusal::Season1PointsInvalid);
    }
    let next_total = cfg
        .claimed_total
        .checked_add(amount)
        .ok_or(Refusal::Season1PointsInvalid)?;
    let ceiling = season1_release_ceiling(cfg.pool_cap, cfg.launch_ms, s.time_ms);
    if next_total > cfg.pool_cap || next_total > ceiling {
        return Err(Refusal::Season1PointsInvalid);
    }
    if s.rule_balance(RuleAccount::Season1Points) < amount {
        return Err(Refusal::Insufficient);
    }
    let (page_idx, byte_idx, mask) =
        loss_claim_slot(index).map_err(|_| Refusal::Season1PointsInvalid)?;
    let mut page = s
        .season1_points_nullifiers
        .get(&page_idx)
        .copied()
        .unwrap_or([0u8; 4096]);
    if (page[byte_idx] & mask) != 0 {
        return Err(Refusal::Season1PointsInvalid);
    }
    if !verify_season1_points_proof(cfg.merkle_root, index, who, amount, proof) {
        return Err(Refusal::Season1PointsInvalid);
    }
    page[byte_idx] |= mask;
    s.season1_points_nullifiers.insert(page_idx, page);
    cfg.claimed_total = next_total;
    s.season1_points = Some(cfg);
    s.rule_sub(RuleAccount::Season1Points, amount);
    s.credit(who, amount);
    fx.push(Effect::Season1PointsClaimed {
        index,
        account: who,
        amount,
    });
    Ok(())
}

/// Decodes a canonical spot-limit RSD key (`rsd_spot_limit_key`) into `(SpotAsset, AccountId)`.
fn decode_spot_limit_key(key: &[u8]) -> Option<(SpotAsset, AccountId)> {
    match *key.first()? {
        0 if key.len() == 33 => {
            let mut id = [0u8; 32];
            id.copy_from_slice(&key[1..33]);
            Some((SpotAsset::Edge, AccountId(id)))
        }
        1 if key.len() == 37 => {
            let biz = u32::from_be_bytes([key[1], key[2], key[3], key[4]]);
            let mut id = [0u8; 32];
            id.copy_from_slice(&key[5..37]);
            Some((SpotAsset::Biz(BusinessId(biz)), AccountId(id)))
        }
        _ => None,
    }
}

/// Permissionless keeper sweep of an expired optional state object (`s.height >= dep.expires_height`),
/// refunding 90% of `deposit` to `dep.owner` and paying 10% as keeper bounty to `actor` (D-505).
fn sweep_expired(
    s: &mut State,
    actor: AccountId,
    kind: u8,
    key: &[u8],
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&actor) {
        return Err(Refusal::NotAllowed);
    }
    if kind == crate::state::RSD_KIND_LOSS_CLAIM {
        let pruned = day::prune_expired_loss_claim(s);
        if pruned == 0 {
            return Err(Refusal::NothingToSweep);
        }
        fx.push(Effect::ExpiredSwept {
            kind,
            key: key.to_vec(),
            owner: actor,
            keeper: actor,
            refund: 0,
            bounty: 0,
        });
        return Ok(());
    }
    let map_key = (kind, key.to_vec());
    let Some(dep) = s.storage_deposits.get(&map_key).copied() else {
        // Allow permissionless cleanup of an expired custody proposal slot even without a deposit.
        if kind == crate::state::RSD_KIND_CUSTODY_PROPOSAL && key.len() == 33 {
            let mut id = [0u8; 32];
            id.copy_from_slice(&key[..32]);
            let slot_idx = key[32] as usize;
            if slot_idx < 2 {
                let now = s.time_ms;
                if let Some(vault) = s.custody.get_mut(&AccountId(id)) {
                    if vault.proposals[slot_idx]
                        .as_ref()
                        .is_some_and(|p| now >= p.expires_ms)
                    {
                        vault.proposals[slot_idx] = None;
                        fx.push(Effect::ExpiredSwept {
                            kind,
                            key: key.to_vec(),
                            owner: AccountId(id),
                            keeper: actor,
                            refund: 0,
                            bounty: 0,
                        });
                        return Ok(());
                    }
                }
            }
        }
        return Err(Refusal::NothingToSweep);
    };
    if s.height < dep.expires_height {
        return Err(Refusal::NothingToSweep);
    }
    // Remove the deposit record first so object cleanup helpers do not double-refund it.
    s.storage_deposits.remove(&map_key);
    // Clean up the expired optional object (returning its escrowed principal to its owner).
    match kind {
        crate::state::RSD_KIND_SPOT_LIMIT => {
            if let Some((asset, owner)) = decode_spot_limit_key(key) {
                if s.spot_limits.contains_key(&(asset, owner)) {
                    let _ = spot::cancel_limit(s, owner, asset);
                }
            }
        }
        crate::state::RSD_KIND_WAITING => {
            if key.len() == 32 {
                let mut id = [0u8; 32];
                id.copy_from_slice(key);
                let owner = AccountId(id);
                if s.waiting.contains_key(&owner) {
                    let _ = market::cancel_waiting(s, owner);
                }
            }
        }
        crate::state::RSD_KIND_SESSION => {
            if key.len() == 32 {
                let mut id = [0u8; 32];
                id.copy_from_slice(key);
                let sk = AccountId(id);
                if let Some(sess) = s.sessions.get(&sk).copied() {
                    if sess.open > 0 {
                        // Cannot sweep a delegation that still has open buy-ins: restore deposit and refuse.
                        s.storage_deposits.insert(map_key, dep);
                        return Err(Refusal::NothingToSweep);
                    }
                    let _ = tables::revoke(s, sess.owner, sk);
                }
            }
        }
        crate::state::RSD_KIND_CUSTODY_PROPOSAL if key.len() == 33 => {
            let mut id = [0u8; 32];
            id.copy_from_slice(&key[..32]);
            let slot_idx = key[32] as usize;
            if slot_idx < 2 {
                if let Some(vault) = s.custody.get_mut(&AccountId(id)) {
                    vault.proposals[slot_idx] = None;
                }
            }
        }
        _ => {}
    }
    let bounty = crate::num::part(dep.deposit, crate::state::KEEPER_BOUNTY_BPS);
    let refund = dep.deposit - bounty;
    if refund > 0 {
        s.credit(dep.owner, refund);
    }
    if bounty > 0 {
        s.credit(actor, bounty);
    }
    fx.push(Effect::ExpiredSwept {
        kind,
        key: key.to_vec(),
        owner: dep.owner,
        keeper: actor,
        refund,
        bounty,
    });
    Ok(())
}

/// An invite: a new account, a grant from the sender's own MINE, and the sender recorded as its
/// inviter (GDD 9.3, 9.5).
fn invite(s: &mut State, from: AccountId, to: AccountId, amount: Amount) -> Result<(), Refusal> {
    if s.is_service_key(&from) {
        return Err(Refusal::NotAllowed);
    }
    if s.accounts.contains_key(&to) {
        return Err(Refusal::AccountExists);
    }
    if amount < s.params.min_new_account {
        return Err(Refusal::NewAccountTooSmall);
    }
    s.debit(from, amount)?;
    s.credit(to, amount);
    s.account(to).inviter = Some(from);
    Ok(())
}

/// The faucet's grant of unrestricted MINE (PRRP-44 / PRRP-69; GDD 9.3 / D-495). The check of
/// device and rate is off-chain; on settled mainnet the kernel holds a one-time `first_grant = 10 MINE`
/// starter grant capped across the first 100,000 accounts (`faucet_reserve = 1,000,000 MINE`) with
/// daily refills disabled (`daily_light = 0`, `daily_lights_a_day = 0`, `faucet_top_up = false`,
/// `faucet_lifetime_refill_cap = 0`). Optional daily top-up and verified-loss refill caps remain
/// supported for non-settled/legacy parameter profiles. Credits directly into `account.mine`.
fn grant(s: &mut State, signer: AccountId, to: AccountId, daily: bool) -> Result<(), Refusal> {
    if signer != s.params.keys.faucet_operator
        || s.is_service_key(&to)
        || s.custody.contains_key(&to)
        || to == s.params.keys.treasury
    {
        return Err(Refusal::NotAllowed);
    }
    let today = s.day + 1;
    let (granted, light_day, spendable, refills, verified_losses) = s
        .accounts
        .get(&to)
        .map_or((false, 0, 0, 0, 0), |a| {
            (
                a.granted,
                a.light_day,
                add(a.mine, a.bound),
                a.faucet_refills_total,
                a.verified_losses,
            )
        });
    if (daily && (!granted || light_day == today)) || (!daily && granted) {
        return Err(Refusal::AlreadyGranted);
    }
    let refill_cap = s.params.faucet_lifetime_refill_cap;
    if daily && refill_cap > 0 && (refills >= refill_cap || verified_losses <= refills) {
        return Err(Refusal::FaucetShut);
    }
    let target = s.grant(daily);
    let mut amount = if daily && s.params.faucet_top_up {
        let top_up = target.saturating_sub(spendable);
        if top_up == 0 {
            return Err(Refusal::ZeroAmount);
        }
        top_up
    } else {
        target
    };
    if daily && refill_cap > 0 {
        let loss_room = verified_losses - refills;
        let life_room = refill_cap - refills;
        amount = amount.min(life_room).min(loss_room);
    }
    let (made, most) = if daily {
        (s.budgets.lights, s.params.daily_lights_a_day)
    } else {
        (s.budgets.first_grants, s.params.first_grants_a_day)
    };
    if !s.opened.faucet
        || amount == 0
        || made >= most
        || s.rule_balance(RuleAccount::Faucet) < amount
    {
        return Err(Refusal::FaucetShut);
    }
    s.rule_sub(RuleAccount::Faucet, amount);
    let epoch = s.epoch;
    let top_up_mode = s.params.faucet_top_up;
    let account = s.account(to);
    account.receive(epoch, amount);
    if daily {
        account.light_day = today;
        account.faucet_refills_total = add(account.faucet_refills_total, amount);
        s.budgets.lights += 1;
    } else {
        account.granted = true;
        if top_up_mode {
            account.light_day = today;
        }
        s.budgets.first_grants += 1;
    }
    Ok(())
}

/// One decision of the table layer.
fn table(
    s: &mut State,
    input: &TableInput,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match input {
        TableInput::Open {
            table,
            game,
            lobby,
            seats,
            refundable,
        } => tables::open(s, *table, *game, *lobby, seats, *refundable),
        TableInput::Release { lobby, key } => tables::release(s, *lobby, *key),
        TableInput::HouseSettle {
            round,
            returned,
            jackpot,
        } => crate::house::settle(s, *round, *returned, *jackpot, fx),
        TableInput::HousePool { game, terms } => crate::jackpot::open(s, *game, *terms),
        TableInput::HousePoolEnd { game, pick } => crate::jackpot::end(s, *game, *pick, fx),
        TableInput::HouseRaise { round, amount, key } => raise(s, *round, *amount, *key, fx),
        TableInput::HouseStep {
            round,
            cost,
            cost_frac,
        } => crate::house::step(s, *round, *cost, *cost_frac, fx),
        TableInput::HouseReturn { round } => {
            crate::house::give_back(s, *round, crate::effect::Returned::House, fx)
        }
        TableInput::Settle { table, split } => tables::settle(s, *table, split, false, fx),
        TableInput::SettlePot {
            table,
            pot,
            split,
            rake_by_seat,
        } => tables::settle_pot(s, *table, *pot, split, rake_by_seat, fx),
        TableInput::Fault { table, standings } => {
            tables::fault(s, *table, standings.as_deref(), fx)
        }
        TableInput::Pool { business, call } => {
            crate::biz::call(s, *business, item, call.clone(), fx)
        }
        TableInput::FwdHouseSettle { id, returned } => forward::house_settle(s, *id, *returned, fx),
    }
}

/// One decision of the chain's own rules.
fn chain(
    s: &mut State,
    input: &ChainInput,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match input {
        ChainInput::AnnounceBigBang { epoch } => {
            let notice = s.params.window_days * s.params.day_epochs;
            let earliest = s.params.big_bang_min_days * s.params.day_epochs;
            if s.ending.announced != 0
                || s.ending.done
                || *epoch < s.epoch.saturating_add(notice)
                || *epoch < earliest
                || *epoch >= s.params.backstop_epoch
            {
                return Err(Refusal::BadAnnouncement);
            }
            s.ending.announced = *epoch + 1;
        }
        ChainInput::SetPlace { index, holder } => {
            if *index as usize >= s.places.len() {
                return Err(Refusal::NoSuchPlace);
            }
            if let PlaceHolder::Outsider(id) = holder {
                if *id == s.params.keys.treasury
                    || s.is_service_key(id)
                    || s.custody.contains_key(id)
                {
                    return Err(Refusal::NotAllowed);
                }
                // A validator's registered account earns no Embers from here on (GDD 9.5).
                s.barred.insert(*id);
                let _ = market::cancel_waiting(s, *id);
                s.account(*id).instructions = Instructions::default();
            }
            let was = s.places[*index as usize];
            s.places[*index as usize] = *holder;
            // An operator that holds no place any more is an ordinary account again.
            if let PlaceHolder::Outsider(old) = was {
                if !s.places.contains(&PlaceHolder::Outsider(old)) {
                    s.barred.remove(&old);
                }
            }
        }
        ChainInput::Evidence { reporter } => {
            let bounty = s.params.evidence_bounty;
            if s.is_service_key(reporter) {
                return Err(Refusal::NotAllowed);
            }
            if bounty == 0 || s.rule_balance(RuleAccount::Evidence) < bounty {
                return Err(Refusal::EvidenceShort);
            }
            s.rule_sub(RuleAccount::Evidence, bounty);
            s.credit(*reporter, bounty);
        }
        ChainInput::GameReleased { game } => {
            s.suspended.remove(game);
        }
        ChainInput::HouseGame { game, on } => crate::house::switch(s, *game, *on)?,
        ChainInput::HouseWindDown => crate::house::wind_down(s, fx)?,
        ChainInput::HouseRetire => crate::house::retire(s, fx)?,
        ChainInput::FwdWindDown => forward::wind_down(s, fx)?,
        ChainInput::FwdRetire => forward::retire(s, fx)?,
        ChainInput::Notice { change, epoch } => announce(s, *change, *epoch, None, fx)?,
        ChainInput::AdminNotice {
            change,
            epoch,
            emergency,
        } => announce(s, *change, *epoch, Some(*emergency), fx)?,
        ChainInput::CancelAdminNotice { change, epoch } => {
            cancel_admin_notice(s, *change, *epoch, fx)?
        }
        ChainInput::PoolAdmin { business, call } => {
            crate::biz::admin(s, *business, item, call.as_ref().clone(), fx)?
        }
        ChainInput::MemeLaunch => crate::meme_curve::launch(s)?,
        ChainInput::ArtAdmin { call } => crate::art::admin(s, call, fx)?,
        ChainInput::SpotCreatePool {
            asset,
            fee_bps,
            holder_fee_bps,
        } => spot::create_pool(s, *asset, *fee_bps, *holder_fee_bps, fx)?,
        // The PERP product's authority surface (PERP-PRODUCT §7.2): the underlier's admission
        // battery must pass before the pool's `AdmitProduct` and the market leaf land.
        ChainInput::Perp { call } => crate::perp::admin(s, item, call.as_ref(), fx)?,
        ChainInput::MmRebalance { venue, max_mine } => {
            crate::mm_guard::rebalance(s, *venue, *max_mine, fx)?
        }
        ChainInput::VaultConfigure {
            vault_fee_bps,
            maker_rebate_bps,
        } => crate::quoting_vault::configure_vault(s, *vault_fee_bps, *maker_rebate_bps, fx)?,
        ChainInput::VaultRegisterMarket {
            market,
            max_mine_inventory,
            max_base_inventory,
            min_quote_mine,
        } => crate::quoting_vault::register_market(
            s,
            *market,
            *max_mine_inventory,
            *max_base_inventory,
            *min_quote_mine,
            fx,
        )?,
        ChainInput::VaultSetContractedMaker {
            account,
            contracted,
        } => crate::quoting_vault::set_contracted_maker(s, *account, *contracted, fx)?,
        ChainInput::SpotConfigureLadder {
            asset,
            anchor_price,
            order_size_base,
            levels_per_side,
            refresh_ms,
            fee_bps,
            seed_mine,
        } => crate::quoting_vault::configure_spot_ladder(
            s,
            *asset,
            *anchor_price,
            *order_size_base,
            *levels_per_side,
            *refresh_ms,
            *fee_bps,
            *seed_mine,
            fx,
        )?,
        ChainInput::NdfConfigureGuard {
            use_spot_vwap,
            daily_volume_floor_mine,
            oi_cap_bps,
            trailing_window_days,
        } => crate::quoting_vault::configure_ndf_guard(
            s,
            *use_spot_vwap,
            *daily_volume_floor_mine,
            *oi_cap_bps,
            *trailing_window_days,
            fx,
        )?,
        ChainInput::OddsOpenMarket {
            id,
            source,
            trade_until_height,
            resolve_by_height,
            taker_fee_bps,
            vault_seed_mine,
        } => crate::odds_book::open_market(
            s,
            *id,
            source.clone(),
            *trade_until_height,
            *resolve_by_height,
            *taker_fee_bps,
            *vault_seed_mine,
            fx,
        )?,
        ChainInput::OddsUpdateSeason {
            season_id,
            team_a_score,
            team_b_score,
            finalized,
        } => crate::odds_book::update_season(
            s,
            *season_id,
            *team_a_score,
            *team_b_score,
            *finalized,
            fx,
        )?,
        ChainInput::InstallLossClaim { config } => {
            let available = s.rule_balance(RuleAccount::LossClaim);
            if s.loss_claim.is_some()
                || !s.loss_claim_nullifiers.is_empty()
                || available == 0
                || config.claimed_total != 0
                || config.merkle_root == [0u8; 32]
                || config.expires_height <= s.height
                || config.pool_cap == 0
                || config.pool_cap > available
                || config.ve_lock_bps > 10_000
            {
                return Err(Refusal::LossClaimInvalid);
            }
            validate_loss_claim_config(&s.params, config)?;
            s.loss_claim = Some(*config);
        }
        ChainInput::GradRegisterDrop { asset, tier } => {
            crate::graduation::register_drop(s, *asset, *tier, fx)?
        }
        ChainInput::InstallSeason1Points { config } => {
            let available = s.rule_balance(RuleAccount::Season1Points);
            if config.merkle_root == [0u8; 32]
                || config.current_epoch == 0
                || config.pool_cap == 0
                || config.pool_cap > s.params.season1_points_mine
                || config.launch_ms < s.params.genesis_ms
                || (config.expires_height > 0 && config.expires_height <= s.height)
            {
                return Err(Refusal::Season1PointsInvalid);
            }
            match s.season1_points {
                None => {
                    if !s.season1_points_nullifiers.is_empty()
                        || available == 0
                        || config.claimed_total != 0
                        || config.pool_cap > available
                    {
                        return Err(Refusal::Season1PointsInvalid);
                    }
                    s.season1_points = Some(*config);
                }
                Some(existing) => {
                    // Allow timelocked rolling epoch root updates while freezing launch_ms,
                    // pool_cap, expires_height, and preserving cumulative claimed_total + nullifiers.
                    if config.current_epoch <= existing.current_epoch
                        || config.launch_ms != existing.launch_ms
                        || config.pool_cap != existing.pool_cap
                        || config.claimed_total != existing.claimed_total
                        || config.expires_height != existing.expires_height
                    {
                        return Err(Refusal::Season1PointsInvalid);
                    }
                    s.season1_points = Some(*config);
                }
            }
        }
    }
    Ok(())
}
