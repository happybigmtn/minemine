//! Off-chain house bots, ported from platform/core/src/bots.ts and games/roulette/src/strategies.ts.
//! Nothing here runs in consensus: a bot is a client that reads a view and sends actions, so it
//! may use floats. The arithmetic follows the JavaScript exactly, so a Rust bot and a TypeScript
//! bot given the same seed play the same heat.
#![forbid(unsafe_code)]

pub mod bots;
pub mod strategies;

pub use bots::{drive, play_heat, BotTiming, Bots, PlayedHeat, Table, BOT_TIMING};
pub use strategies::{
    house_mix, house_timing, parse_strategy, preset, presets, Strategy, StrategyDoc,
};

use mine_core::Rng;

/// A float in [0, 1): the TypeScript `Rng.next`.
pub fn next_f64(rng: &mut Rng) -> f64 {
    rng.next_u32() as f64 / 4_294_967_296.0
}

/// JavaScript's Math.round: halves go up.
pub fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}
