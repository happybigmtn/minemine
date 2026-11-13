//! The forward on MINE's launch price (GDD 9.5; `docs/build/FORWARD-BUILD.md`, section 4): what
//! a share is paid at expiry never passes the MINE of its set, whatever the settlement price and
//! whatever the division rounds to.
//!
//! Stated on `mine_kernel::forward::buy_pay` and `sell_pay`, the functions the kernel pays every
//! position with. The 128-bit division is replaced by the model (`model.rs`) and the comparison
//! of two 256-bit products by any ordering, so the proofs hold for every rounding: the bound
//! comes from the functions' own clamps, not from the arithmetic being exact.
//!
//! What this does not prove, and why: that a Buy share and a Sell share of one set are paid no
//! more than the set between them needs the two payouts to round the same quotient, which the
//! model does not keep across two calls; and that a settled contract's reserve covers the sum of
//! its accounts' payouts is a sum over a map of any size, which needs induction. Both are held by
//! the property tests (`chain/kernel/tests/properties_forward.rs`) and by `check_block`.

use core::cmp::Ordering;
use mine_kernel::forward::{buy_pay, sell_pay};

use crate::model::checked_ratio;
use crate::ALL_MINE;

/// Any ordering two products could have.
fn any_order(_a: u128, _b: u128, _c: u128, _d: u128) -> Ordering {
    match kani::any::<u8>() % 3 {
        0 => Ordering::Less,
        1 => Ordering::Equal,
        _ => Ordering::Greater,
    }
}

/// Shares and a set whose MINE is no more than all MINE: what a pot can hold.
fn any_holding() -> (u128, u128) {
    let (shares, set): (u128, u128) = (kani::any(), kani::any());
    kani::assume(shares <= ALL_MINE && set <= ALL_MINE);
    // The product is taken in 64-bit halves the solver can decide: both factors under 2^64
    // here, which covers every holding of a floor from the opening one up (a set of at most
    // 2 * 10^12 units) and every count of shares all MINE could back.
    kani::assume(shares <= u64::MAX as u128 && set <= u64::MAX as u128);
    (shares, set)
}

/// A Sell share is never paid more than its set, at any price, zero and the largest among them.
#[kani::proof]
#[kani::stub(mine_kernel::num::checked_mul_div, checked_ratio)]
fn a_sell_share_is_never_paid_more_than_its_set() {
    let (shares, set) = any_holding();
    let (floor, price): (u128, u128) = (kani::any(), kani::any());
    let paid = sell_pay(shares, set, floor, price);
    assert!(paid <= shares * set);
}

/// A Buy share is never paid more than its set and never less than nothing: the subtraction
/// in `buy_pay` cannot go below zero whatever the division and the comparison return.
#[kani::proof]
#[kani::stub(mine_kernel::num::checked_mul_div, checked_ratio)]
#[kani::stub(mine_kernel::num::cmp_products, any_order)]
fn a_buy_share_is_never_paid_more_than_its_set_or_less_than_nothing() {
    let (shares, set) = any_holding();
    let (floor, price): (u128, u128) = (kani::any(), kani::any());
    let paid = buy_pay(shares, set, floor, price);
    assert!(paid <= shares * set);
}
