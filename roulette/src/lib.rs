//! Social Roulette, ported from the app's games/roulette: a score race of six spins on nine
//! spots, one chip a tap. A shared spot splits its win by stake.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod board;
pub mod game;
pub mod house;
pub mod rules;

pub use game::{land_ms, opening_cues, state_from_json, Roulette, RouletteState, Stage, PITCH};
pub use rules::{configure, FeltRow, ReturnRow, RouletteOptions, Share, SpinResult};
