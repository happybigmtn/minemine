//! The heat engine, ported from platform/core. Everything here runs inside consensus: integers
//! only, ordered maps only, no clock. The caller hands in the time.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod api;
pub mod hash;
pub mod heat;
pub mod json;
pub mod log;
pub mod rank;
pub mod rng;
pub mod run;

pub use api::*;
pub use hash::{hex, keccak256, parse_hex, parse_seed, word_i64, word_u128, Hash};
pub use heat::{action_cue, Heat, HeatEvent, HeatResult, HeatStatus, PaidSeat, SeatInit};
pub use json::Json;
pub use log::{
    decode_log, encode_log, hash_log, replay, HeatLog, LoggedAction, LoggedSeat, ReplayResult,
};
pub use rank::*;
pub use rng::{derive_round_seed, local_seed, pick, shuffle, Rng, Seed, SeedSource, INIT_ROUND};
pub use run::{check_action, validate_config, Run, MAX_PHASES};
