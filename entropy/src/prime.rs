//! Primes of exactly 128 bits: the challenge of the delay function's proof.

use crate::hash::{tagged, Hash};

/// Arithmetic modulo an odd 128-bit number with its top bit set, in Montgomery form.
#[derive(Clone, Copy, Debug)]
pub struct Mont128 {
    n: u128,
    /// `-n^-1 mod 2^128`.
    n0: u128,
    /// `2^128 mod n`: the residue 1 in Montgomery form.
    r1: u128,
    /// `2^256 mod n`.
    r2: u128,
}

/// The full 256-bit product of two 128-bit numbers, as (high half, low half).
fn full_mul(a: u128, b: u128) -> (u128, u128) {
    const MASK: u128 = (1 << 64) - 1;
    let (a1, a0) = (a >> 64, a & MASK);
    let (b1, b0) = (b >> 64, b & MASK);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 & MASK) + (p10 & MASK);
    let lo = (p00 & MASK) | (mid << 64);
    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);
    (hi, lo)
}

impl Mont128 {
    /// The constants for `n`. `None` unless `n` is odd and at least `2^127`.
    pub fn new(n: u128) -> Option<Self> {
        if n & 1 == 0 || n >> 127 == 0 {
            return None;
        }
        let mut inv = n;
        for _ in 0..7 {
            inv = inv.wrapping_mul(2u128.wrapping_sub(n.wrapping_mul(inv)));
        }
        let r1 = n.wrapping_neg();
        let mut m = Mont128 {
            n,
            n0: inv.wrapping_neg(),
            r1,
            r2: 0,
        };
        let mut r2 = r1;
        for _ in 0..128 {
            r2 = m.double(r2);
        }
        m.r2 = r2;
        Some(m)
    }

    /// `2a mod n` for `a < n`.
    fn double(&self, a: u128) -> u128 {
        let d = a << 1;
        if a >> 127 == 1 || d >= self.n {
            d.wrapping_sub(self.n)
        } else {
            d
        }
    }

    /// The Montgomery product `a * b / 2^128 mod n`.
    pub fn mul(&self, a: u128, b: u128) -> u128 {
        let (t_hi, t_lo) = full_mul(a, b);
        let m = t_lo.wrapping_mul(self.n0);
        let (m_hi, m_lo) = full_mul(m, self.n);
        // t_lo + m_lo is zero modulo 2^128; it carries unless both are zero.
        let carry = (t_lo.overflowing_add(m_lo).1) as u128;
        let (s, o1) = t_hi.overflowing_add(m_hi);
        let (s, o2) = s.overflowing_add(carry);
        if o1 || o2 || s >= self.n {
            s.wrapping_sub(self.n)
        } else {
            s
        }
    }

    /// `a` (below `n`) into Montgomery form.
    pub fn enter(&self, a: u128) -> u128 {
        self.mul(a, self.r2)
    }

    /// `a` out of Montgomery form.
    pub fn leave(&self, a: u128) -> u128 {
        self.mul(a, 1)
    }

    /// `base^exp mod n`, with `base` and the result in Montgomery form.
    pub fn pow(&self, base: u128, exp: u128) -> u128 {
        let mut acc = self.r1;
        for i in (0..128 - exp.leading_zeros()).rev() {
            acc = self.mul(acc, acc);
            if (exp >> i) & 1 == 1 {
                acc = self.mul(acc, base);
            }
        }
        acc
    }
}

/// `2^t mod l`, for an odd `l` of exactly 128 bits.
///
/// # Panics
///
/// If `l` is even or below `2^127`.
pub fn pow2_mod(t: u64, l: u128) -> u128 {
    let m = Mont128::new(l).expect("the challenge is odd and has its top bit set");
    m.leave(m.pow(m.enter(2), t as u128))
}

/// The product of the odd primes up to 53. One division by it gives a remainder from which
/// divisibility by each of them is read off cheaply.
const SMALL_PRODUCT: u64 = 3 * 5 * 7 * 11 * 13 * 17 * 19 * 23 * 29 * 31 * 37 * 41 * 43 * 47 * 53;
const SMALL_PRIMES: [u64; 15] = [3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53];
/// The bases of the Miller-Rabin test: the first twelve primes.
const BASES: [u128; 12] = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37];

