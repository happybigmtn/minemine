//! Draupnir's gateway (GDD 10.3, "Gateways are a duty of a place"; section 11).
//!
//! - [`hub`]: what a validator serves. It takes signed transactions, streams finalized blocks
//!   with their certificates and a table's state, answers reads with proofs against the state
//!   root, and describes the chain as data. It holds no secret.
//! - [`light`]: what a client runs. It checks every block's certificate against the key of the
//!   block's term, which it reaches from the first block by the chain of handoffs, and checks
//!   every read against a certified state root.
//! - [`island`]: two reads no proof covers, served as the gateway's own figures: how MINE and
//!   Embers are spread over players, and the pool's recent path.
//! - [`social`]: what each account has won and lost at the public tables by game and season,
//!   and the figures across accounts the Social tab places it among: the gateway's own count.
//! - [`trades`]: the forward's recent trades, and an account's own record of what it put in and
//!   took out: the gateway's own count.
//! - [`casino`]: the house and an account's EDGE, with the keys that prove them, and the closes
//!   and fairness tests the gateway counted from the blocks it saw.
//! - [`ws`]: the same hub for a browser, over WebSocket and plain HTTP.
//! - [`agent`]: a bot that plays whole heats through a gateway the way any agent would.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod agent;
// The hub serves a validator's finalized blocks and needs the consensus application; a client
// compiled to WebAssembly (chain/web) takes the light client and the agent's checks only.
#[cfg(not(target_arch = "wasm32"))]
pub mod casino;
#[cfg(not(target_arch = "wasm32"))]
pub mod hub;
#[cfg(not(target_arch = "wasm32"))]
pub mod island;
#[cfg(not(target_arch = "wasm32"))]
pub mod social;
#[cfg(not(target_arch = "wasm32"))]
pub mod trades;
/// The light client lives in `mine-light`, so that a device links it without the hub.
pub use mine_light::light;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;
