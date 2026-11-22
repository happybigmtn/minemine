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
mod day;
pub mod effect;
pub mod forward;
pub mod hearth;
pub mod house;
pub mod input;
mod instruct;
pub mod invariants;
pub mod jackpot;
pub mod keys;
mod ledger;
mod market;
mod mining;
pub mod mm_guard;
pub mod num;
pub mod owners;
pub mod params;
pub mod payout;
pub mod perp;
pub mod rules;
pub mod spot;
mod staking;
pub mod state;
pub mod store;
mod tables;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod types;
pub mod underlier;
pub mod vault;

pub use apply::{apply, apply_in_place, apply_tracked, Key};
pub use art::{
    ArtAdmin, ArtDependency, ArtDependencySpec, ArtRelease, ArtReleaseScript, ArtReleaseScriptSpec,
    ArtReleaseSpec, ArtToken,
};
pub use effect::{Effect, Refusal, Returned};
pub use input::{
    Authority, Beacon, BlockInputs, ChainInput, Change, FirstCheck, HourCheck, Item, JackpotDraw,
    KeyGrant, MinerShare, MiningClose, MinuteShares, Signed, TableInput, Tx, TxBody,
};
pub use keys::{Authoriser, KeyRing, Prompted, SessionKey};
pub use mining::FIRST_CHECK_MINUTES;
pub use mm_guard::{MmGuardParams, MmGuardState, MmVenue, MmVenueState};
pub use num::Amount;
pub use owners::{OwnerChange, OwnerSet, Pending};
pub use params::{
    ForwardParams, HouseParams, Params, PoolPayout, ProjectKeys, TreasuryShares, EMBER, MINE,
};
pub use staking::weight;
pub use state::{
    Account, DayTally, EdgeAccount, EmberRule, Exposure, Forward, FwdBank, FwdObligation, Hearth,
    HouseBank, HouseRound, Instructions, JackpotPool, PoolEnd, PoolTerms, Position, Queued,
    Settled, SharedRound, Stake, State,
};
pub use types::{
    AccountId, Asset, BusinessId, GameId, Lobby, Owner, Payee, PlaceHolder, ProductId, RuleAccount,
    Side, SpotAsset, SpotSide, TableId, TableKind, PERP_BUSINESS_ID,
};
pub use vault::{Settlement, Vault, VaultSnapshot, VaultStatus};
