//! Exact arithmetic for the solver: a value is kept as its residues modulo `LANES` primes just
//! below 2^62 (Montgomery form), with an `f64` beside them as a check. Every probability the
//! solver forms is a count over a count of cards left, so every value is a rational whose
//! denominator divides `2 · (N)_L` (the falling factorial of the shoe's size over the deepest
//! path, `L`). Multiplied by that, it is an integer, and its residues rebuild it exactly by the
//! Chinese remainder theorem once their product passes twice its size (`main.rs`).

use std::sync::OnceLock;

/// How many primes a value is kept modulo.
pub const LANES: usize = 10;

/// The largest denominator a ratio may have (a shoe of at most this many cards).
pub const MOST: usize = 1024;

/// The primes and their Montgomery constants.
pub struct Tables {
    /// The primes, largest first, each below 2^62.
    pub p: [u64; LANES],
    np: [u64; LANES],
    r2: [u64; LANES],
    small: Vec<[u64; LANES]>,
    inv: Vec<[u64; LANES]>,
}

static TABLES: OnceLock<Tables> = OnceLock::new();

/// The tables, built once.
pub fn tables() -> &'static Tables {
    TABLES.get_or_init(build)
}

fn mul_mod(a: u64, b: u64, p: u64) -> u64 {
    ((u128::from(a) * u128::from(b)) % u128::from(p)) as u64
}

fn pow_mod(mut a: u64, mut e: u64, p: u64) -> u64 {
    let mut r = 1u64;
    a %= p;
    while e > 0 {
        if e & 1 == 1 {
            r = mul_mod(r, a, p);
        }
        a = mul_mod(a, a, p);
        e >>= 1;
    }
    r
}

/// Deterministic Miller-Rabin for 64-bit numbers.
pub fn is_prime(n: u64) -> bool {
    if n < 2 {
        return false;
    }
    for q in [2u64, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37] {
        if n.is_multiple_of(q) {
            return n == q;
        }
    }
    let (mut d, mut s) = (n - 1, 0);
    while d.is_multiple_of(2) {
        d /= 2;
        s += 1;
    }
    'next: for a in [2u64, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37] {
        let mut x = pow_mod(a, d, n);
        if x == 1 || x == n - 1 {
            continue;
        }
        for _ in 1..s {
            x = mul_mod(x, x, n);
            if x == n - 1 {
                continue 'next;
            }
        }
        return false;
    }
    true
}

fn build() -> Tables {
    let mut p = [0u64; LANES];
    let mut c = (1u64 << 62) - 1;
    for slot in p.iter_mut() {
        while !is_prime(c) {
            c -= 2;
        }
        *slot = c;
        c -= 2;
    }
    let mut np = [0u64; LANES];
    let mut r2 = [0u64; LANES];
    for i in 0..LANES {
        // p^-1 mod 2^64 by Newton's iteration, then its negation.
        let mut x: u64 = p[i];
        for _ in 0..6 {
            x = x.wrapping_mul(2u64.wrapping_sub(p[i].wrapping_mul(x)));
        }
        np[i] = x.wrapping_neg();
        let r = ((1u128 << 64) % u128::from(p[i])) as u64;
        r2[i] = mul_mod(r, r, p[i]);
    }
    let mut t = Tables {
        p,
        np,
        r2,
        small: Vec::new(),
        inv: Vec::new(),
    };
    let small: Vec<[u64; LANES]> = (0..=MOST as u64)
        .map(|n| std::array::from_fn(|i| t.to_mont(i, n)))
        .collect();
    let inv: Vec<[u64; LANES]> = (0..=MOST as u64)
        .map(|n| {
            std::array::from_fn(|i| {
                if n == 0 {
                    0
                } else {
                    t.to_mont(i, pow_mod(n, t.p[i] - 2, t.p[i]))
                }
            })
        })
        .collect();
    t.small = small;
    t.inv = inv;
    t
}

