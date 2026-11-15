//! The EDGE engine's pure casino rules and exact wager laws, vendored from rsociety-company
//! `products/edge` at a pinned commit (`VENDOR.md`). The casino on the Draupnir chain settles
//! every book by these functions (`docs/build/CASINO-SPEC.md`, "The engine").
//!
//! Nothing here draws: a round's pocket or cards are given to it. The chain draws them from the
//! round's seed (`mine-house`).
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod american_roulette;
pub mod baccarat;
pub mod blackjack;
pub mod card;
pub mod craps;
pub mod dragon_tiger;
pub mod law;

/// The repository the rules were copied from.
pub const SOURCE_REPOSITORY: &str = "happybigmtn/rsociety-company, products/edge";

/// The commit they were copied at.
pub const SOURCE_COMMIT: &str = "ac167797b18903b9ad1ae7cd03cc04279cb328df";
