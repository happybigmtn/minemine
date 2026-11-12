//! Mining by the minute (GDD 9.1 and 11A), as a pure module the kernel calls.
//!
//! A share of every minute's pool for that minute's piece of work, settled by the hour:
//!
//! - [`piece`]: a minute's input, fixed when the minute opens, and the work on it.
//! - [`claim`]: the hourly claim, the lot that picks which pieces must be proven, and the
//!   check that proves them.
//! - [`minute`]: the same by the minute, as the chain carries it: a claim a minute with a
//!   commitment to the piece's output, the lot over an account's claimed minutes, and the
//!   check of a proven minute.
//! - [`schedule`]: how much MINE an hour and a minute may mint.
//! - [`lane`]: the room the mining lane has, and the part kept for accounts that have
//!   never claimed.
//! - [`state`]: the machine that holds it together. The kernel feeds it blocks and
//!   transactions; it answers with refusals or with [`state::Effect`]s, of which the one
//!   that moves money is [`state::Effect::Credited`].
//! - [`miner`]: what a device keeps for an hour, to build its claim and answer its lot.
//! - [`odds`]: what claiming more than was done is worth, computed exactly.
//!
//! Nothing here reads a clock, uses floating point, or iterates an unordered collection.
//! Amounts are `u128` in MINE's smallest unit. `docs/build/MINING.md` is the
//! specification; `LANE-REPORT.md` beside this crate says what the kernel must do with it.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod claim;
pub mod lane;
pub mod miner;
pub mod minute;
pub mod odds;
pub mod params;
pub mod piece;
pub mod schedule;
pub mod state;

pub use draupnir_entropy as entropy;

/// An account: its 32-byte public key, as the chain's other crates hold it.
pub type Account = [u8; 32];
