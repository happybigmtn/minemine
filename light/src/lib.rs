//! The light client every device runs, and a miner's reads through it.
//!
//! - [`light`]: blocks are taken only with their finality certificate under the key of the
//!   block's term, which the client reaches from its anchor by the chain of handoffs; a read is
//!   taken only with a proof against the state root of a block it verified.
//! - [`mining`]: a miner's reads of the mining leaves (a minute's opening, an hour, an account's
//!   claims) held against a verified root, refused when stale, and the rule for when an hour is
//!   final. The browser's session (`chain/web`) and the Android miner (`android/miner-core`)
//!   both call it, so that a phone and a tab believe the same things for the same reasons.
//!
//! One crate, so that the certificate and proof checks have one implementation: the gateway
//! re-exports [`light`] (`mine_gateway::light`), and a device links this crate without the
//! gateway's hub, agents and tables.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod eip2537;
pub mod light;
pub mod mining;