impl Tables {
    #[inline(always)]
    fn redc(&self, i: usize, x: u128) -> u64 {
        let m = (x as u64).wrapping_mul(self.np[i]);
        let u = ((x + u128::from(m) * u128::from(self.p[i])) >> 64) as u64;
        if u >= self.p[i] {
            u - self.p[i]
        } else {
            u
        }
    }

    fn to_mont(&self, i: usize, x: u64) -> u64 {
        self.redc(i, u128::from(x % self.p[i]) * u128::from(self.r2[i]))
    }

    /// The plain residue of a lane held in Montgomery form.
    pub fn from_mont(&self, i: usize, x: u64) -> u64 {
        self.redc(i, u128::from(x))
    }
}

/// An exact value (its residues) with its floating-point shadow.
#[derive(Clone, Copy, Debug)]
pub struct V {
    /// Residues, Montgomery form.
    pub m: [u64; LANES],
    /// The same value in floating point, as a check.
    pub f: f64,
}

// The lane loops index several arrays in step, and the arithmetic is named as the residues'
// operations, not the operator traits: a `V` is never mixed with a plain number by an operator.
#[allow(clippy::needless_range_loop, clippy::should_implement_trait)]
impl V {
    /// Zero.
    pub const ZERO: V = V {
        m: [0; LANES],
        f: 0.0,
    };

    /// A whole number from 0 to `MOST`.
    #[inline]
    pub fn int(n: usize) -> V {
        V {
            m: tables().small[n],
            f: n as f64,
        }
    }

    /// `n / d`, both from 0 to `MOST`, `d` above zero.
    #[inline]
    pub fn ratio(n: usize, d: usize) -> V {
        V::int(n).mul(V::inv(d))
    }

    /// `1 / d`.
    #[inline]
    pub fn inv(d: usize) -> V {
        V {
            m: tables().inv[d],
            f: 1.0 / d as f64,
        }
    }

    /// The sum.
    #[inline]
    pub fn add(self, o: V) -> V {
        let t = tables();
        let mut m = [0u64; LANES];
        for i in 0..LANES {
            let s = self.m[i] + o.m[i];
            m[i] = if s >= t.p[i] { s - t.p[i] } else { s };
        }
        V { m, f: self.f + o.f }
    }

    /// The difference.
    #[inline]
    pub fn sub(self, o: V) -> V {
        let t = tables();
        let mut m = [0u64; LANES];
        for i in 0..LANES {
            m[i] = if self.m[i] >= o.m[i] {
                self.m[i] - o.m[i]
            } else {
                self.m[i] + t.p[i] - o.m[i]
            };
        }
        V { m, f: self.f - o.f }
    }

    /// The negation.
    #[inline]
    pub fn neg(self) -> V {
        V::ZERO.sub(self)
    }

    /// The product.
    #[inline]
    pub fn mul(self, o: V) -> V {
        let t = tables();
        let mut m = [0u64; LANES];
        for i in 0..LANES {
            m[i] = t.redc(i, u128::from(self.m[i]) * u128::from(o.m[i]));
        }
        V { m, f: self.f * o.f }
    }

    /// The plain residues.
    pub fn residues(&self) -> [u64; LANES] {
        let t = tables();
        std::array::from_fn(|i| t.from_mont(i, self.m[i]))
    }

    /// Whether two values are equal exactly (every residue).
    pub fn same(&self, o: &V) -> bool {
        self.m == o.m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_is_exact() {
        let a = V::ratio(7, 13);
        let b = V::ratio(5, 9);
        // 7/13 + 5/9 = 128/117
        assert!(a.add(b).same(&V::ratio(128, 117)));
        // 7/13 · 5/9 = 35/117
        assert!(a.mul(b).same(&V::ratio(35, 117)));
        assert!(a.sub(a).same(&V::ZERO));
        assert!(V::ratio(13, 13).same(&V::int(1)));
        assert!(V::ratio(1, 3).mul(V::int(3)).same(&V::int(1)));
        let t = tables();
        for i in 0..LANES {
            assert!(is_prime(t.p[i]) && t.p[i] < 1 << 62);
            assert_eq!(V::int(42).residues()[i], 42);
        }
    }
}
