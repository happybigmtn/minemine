//! The table layer of Draupnir (GDD 10.2): lobbies and ticks, seating, the heat engine, ranking
//! the seats and dividing a table's pool by place.
//!
//! It is the middle of three layers. Below it, the money kernel (`mine-kernel`) holds every
//! balance; the table layer reaches it only through `TableInput`, which can seat held buy-ins,
//! release one, and divide one table's pool among that table's seats. Above it, each game is a
//! crate behind [`games::Play`], which can return only scores for its own table.
//!
//! This layer is not proven, and says so. It is held to the engine's recorded heats (through
//! `mine-core`), to the tests here, and to the kernel's check that every division adds up to the
//! pool less the rake: a fault here can misdirect one pool and cannot create or destroy MINE.
//!
//! Nothing here reads a clock, draws a random number of its own, uses a float or walks an
//! unordered collection.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::float_arithmetic)]

pub mod entropy;
pub mod games;
pub mod rules;
pub mod seating;
pub mod snapshot;
pub mod state;

pub use entropy::{chain_root, link_at, Commit, Delay, DelayOutput, HashDelay};
pub use rules::{Event, FaultKind, Refusal, Rules, TierRules};
pub use state::{
    apportion, house_draw, seal_and_reveal, seal_hash, settle_places, Ctx, PlayCall, Seal,
    SeedId, Stage, Table, Tables, MAX_SEALED,
};

pub use mine_kernel::GameId;
