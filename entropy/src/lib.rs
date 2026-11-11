//! The chain's own randomness.
//!
//! - [`vdf`]: the delay function, `t` squarings in a row modulo RSA-2048, and Wesolowski's
//!   proof that they were done. Mining's piece of work, the hourly beacon and the delay of
//!   a staked round are all this one function at different lengths.
//! - [`beacon`]: the hourly value made from the root of the hour's mining claims put
//!   through one more delay, and the draws taken from it.
//! - [`seat`]: a round's randomness, made from every seat's own committed secret.
//! - [`merkle`], [`hash`]: the tree and the framing the rest is built on.
//!
//! Everything here is a pure function of its inputs: no clock, no floating point, no
//! unordered collection, no source of randomness of its own. `docs/build/MINING.md` is the
//! specification a client author works from.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod beacon;
pub mod hash;
pub mod merkle;
pub mod modulus;
pub mod mont;
pub mod prime;
pub mod seat;
pub mod vdf;
