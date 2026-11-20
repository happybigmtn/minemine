//! Proof harnesses for the money kernel, checked with the Kani model checker.
//!
//! `docs/build/PROOF-TRIAL.md` defines the trial these belong to; `README.md` here records what
//! each harness proved, under what bounds, and how long it took. Every harness calls the kernel's
//! own functions. One thing differs from what validators compile: under `cfg(kani)` the kernel's
//! state sits on a sorted vector and not on the standard library's B-tree, behind the same
//! interface (`mine_kernel::store`), and the record of what a block changed is left out.
#![forbid(unsafe_code)]

#[cfg(kani)]
mod art;
#[cfg(kani)]
mod forward;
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
