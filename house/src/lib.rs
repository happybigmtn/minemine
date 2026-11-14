//! House mode (GDD decisions 143 and 144; `docs/build/HOUSE-MODE.md`; `docs/build/HOUSE-API.md`):
//! every live table, one player against the house bank, at exact true odds.
//!
//! The kernel holds the money (`mine_kernel::house`): the stake, the bank's cover, the fee. This
//! crate is the layer above it that knows the games: it checks a bet, works out its cover over
//! every outcome, waits for the chain's seed of the view after the bet's block, draws the round
//! from that seed alone, prices every return in exact fractions with its last unit drawn, and
//! hands the kernel what the round returns. It keeps each account's house leaf: what it staked
//! and got back, the fee it paid, and what zero edge saved it.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::float_arithmetic)]

pub mod baccarat;
pub mod blackjack;
pub mod schedule;
pub mod codec;
pub mod draw;
pub mod frac;
pub mod games;
pub mod round;
pub mod state;
pub mod view;

pub use games::{Bet, GAMES};
pub use round::{Move, Play, Settled, Stepped};
pub use state::{HouseAct, HouseBet, HouseEvent, Houses, Record, Round, Stage, Totals};
