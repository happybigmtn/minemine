//! The doubles the TypeScript computes when it lays out the wheel, in whole numbers.
//!
//! `layout` (`app/games/dream-catcher/src/wheel.ts`) orders the panes by a float:
//! `i / count + ((kind * 0.618034) % 1) / count`. Two panes whose exact values are equal, or nearly,
//! can sort one way in exact arithmetic and the other way in the TypeScript's doubles, and the ring
//! is in the state the leaf commits to. So the port computes each value as the TypeScript does:
//! every operation is exact and then rounded to the nearest double, ties to even, as IEEE 754
//! does. Only non-negative values occur. `tests/float.rs` checks it against the machine's doubles.

/// A non-negative double, exactly: `m * 2^e`, with `m` under 2^53.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Double {
    pub m: u128,
    pub e: i32,
}

/// The double nearest 0.618034.
pub const GOLDEN: Double = Double {
    m: 5_566_755_384_204_594,
    e: -53,
};

fn bits(n: u128) -> u32 {
    128 - n.leading_zeros()
}

/// The double nearest `n * 2^e`, where `sticky` says the exact value is a little more than that.
fn round(n: u128, e: i32, sticky: bool) -> Double {
    let b = bits(n);
    if b <= 53 {
        // Exact unless something below was dropped, which only a longer `n` can carry.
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
    pub fn int(n: u64) -> Double {
        round(u128::from(n), 0, false)
    }

    pub fn times(self, o: Double) -> Double {
        round(self.m * o.m, self.e + o.e, false)
    }

    /// `self / c` for a whole `c` of at least 1.
    pub fn over(self, c: u64) -> Double {
        let n = self.m << 64;
        let c = u128::from(c);
        round(n / c, self.e - 64, !n.is_multiple_of(c))
    }

    /// The same value with a mantissa of exactly 53 bits (zero stays zero).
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
            // The smaller is under a sixtieth of a bit of the larger: only its being there counts.
            return round((big.m << 2) | 1, big.e - 2, false);
        }
        round((big.m << d) + small.m, small.e, false)
    }

    /// `self % 1`: what is below the point, exactly.
    pub fn frac(self) -> Double {
        if self.e >= 0 {
            return Double { m: 0, e: 0 };
        }
        let shift = (-self.e) as u32;
        if shift >= 128 {
            return self;
        }
        Double {
            m: self.m & ((1u128 << shift) - 1),
            e: self.e,
        }
    }

    /// Order two doubles by value.
    pub fn order(self, o: Double) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self.m == 0, o.m == 0) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let (ma, mb) = (bits(self.m) as i32 + self.e, bits(o.m) as i32 + o.e);
        if ma != mb {
            return ma.cmp(&mb);
        }
        let e = self.e.min(o.e);
        (self.m << (self.e - e)).cmp(&(o.m << (o.e - e)))
    }
}
