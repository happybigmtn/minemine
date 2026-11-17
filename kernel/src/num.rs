//! Integer arithmetic for money. Every amount is a `u128` count of the smallest unit. Products of
//! two amounts do not fit in 128 bits (all MINE is 10^27 units), so every multiply-then-divide goes
//! through a 256-bit intermediate here and nowhere else.
//!
//! `add` and `sub` stop the kernel if they overflow, in every build profile. With all MINE at
//! 10^27 units and every stored amount bounded by what exists, neither can: that is a proof
//! obligation (`docs/build/PROOF-TRIAL.md`), and until it is discharged a wrong sum halts the chain
//! in the open instead of wrapping in silence.

use core::cmp::Ordering;

/// An amount of MINE, of Embers or of rake credits, in the smallest unit.
pub type Amount = u128;

/// The denominator of a basis point.
pub const BPS: Amount = 10_000;

/// `a + b`, stopping the kernel on overflow.
#[inline]
pub fn add(a: Amount, b: Amount) -> Amount {
    match a.checked_add(b) {
        Some(v) => v,
        None => panic!("kernel arithmetic: a sum passed 2^128"),
    }
}

/// `a - b`, stopping the kernel if `b` is larger.
#[inline]
pub fn sub(a: Amount, b: Amount) -> Amount {
    match a.checked_sub(b) {
        Some(v) => v,
        None => panic!("kernel arithmetic: a difference fell below zero"),
    }
}

/// The full 256-bit product of two 128-bit numbers, as (high half, low half).
pub fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    const MASK: u128 = (1 << 64) - 1;
    let (a1, a0) = (a >> 64, a & MASK);
    let (b1, b0) = (b >> 64, b & MASK);
    let low = a0 * b0;
    let mid1 = a1 * b0;
    let mid2 = a0 * b1;
    let high = a1 * b1;
    // No term here can overflow: each is a sum of at most three numbers below 2^64.
    let carry = ((low >> 64) + (mid1 & MASK) + (mid2 & MASK)) >> 64;
    let lo = low.wrapping_add(mid1 << 64).wrapping_add(mid2 << 64);
    let hi = high + (mid1 >> 64) + (mid2 >> 64) + carry;
    (hi, lo)
}

/// The quotient of the 256-bit number (`hi`, `lo`) by `d`, rounded down. `None` when `d` is zero or
/// the quotient does not fit in 128 bits (which is exactly when `hi >= d`).
pub fn div_wide(hi: u128, lo: u128, d: u128) -> Option<u128> {
    div_rem_wide(hi, lo, d).map(|(q, _)| q)
}

/// The quotient and the remainder of the 256-bit number (`hi`, `lo`) by `d`. `None` when `d` is
/// zero or the quotient does not fit in 128 bits (which is exactly when `hi >= d`).
pub fn div_rem_wide(hi: u128, lo: u128, d: u128) -> Option<(u128, u128)> {
    if d == 0 || hi >= d {
        return None;
    }
    if hi == 0 {
        return Some((lo / d, lo % d));
    }
    // Schoolbook division, one bit at a time. The running remainder stays below `d`.
    let mut rem = hi;
    let mut q: u128 = 0;
    let mut i = 128;
    while i > 0 {
        i -= 1;
        let carry = rem >> 127;
        rem = (rem << 1) | ((lo >> i) & 1);
        if carry == 1 || rem >= d {
            rem = rem.wrapping_sub(d);
            q |= 1 << i;
        }
    }
    Some((q, rem))
}

/// Divides a 256-bit numerator by an at-most-129-bit denominator, returning the
/// quotient and wide remainder. `None` for zero, a wider denominator, or a
/// quotient that does not fit in 128 bits.
pub(crate) fn div_rem_wide_129(n: (u128, u128), d: (u128, u128)) -> Option<(u128, (u128, u128))> {
    if d.0 > 1 {
        return None;
    }
    if d.0 == 0 {
        return div_rem_wide(n.0, n.1, d.1).map(|(q, rem)| (q, (0, rem)));
    }
    // d >= 2^128, so the high half is already a valid remainder and the quotient
    // fits. Each shift stays below 2*d (at most 130 bits).
    let mut rem = (0, n.0);
    let mut q = 0;
    for i in (0..128).rev() {
        rem = (
            (rem.0 << 1) | (rem.1 >> 127),
            (rem.1 << 1) | ((n.1 >> i) & 1),
        );
        if cmp_wide(rem, d) != Ordering::Less {
            rem = sub_wide(rem, d);
            q |= 1 << i;
        }
    }
    Some((q, rem))
}

