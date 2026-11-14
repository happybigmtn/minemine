//! The casino (GDD 9.15 and decision 144; `docs/build/CASINO-SPEC.md`; `docs/build/HOUSE-API.md`):
//! one player against the house, at the standard payouts of the EDGE engine's games.
//!
//! The kernel holds the money (`mine_kernel::house`, EDGE-1 at stage 1): the stake, admission by
//! A1 to A4, settlement with principal first and the FIFO queue, EDGE at κ = 1 and the daily
//! close. This crate is the layer above it that knows the games, and its rules are the vendored
//! engine's (`mine-edge-rules`): it checks a book against the catalogue, quotes its maximum profit
//! and its exact expected cost C, waits for the chain's seed of the view after the bet's block,
//! draws the round from that seed alone, settles it by the engine's rule and hands the kernel
//! what the book returns. It keeps each account's casino leaf: rounds, staked, returned and EDGE.
//!
//! This build plays American Roulette and Dragon Tiger, the first slice of the casino.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::float_arithmetic)]

pub mod codec;
pub mod draw;
pub mod games;
pub mod round;
pub mod state;
pub mod view;

pub use games::{Bet, GAMES};
pub use round::{Quote, Settled};
pub use state::{HouseAct, HouseBet, HouseEvent, Houses, Record, Round, Stage, Totals};
