//! The fuzz target for `apply`.
//!
//! The input is read as a script of blocks (see `mine_kernel::testkit`): the first byte chooses
//! the parameters, the rest is the script. Every block is applied and every invariant of
//! `mine_kernel::invariants` is checked after it. A breach, a panic or an overflow inside the
//! kernel is a finding.
//!
//!     cargo +nightly fuzz run apply -- -max_len=65536
#![no_main]

use libfuzzer_sys::fuzz_target;
use mine_kernel::testkit::{keys, play, quick_params};
use mine_kernel::Params;

fuzz_target!(|data: &[u8]| {
    let Some((first, script)) = data.split_first() else { return };
    let params = if first & 1 == 0 { quick_params() } else { Params::settled(keys(), 1_000_000) };
    if let Err(failure) = play(params, script, 100_000, |_, _, _, _| {}) {
        panic!("{failure:?}");
    }
});