/// `a + b` on 256-bit `(hi, lo)` pairs, stopping the kernel on carry-out like `add`.
pub fn add_wide(a: (u128, u128), b: (u128, u128)) -> (u128, u128) {
    let (lo, c1) = a.1.overflowing_add(b.1);
    let (hi, c2) = a.0.overflowing_add(b.0);
    let (hi, c3) = hi.overflowing_add(u128::from(c1));
    if c2 || c3 {
        panic!("kernel arithmetic: a wide sum passed 2^256");
    }
    (hi, lo)
}

/// `a - b` on 256-bit `(hi, lo)` pairs, stopping the kernel if `b` is larger.
pub fn sub_wide(a: (u128, u128), b: (u128, u128)) -> (u128, u128) {
    let (lo, c1) = a.1.overflowing_sub(b.1);
    let (hi, c2) = a.0.overflowing_sub(b.0);
    let (hi, c3) = hi.overflowing_sub(u128::from(c1));
    if c2 || c3 {
        panic!("kernel arithmetic: a wide difference fell below zero");
    }
    (hi, lo)
}

/// The order of two 256-bit `(hi, lo)` numbers.
pub fn cmp_wide(a: (u128, u128), b: (u128, u128)) -> Ordering {
    a.cmp(&b)
}

/// `a * b / d`, rounded down, or `None` when `d` is zero or the result does not fit.
pub fn checked_mul_div(a: Amount, b: Amount, d: Amount) -> Option<Amount> {
    if let Some(p) = a.checked_mul(b) {
        return p.checked_div(d);
    }
    let (hi, lo) = mul_wide(a, b);
    div_wide(hi, lo, d)
}

/// `a * b / d`, rounded down. The kernel only calls it where `b <= d` or `a <= d`, so the result is
/// no larger than the other factor and always fits; anything else stops the kernel.
pub fn mul_div(a: Amount, b: Amount, d: Amount) -> Amount {
    match checked_mul_div(a, b, d) {
        Some(v) => v,
        None => panic!("kernel arithmetic: a ratio had no denominator or did not fit"),
    }
}

/// `bps` basis points of `amount`, rounded down.
pub fn part(amount: Amount, bps: u32) -> Amount {
    mul_div(amount, bps as Amount, BPS)
}

/// Compares `a * b` with `c * d` without losing the high half.
pub fn cmp_products(a: u128, b: u128, c: u128, d: u128) -> Ordering {
    mul_wide(a, b).cmp(&mul_wide(c, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn division_with_a_129_bit_denominator_is_exact_and_checked() {
        assert_eq!(div_rem_wide_129((0, 55), (0, 4)), Some((13, (0, 3))));
        assert_eq!(
            div_rem_wide_129((u128::MAX, u128::MAX), (1, 0)),
            Some((u128::MAX, (0, u128::MAX)))
        );
        assert_eq!(
            div_rem_wide_129((u128::MAX, u128::MAX), (1, u128::MAX)),
            Some((1 << 127, (0, (1 << 127) - 1)))
        );
        assert_eq!(div_rem_wide_129((1, 0), (1, 1)), Some((0, (1, 0))));
        assert_eq!(div_rem_wide_129((0, 1), (0, 0)), None);
        assert_eq!(div_rem_wide_129((0, 1), (2, 0)), None);
        assert_eq!(div_rem_wide_129((u128::MAX, 0), (0, u128::MAX)), None);
    }

    #[test]
    fn wide_product_matches_the_narrow_one_where_both_fit() {
        for &(a, b) in &[
            (0u128, 0u128),
            (1, 1),
            (u64::MAX as u128, u64::MAX as u128),
            (12345, 1 << 100),
            (3, u128::MAX / 3),
        ] {
            assert_eq!(mul_wide(a, b), (0, a * b));
        }
    }

    #[test]
    fn wide_product_of_the_largest_numbers() {
        // (2^128 - 1)^2 = 2^256 - 2^129 + 1.
        assert_eq!(mul_wide(u128::MAX, u128::MAX), (u128::MAX - 1, 1));
    }

    #[test]
    fn ratio_is_exact_past_128_bits() {
        let all = 1_000_000_000u128 * 1_000_000_000_000_000_000;
        assert_eq!(mul_div(all, all, all), all);
        assert_eq!(mul_div(all, all - 1, all), all - 1);
        assert_eq!(mul_div(u128::MAX, u128::MAX, u128::MAX), u128::MAX);
        assert_eq!(mul_div(u128::MAX, 7, 14), u128::MAX / 2);
        assert_eq!(checked_mul_div(u128::MAX, 2, 1), None);
        assert_eq!(checked_mul_div(5, 5, 0), None);
    }

    #[test]
    fn products_compare_past_128_bits() {
        assert_eq!(cmp_products(u128::MAX, 2, u128::MAX, 3), Ordering::Less);
        assert_eq!(
            cmp_products(1 << 100, 1 << 100, 1 << 120, 1 << 80),
            Ordering::Equal
        );
    }
}
