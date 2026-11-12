//! The TypeScript's float arithmetic where a game's timing uses it, in whole numbers.
//!
//! `Math.round(throwMs * 0.7)` is not `round(7 * throwMs / 10)`: 0.7 is not a double, and the
//! product of `45` and the double nearest 0.7 is rounded to 31.499999999999996, so the
//! TypeScript gives 31 where exact arithmetic gives 32 (1,170 of the values from 0 to 60,000
//! differ). The port computes the double the TypeScript computes: the product of a whole number
//! and a double constant, rounded to 53 significant bits, ties to even, as IEEE 754 does. The
//! test in `tests/jsnum.rs` checks every value an option allows against the float.

/// A double constant as `mantissa / 2^shift`.
#[derive(Clone, Copy, Debug)]
pub struct Double {
    pub mantissa: u64,
    pub shift: u32,
}

/// The double nearest 0.7.
pub const POINT_SEVEN: Double = Double {
    mantissa: 6_305_039_478_318_694,
    shift: 53,
};

/// A double as `value / 2^shift`, exact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fixed {
    pub value: u128,
    pub shift: u32,
}

/// The double the TypeScript computes for `t * d`, for a whole `t` from 0 to 2^53.
pub fn mul(t: i64, d: Double) -> Fixed {
    let exact = u128::from(t.unsigned_abs()) * u128::from(d.mantissa);
    let bits = 128 - exact.leading_zeros();
    let value = if bits <= 53 {
        exact
    } else {
        let drop = bits - 53;
        let mut kept = exact >> drop;
        let rest = exact & ((1u128 << drop) - 1);
        let half = 1u128 << (drop - 1);
        if rest > half || (rest == half && kept & 1 == 1) {
            kept += 1;
        }
        kept << drop
    };
    Fixed {
        value,
        shift: d.shift,
    }
}

/// `Math.round` of a non-negative double: the nearest whole number, a half up.
pub fn round(x: Fixed) -> i64 {
    ((x.value + (1u128 << (x.shift - 1))) >> x.shift) as i64
}

/// `Math.floor` of a non-negative double.
pub fn floor(x: Fixed) -> i64 {
    (x.value >> x.shift) as i64
}
