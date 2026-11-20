//! What a phone runs (GDD 10.3, "Light clients"; section 11, "Verify").
//!
//! - [`session`]: one account's key, the transactions it signs, and a light client that turns
//!   what a gateway streams into what is proven and what is only said.
//! - [`page`]: the session as a browser calls it: text in, JSON out.
//! - `wasm`: [`page`] exported to JavaScript, when built for `wasm32-unknown-unknown`.
//! - `harness`: a chain driven in one process with real certificates, for this crate's tests and
//!   for the transcript the browser client's own tests replay. Not in the WebAssembly build.
//!
//! The browser client in `client/` holds no second implementation of a transaction's bytes, a
//! signature, a certificate's check or a proof's: all of it is this crate, compiled once.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(not(target_arch = "wasm32"))]
pub mod harness;
pub mod page;
pub mod phrase;
pub mod poker;
pub mod session;
#[cfg(target_arch = "wasm32")]
mod wasm;
