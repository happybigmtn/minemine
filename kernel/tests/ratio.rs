//! `num::mul_div` is the one place a product of two amounts is formed, and every ratio in the
//! kernel goes through it. Here it is held to its definition, `floor(a * b / d)`, by an
//! independent 256-bit multiplication written with 32-bit limbs: nothing below shares code with
//! `num.rs`.

use mine_kernel::num::checked_mul_div;
use proptest::prelude::*;

/// `a * b` as eight 32-bit limbs, least significant first.
fn product(a: u128, b: u128) -> [u32; 8] {
    let limbs = |x: u128| {
        [
            x as u32,
            (x >> 32) as u32,
            (x >> 64) as u32,
            (x >> 96) as u32,
        ]
    };
    let (a, b) = (limbs(a), limbs(b));
    let mut out = [0u32; 8];
    for i in 0..4 {
        let mut carry = 0u64;
        for j in 0..4 {
            let t = a[i] as u64 * b[j] as u64 + out[i + j] as u64 + carry;
            out[i + j] = t as u32;
            carry = t >> 32;
        }
        out[i + 4] = carry as u32;
    }
    out
}

/// `x - y` if `x >= y`.
fn minus(x: [u32; 8], y: [u32; 8]) -> Option<[u32; 8]> {
    let mut out = [0u32; 8];
    let mut borrow = 0i64;
    for i in 0..8 {
        let t = x[i] as i64 - y[i] as i64 - borrow;
        out[i] = t.rem_euclid(1 << 32) as u32;
        borrow = if t < 0 { 1 } else { 0 };
    }
    (borrow == 0).then_some(out)
}

fn low(x: [u32; 8]) -> Option<u128> {
    (x[4..] == [0; 4])
        .then(|| x[0] as u128 | (x[1] as u128) << 32 | (x[2] as u128) << 64 | (x[3] as u128) << 96)
}

fn high(x: [u32; 8]) -> u128 {
    x[4] as u128 | (x[5] as u128) << 32 | (x[6] as u128) << 64 | (x[7] as u128) << 96
}

/// Numbers of every size: a random 128-bit number shifted right by a random amount.
fn sized() -> impl Strategy<Value = u128> {
    (any::<u128>(), 0u32..128).prop_map(|(x, s)| x >> s)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200_000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn mul_div_is_the_ratio_rounded_down(a in sized(), b in sized(), d in sized()) {
        let ab = product(a, b);
        match checked_mul_div(a, b, d) {
            Some(q) => {
                // q * d <= a * b < (q + 1) * d
                prop_assert!(d != 0);
                let rest = minus(ab, product(q, d));
                prop_assert!(rest.is_some(), "q * d passed a * b");
                let rest = low(rest.unwrap());
                prop_assert!(rest.is_some_and(|r| r < d), "the remainder is not below d");
            }
            // Refused exactly when there is no denominator or the ratio does not fit in 128 bits.
            None => prop_assert!(d == 0 || high(ab) >= d),
        }
    }
}
