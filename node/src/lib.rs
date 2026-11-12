//! Draupnir's node (GDD section 10): blocks, their execution on the money kernel, the table
//! layer and the registry, the state root kept incrementally, consensus on the Commonware
//! library's Simplex with the threshold scheme, and the key ceremony that changes a term.
//!
//! `docs/build/NODE.md` describes it as built.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod app;
pub mod ceremony;
pub mod codec;
pub mod describe;
pub mod dkg;
pub mod exec;
pub mod kcodec;
pub mod keystore;
pub mod kstate;
pub mod local;
pub mod sim;
pub mod snapshot;
pub mod store;
pub mod sync;
pub mod tree;
pub mod types;
pub mod validator;
