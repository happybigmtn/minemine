//! Social Roulette, ported from games/roulette: a score race of six spins on the twelve outside
//! bets. A shared spot splits its win by stake.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod board;
pub mod game;
pub mod rules;

pub use game::{land_ms, opening_cues, Roulette, RouletteState, Stage, PITCH};
pub use rules::{configure, FeltRow, ReturnRow, RouletteOptions, Share, SpinResult};
