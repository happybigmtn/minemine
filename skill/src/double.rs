//! The doubles the TypeScript computes for the one display value a view rounds from a float sum
//! (Dragon Tiger's `others`), in whole numbers: every operation exact and then rounded to the
//! nearest double, ties to even, as IEEE 754 does. Only non-negative values occur. The same
//! arithmetic as `chain/dream-catcher/src/float.rs`, which `tests/float.rs` there checks against
//! the machine's doubles; `tests/double.rs` here checks the sums this crate takes.

/// A non-negative double, exactly: `m * 2^e`, with `m` under 2^53.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Double {
    pub m: u128,
    pub e: i32,
}

fn bits(n: u128) -> u32 {
    128 - n.leading_zeros()
}

/// The double nearest `n * 2^e`, where `sticky` says the exact value is a little more than that.
fn round(n: u128, e: i32, sticky: bool) -> Double {
    let b = bits(n);
    if b <= 53 {
        return Double { m: n, e };
    }
    let drop = b - 53;
    let mut kept = n >> drop;
    let rest = n & ((1u128 << drop) - 1);
    let half = 1u128 << (drop - 1);
    if rest > half || (rest == half && (sticky || kept & 1 == 1)) {
        kept += 1;
    }
    if bits(kept) > 53 {
        return Double {
            m: kept >> 1,
            e: e + drop as i32 + 1,
        };
    }
    Double {
        m: kept,
        e: e + drop as i32,
    }
}

impl Double {
    pub const ZERO: Double = Double { m: 0, e: 0 };

    /// A whole number under 2^53.
    pub fn int(n: u64) -> Double {
        round(u128::from(n), 0, false)
    }

    /// `self / c` for a whole `c` of at least 1.
    pub fn over(self, c: u64) -> Double {
        let n = self.m << 64;
        let c = u128::from(c.max(1));
        round(n / c, self.e - 64, !n.is_multiple_of(c))
    }

    fn norm(self) -> Double {
        if self.m == 0 {
            return self;
        }
        let up = 53 - bits(self.m) as i32;
        Double {
            m: self.m << up,
            e: self.e - up,
        }
    }

    pub fn plus(self, o: Double) -> Double {
        let (a, b) = (self.norm(), o.norm());
        if a.m == 0 || b.m == 0 {
            return if a.m == 0 { b } else { a };
        }
        let (big, small) = if a.e >= b.e { (a, b) } else { (b, a) };
        let d = (big.e - small.e) as u32;
        if d > 60 {
            return round((big.m << 2) | 1, big.e - 2, false);
        }
        round((big.m << d) + small.m, small.e, false)
    }

    /// `Math.round(self / 2)`: half of it (exact), to the nearest whole number, a half upward.
    pub fn half_rounded(self) -> i64 {
        let e = self.e - 1;
        if self.m == 0 {
            return 0;
        }
        if e >= 0 {
            // A whole number already. One too large for an i64 never occurs; it saturates.
            return (e < 10)
                .then(|| i64::try_from(self.m << e).ok())
                .flatten()
                .unwrap_or(i64::MAX);
        }
        let shift = (-e) as u32;
        if shift >= 120 {
            return 0;
        }
        let floor = self.m >> shift;
        let rest = self.m & ((1u128 << shift) - 1);
        let up = rest >= (1u128 << (shift - 1));
        i64::try_from(floor + u128::from(up)).unwrap_or(i64::MAX)
    }
}
