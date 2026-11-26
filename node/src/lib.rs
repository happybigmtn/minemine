//! Draupnir's node (GDD section 10): blocks, their execution on the money kernel, the table
//! layer and the registry, the state root kept incrementally, consensus on the Commonware
//! library's Simplex with the threshold scheme, and the key ceremony that changes a term.
//!
//! `docs/build/NODE.md` describes it as built.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

// The consensus application and the validator need a runtime and a network; a client compiled to
// WebAssembly (chain/web) takes only the bytes, the execution and the proofs.
pub mod admin;
pub mod anchor;
#[cfg(not(target_arch = "wasm32"))]
pub mod app;
pub mod ceremony;
pub mod codec;
pub mod custody_codec;
pub mod describe;
pub mod dkg;
pub mod drpsnap3;
pub mod exec;
pub mod genesis_file;
pub mod kcodec;
pub mod keystore;
pub mod kstate;
pub mod local;
pub mod mempool;
pub mod mining;
pub mod sim;
pub mod snapshot;
pub mod state_store;
pub mod store;
pub mod sync;
pub mod tree;
pub mod types;
#[cfg(not(target_arch = "wasm32"))]
pub mod validator;
pub mod wallet;
