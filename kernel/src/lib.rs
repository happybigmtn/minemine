//! The money kernel of Draupnir.
//!
//! One pure function, [`apply`], takes a [`State`] and a block's [`BlockInputs`] and returns the
//! next state with the [`Effect`]s of the block. Everything that can move MINE or Embers is inside
//! it and nothing else is: accounts and transfers, the mint rule, held buy-ins and table pools,
//! staking and rake credits, the day's payment, the Ember's pool with its batch and its bank,
//! standing instructions, the last batch, and the lanes and allowances that stand in for fees.
//!
//! What it is held to:
//!
//! - No I/O, no clock but the block's time, no randomness but the block's beacon, no floating
//!   point, no unordered collection, no `unsafe`, and no dependency: not on the consensus library,
//!   not on a hash, not on a signature scheme.
//! - Money is `u128` in the smallest unit. Every product of two amounts goes through `num`.
//! - Every refusal is a typed [`Refusal`]. `apply` returns for every input.
//! - The invariants of `GDD.md` section 10.7 are executable in [`invariants`]. Debug builds check
//!   them after every block.
//!
//! `docs/build/KERNEL.md` describes the state, every transaction, the parameters and the plan;
//! `docs/build/PROOF-TRIAL.md` says how it is to be proven and what has been.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::float_arithmetic)]

mod apply;
pub mod art;
pub mod art_hash;
pub mod biz;
pub mod custody;
mod day;
pub mod effect;
pub mod fee_router;
pub mod fee_split;
pub mod forward;
pub mod graduation;
pub mod hearth;
pub mod house;
pub mod input;
mod instruct;
pub mod invariants;
pub mod jackpot;
pub mod keys;
pub mod meme_curve;
mod ledger;
mod market;
mod mining;
pub mod mm_guard;
pub mod num;
pub mod odds_book;
pub mod owners;
pub mod params;
pub mod payout;
pub mod perp;
pub mod quoting_vault;
pub mod rules;
pub mod spot;
pub mod staking;
pub mod state;
pub mod store;
mod tables;
#[cfg(kani)]
mod kani_proofs;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod types;
pub mod underlier;
pub mod vault;

pub use apply::{
    apply, apply_in_place, apply_tracked, apply_with_max_version, check_h3_module_active,
    loss_claim_leaf, loss_claim_node, season1_points_leaf, season1_points_node,
    season1_release_ceiling, validate_loss_claim_config, verify_loss_claim_eligibility,
    verify_loss_claim_proof, verify_season1_points_proof, Key,
};
pub use art::{
    art_is_burned, ArtAdmin, ArtDependency, ArtDependencySpec, ArtRelease, ArtReleaseScript,
    ArtReleaseScriptSpec, ArtReleaseSpec, ArtToken,
};
pub use effect::{Effect, FeeBurnSource, Refusal, Returned};
pub use input::{
    Authority, Beacon, BlockInputs, ChainInput, Change, FirstCheck, HourCheck, Item, JackpotDraw,
    KeyGrant, MinerShare, MiningClose, MinuteShares, Signed, TableInput, Tx, TxBody,
};
pub use keys::{Authoriser, KeyRing, Prompted, SessionKey};
pub use mining::FIRST_CHECK_MINUTES;
pub use fee_split::{FeeBucket, FeeProduct, FeeWaterfall};
pub use graduation::{DropGraduation, GradCommit, GradStage, GradTier};
pub use meme_curve::{MemeAuction, TickerKey, TickerMarket, TickerOrder};
pub use mm_guard::{MmGuardParams, MmGuardState, MmVenue, MmVenueState};
pub use num::Amount;
pub use odds_book::{
    HousePredicate, OddsMarket, OddsOrder, OddsOrderOwner, OddsOutcome, OddsPosition,
    OddsResolution, OddsSeason, OddsSide, OddsSource,
};
pub use owners::{OwnerChange, OwnerSet, Pending};
pub use params::{
    ForwardParams, HouseParams, Params, PoolPayout, ProjectKeys, TreasuryShares, EMBER, MINE,
};
pub use quoting_vault::{
    LadderRung, MakerQuote, MakerScore, NdfVwapGuard, ProtocolVault, QuotedMarket, SpotLadder,
    VaultMarket,
};
pub use spot::SpotLpReward;
pub use staking::{weight, LockOrigin, VeLock, VePool};
pub use state::{
    rsd_amount, rsd_custody_proposal_key, rsd_session_key, rsd_spot_limit_key, rsd_waiting_key,
    Account, BridgeIssuerMode, BridgeState, DayTally, EdgeAccount, EmberRule, Exposure, Forward,
    FwdBank, FwdObligation, Hearth, HouseBank, HouseRound, Instructions, JackpotPool,
    LossClaimConfig, OracleFeedState, PendingUpgrade, PoolEnd, PoolTerms, Position, Queued,
    Season1PointsState, Settled, SharedRound, Stake, State, StorageDeposit, ValidatorBond,
    CURRENT_SCHEMA_VERSION, INITIAL_RULES_VERSION, KEEPER_BOUNTY_BPS, MAX_BLOCK_STATE_OPS,
    MAX_CLOSES_RETAINED, MAX_SUPPORTED_RULES_VERSION, RECEIPT_RETENTION_BLOCKS,
    RSD_KIND_CUSTODY_PROPOSAL, RSD_KIND_LOSS_CLAIM, RSD_KIND_SESSION, RSD_KIND_SPOT_LIMIT,
    RSD_KIND_WAITING, RSD_MIN_DEPOSIT, RSD_PER_BYTE, RSD_TTL_BLOCKS, RULES_SCHEMAS, SEASON1_DAY_MS,
    SEASON1_RELEASE_DAYS,
};
pub use types::{
    business_ids, AccountId, Asset, AssetId, BusinessId, GameId, Lobby, Owner, Payee, PlaceHolder,
    ProductId, RuleAccount, Side, SpotAsset, SpotSide, StakeToken, TableId, TableKind,
    PERP_BUSINESS_ID,
};
pub use vault::{Settlement, Vault, VaultSnapshot, VaultStatus};
