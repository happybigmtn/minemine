//! Proof harnesses for the money kernel, checked with the Kani model checker.
//!
//! `docs/build/PROOF-TRIAL.md` defines the trial these belong to; `README.md` here records what
//! each harness proved, under what bounds, and how long it took. Every harness calls the kernel
//! crate as the validators compile it: nothing in `chain/kernel` is rewritten for the proofs.
#![forbid(unsafe_code)]

#[cfg(kani)]
mod model;
#[cfg(kani)]
mod pool;
#[cfg(kani)]
mod supply;
#[cfg(kani)]
mod table;

/// All MINE there can ever be, in the smallest unit: one billion with eighteen decimals.
pub const ALL_MINE: u128 = 1_000_000_000 * 1_000_000_000_000_000_000;
