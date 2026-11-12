//! What the harnesses assume in place of 128-bit division.
//!
//! `mine_kernel::num::mul_div(a, b, d)` is `a * b / d` rounded down, through a 256-bit product.
//! A SAT solver cannot decide properties of a 128-bit divider in useful time (the first harness
//! here ran for ten minutes on two divisions by a constant and was stopped). So the harnesses
//! replace it with this model, which returns *any* number a rounded-down ratio could be: no larger
//! than `a` when `b <= d`, and no larger than `b` when `a <= d`. It also checks, as an assertion,
//! that the kernel never asks for a ratio with no denominator.
//!
//! A property proven against the model holds whatever the rounding is, which is more than was
//! asked. What it leaves unproven is that `mul_div` computes the exact ratio: that is held by the
//! kernel's unit tests against an independent implementation, and its proof is listed as open in
//! `docs/build/PROOF-TRIAL.md`. The parts of the rake, which depend on the exact ratio, are stated
//! in the property tests and not here.
//!
//! The model is deterministic in its arguments only through the solver's choice, so a harness
//! that calls the kernel's `part` twice on the same input gets two unrelated numbers. Harnesses
//! are written so that they do not.

/// Any value a rounded-down `a * b / d` could take.
pub fn ratio(a: u128, b: u128, d: u128) -> u128 {
    assert!(d != 0, "the kernel asked for a ratio with no denominator");
    let r: u128 = kani::any();
    if b <= d {
        kani::assume(r <= a);
    }
    if a <= d {
        kani::assume(r <= b);
    }
    if a == 0 || b == 0 {
        kani::assume(r == 0);
    }
    r
}

/// Any result `checked_mul_div` could give: nothing when there is no denominator, and otherwise
/// either nothing (the ratio did not fit) or any value a rounded-down ratio could take.
pub fn checked_ratio(a: u128, b: u128, d: u128) -> Option<u128> {
    if d == 0 || kani::any() {
        return None;
    }
    Some(ratio(a, b, d))
}
