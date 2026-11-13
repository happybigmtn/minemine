//! The three skill tables of GDD section 7 on the chain: Roulette with lanterns, Dragon Tiger and
//! Craps, each a [`mine_core::GameModule`] built on one shared kit (`kit.rs`, a port of
//! `app/platform/core/src/kit.ts`): a heat in three parts with a weighted finish, sparks and their
//! refill, sealed choices that open together, and a tie round for a paid place.
//!
//! The rules are the app's (`app/games/{roulette,dragon-tiger,craps}/src`), held to them by
//! `chain/conformance/tests/skill.rs`: the same inputs give the same events, states, views,
//! scores and payouts, byte for byte. Everything here is whole numbers: no float decides a
//! score, a pot or a place. `docs/build/CHAIN-TABLES.md` is the design.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod craps;
pub mod double;
pub mod dragon_tiger;
pub mod house;
pub mod kit;
pub mod read;
pub mod roulette;

pub use craps::Craps;
pub use dragon_tiger::DragonTiger;
pub use roulette::Roulette;
