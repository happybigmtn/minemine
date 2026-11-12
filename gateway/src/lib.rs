//! Draupnir's gateway (GDD 10.3, "Gateways are a duty of a place"; section 11).
//!
//! - [`hub`]: what a validator serves. It takes signed transactions, streams finalized blocks
//!   with their certificates and a table's state, answers reads with proofs against the state
//!   root, and describes the chain as data. It holds no secret.
//! - [`light`]: what a client runs. It checks every block's certificate against the key of the
//!   block's term, which it reaches from the first block by the chain of handoffs, and checks
//!   every read against a certified state root.
//! - [`agent`]: a bot that plays whole heats through a gateway the way any agent would.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod agent;
pub mod hub;
pub mod light;