/// Whether an odd number of exactly 128 bits is prime.
///
/// Trial division by the odd primes up to 53, then Miller-Rabin to the first twelve prime
/// bases. That is a proof of primality only below about 3.3 * 10^24. For a 128-bit number
/// drawn from a hash, the chance that a composite passes twelve rounds is far below
/// 2^-128, and the candidates here cannot be chosen: they are digests.
pub fn is_prime_128(n: u128) -> bool {
    let Some(m) = Mont128::new(n) else {
        return false;
    };
    let rem = (n % SMALL_PRODUCT as u128) as u64;
    if SMALL_PRIMES.iter().any(|p| rem.is_multiple_of(*p)) {
        return false;
    }
    let s = (n - 1).trailing_zeros();
    let d = (n - 1) >> s;
    let one = m.r1;
    let minus_one = n - one;
    'bases: for a in BASES {
        let mut x = m.pow(m.enter(a), d);
        if x == one || x == minus_one {
            continue;
        }
        for _ in 1..s {
            x = m.mul(x, x);
            if x == minus_one {
                continue 'bases;
            }
        }
        return false;
    }
    true
}

/// The first prime in the sequence of candidates a digest gives.
///
/// Digest `j` is `tagged("draupnir/vdf/prime/v1", [seed, j as u64 big-endian])`. Each digest
/// gives two candidates, its first sixteen bytes and then its last sixteen, each read as a
/// big-endian number with its top and bottom bits then set to one.
pub fn prime_from(seed: &Hash) -> u128 {
    let mut j: u64 = 0;
    loop {
        let d = tagged("draupnir/vdf/prime/v1", &[seed, &j.to_be_bytes()]);
        for half in d.chunks(16) {
            let mut b = [0u8; 16];
            b.copy_from_slice(half);
            let c = u128::from_be_bytes(b) | (1 << 127) | 1;
            if is_prime_128(c) {
                return c;
            }
        }
        j += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `a * b mod n` by doubling and adding: slow and plainly right.
    fn slow_mulmod(a: u128, mut b: u128, n: u128) -> u128 {
        let add = |x: u128, y: u128| {
            let (s, o) = x.overflowing_add(y);
            if o || s >= n {
                s.wrapping_sub(n)
            } else {
                s
            }
        };
        let mut acc = 0u128;
        let mut cur = a % n;
        while b > 0 {
            if b & 1 == 1 {
                acc = add(acc, cur);
            }
            cur = add(cur, cur);
            b >>= 1;
        }
        acc
    }

    fn slow_pow(mut base: u128, mut exp: u128, n: u128) -> u128 {
        let mut acc = 1 % n;
        while exp > 0 {
            if exp & 1 == 1 {
                acc = slow_mulmod(acc, base, n);
            }
            base = slow_mulmod(base, base, n);
            exp >>= 1;
        }
        acc
    }

    proptest::proptest! {
        #[test]
        fn montgomery_matches_double_and_add(a: u128, b: u128, n: u128) {
            let n = n | (1 << 127) | 1;
            let (a, b) = (a % n, b % n);
            let m = Mont128::new(n).unwrap();
            let got = m.leave(m.mul(m.enter(a), m.enter(b)));
            proptest::prop_assert_eq!(got, slow_mulmod(a, b, n));
        }

        #[test]
        fn pow2_matches_the_slow_power(t in 0u64..5000, n: u128) {
            let n = n | (1 << 127) | 1;
            proptest::prop_assert_eq!(pow2_mod(t, n), slow_pow(2, t as u128, n));
        }
    }

    #[test]
    fn known_primes_and_composites() {
        // 2^128 - 159 is the largest prime below 2^128; 2^127 + 29 is the first above 2^127.
        assert!(is_prime_128(u128::MAX - 158));
        assert!(is_prime_128((1 << 127) + 29));
        // Neighbours, a square of a prime, and a Carmichael-like product.
        assert!(!is_prime_128(u128::MAX - 156));
        assert!(!is_prime_128(u128::MAX));
        let p: u128 = 18_446_744_073_709_551_557; // the largest prime below 2^64
        assert!(!is_prime_128(p * p));
        let q: u128 = 18_446_744_073_709_551_533; // the next one down
        assert!(!is_prime_128(p * q));
        assert!(
            !is_prime_128(4) && !is_prime_128(97),
            "numbers below 2^127 are refused"
        );
    }

    #[test]
    fn prime_from_is_a_128_bit_prime_and_is_stable() {
        for i in 0..20u8 {
            let p = prime_from(&[i; 32]);
            assert!(p >> 127 == 1 && is_prime_128(p));
            assert_eq!(p, prime_from(&[i; 32]));
        }
        assert_ne!(prime_from(&[0; 32]), prime_from(&[1; 32]));
    }
}
