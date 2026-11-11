//! Arithmetic modulo a fixed 2048-bit odd number, in Montgomery form.
//!
//! Two backends hold the same numbers in different limbs and are generated from one macro:
//!
//! - [`b64`]: 32 limbs of 64 bits, products in `u128`. The fast one where the processor has
//!   a 64 by 64 to 128 bit multiply, which is every 64-bit desktop, server and phone
//!   processor running native code.
//! - [`b32`]: 64 limbs of 32 bits, products in `u64`. The plain form for a target whose
//!   widest multiply gives only the low 64 bits of a product. Kept as the simplest thing
//!   the third can be measured against.
//!
//! A third, [`b28`], is written by hand for WebAssembly: 74 limbs of 28 bits with no carry
//! in its inner loop.
//!
//! All three are compiled on every target and tested against each other, so the choice is
//! only one of speed. [`Native`] names the one this target should use.
//!
//! Nothing here is constant-time. Every value this crate handles is public.

/// The size in bytes of a number modulo the 2048-bit modulus.
pub const BYTES: usize = 256;

/// What the delay function needs from a backend.
pub trait Backend: Sized {
    /// A residue in Montgomery form, always fully reduced.
    type Fe: Copy + Eq + core::fmt::Debug;

    /// The constants for a modulus given as 256 big-endian bytes.
    ///
    /// `None` unless the modulus is odd and its top bit is set.
    fn new(modulus_be: &[u8; BYTES]) -> Option<Self>;

    /// The residue of the big-endian number `b`, or `None` if `b` is not below the modulus.
    fn enter(&self, b: &[u8; BYTES]) -> Option<Self::Fe>;

    /// The residue as 256 big-endian bytes, out of Montgomery form.
    fn leave(&self, a: &Self::Fe) -> [u8; BYTES];

    /// The residue 1.
    fn one(&self) -> Self::Fe;

    /// `a * b` modulo the modulus.
    fn mul(&self, a: &Self::Fe, b: &Self::Fe) -> Self::Fe;

    /// `a * a` modulo the modulus. Faster than [`Backend::mul`] of a number with itself.
    fn sqr(&self, a: &Self::Fe) -> Self::Fe;
}

macro_rules! backend {
    ($(#[$doc:meta])* $name:ident, $limb:ty, $wide:ty, $bits:expr, $limbs:expr) => {
        $(#[$doc])*
        pub mod $name {
            use super::{Backend, BYTES};

            type L = $limb;
            type W = $wide;
            const BITS: u32 = $bits;
            const N: usize = $limbs;
            const LB: usize = ($bits / 8) as usize;

            /// A residue in Montgomery form: little-endian limbs, below the modulus.
            #[derive(Clone, Copy, PartialEq, Eq, Debug)]
            pub struct Fe([L; N]);

            /// The modulus and the constants derived from it.
            #[derive(Clone, Debug)]
            pub struct Ctx {
                n: [L; N],
                /// `-n^-1` modulo the limb's base.
                n0: L,
                /// `R mod n`, where `R = 2^2048`: the residue 1 in Montgomery form.
                r1: [L; N],
                /// `R^2 mod n`: multiplying by it puts a number into Montgomery form.
                r2: [L; N],
            }

            fn limbs_from_be(b: &[u8; BYTES]) -> [L; N] {
                let mut out = [0 as L; N];
                for (i, limb) in out.iter_mut().enumerate() {
                    let end = BYTES - i * LB;
                    let mut buf = [0u8; LB];
                    buf.copy_from_slice(&b[end - LB..end]);
                    *limb = L::from_be_bytes(buf);
                }
                out
            }

            fn limbs_to_be(a: &[L; N]) -> [u8; BYTES] {
                let mut out = [0u8; BYTES];
                for (i, limb) in a.iter().enumerate() {
                    let end = BYTES - i * LB;
                    out[end - LB..end].copy_from_slice(&limb.to_be_bytes());
                }
                out
            }

            /// True if `a >= b`.
            fn geq(a: &[L; N], b: &[L; N]) -> bool {
                for i in (0..N).rev() {
                    if a[i] != b[i] {
                        return a[i] > b[i];
                    }
                }
                true
            }

            /// `a - b`, wrapping at `2^2048`.
            fn sub(a: &[L; N], b: &[L; N]) -> [L; N] {
                let mut out = [0 as L; N];
                let mut borrow = false;
                for i in 0..N {
                    let (d, b1) = a[i].overflowing_sub(b[i]);
                    let (d, b2) = d.overflowing_sub(borrow as L);
                    out[i] = d;
                    borrow = b1 | b2;
                }
                out
            }

            /// `row += b * m`, limb by limb; returns the limb carried out of the top.
            #[inline(always)]
            fn addmul(row: &mut [L], b: &[L], m: L) -> L {
                let m = m as W;
                let mut c: L = 0;
                for (r, bj) in row.iter_mut().zip(b.iter()) {
                    let v = *r as W + m * (*bj as W) + c as W;
                    *r = v as L;
                    c = (v >> BITS) as L;
                }
                c
            }

            impl Ctx {
                /// `t`, which is below twice the modulus when `over` is its bit 2048, reduced
                /// below the modulus.
                #[inline]
                fn settle(&self, t: [L; N], over: bool) -> Fe {
                    if over || geq(&t, &self.n) {
                        Fe(sub(&t, &self.n))
                    } else {
                        Fe(t)
                    }
                }

                /// Montgomery reduction of a 4096-bit number: `t / R mod n`.
                #[inline]
                fn redc(&self, t: &mut [L; 2 * N]) -> Fe {
                    let mut extra: L = 0;
                    for i in 0..N {
                        let m = t[i].wrapping_mul(self.n0);
                        let c = addmul(&mut t[i..i + N], &self.n, m);
                        let v = t[i + N] as W + c as W + extra as W;
                        t[i + N] = v as L;
                        extra = (v >> BITS) as L;
                    }
                    let mut hi = [0 as L; N];
                    hi.copy_from_slice(&t[N..]);
                    self.settle(hi, extra != 0)
                }

                fn mul_limbs(&self, a: &[L; N], b: &[L; N]) -> Fe {
                    let mut t = [0 as L; 2 * N];
                    for i in 0..N {
                        t[i + N] = addmul(&mut t[i..i + N], b, a[i]);
                    }
                    self.redc(&mut t)
                }

                fn sqr_limbs(&self, a: &[L; N]) -> Fe {
                    let mut t = [0 as L; 2 * N];
                    // The products of two different limbs, each once.
                    for i in 0..N - 1 {
                        t[i + N] = addmul(&mut t[2 * i + 1..i + N], &a[i + 1..], a[i]);
                    }
                    // Twice that, plus each limb's own square.
                    let mut top: L = 0;
                    let mut c: W = 0;
                    for i in 0..N {
                        let lo = t[2 * i];
                        let hi = t[2 * i + 1];
                        let lo2 = (lo << 1) | top;
                        let hi2 = (hi << 1) | (lo >> (BITS - 1));
                        top = hi >> (BITS - 1);
                        let sq = (a[i] as W) * (a[i] as W);
                        let v = lo2 as W + (sq as L) as W + c;
                        t[2 * i] = v as L;
                        let v = hi2 as W + (sq >> BITS) + (v >> BITS);
                        t[2 * i + 1] = v as L;
                        c = v >> BITS;
                    }
                    self.redc(&mut t)
                }
            }

            impl Backend for Ctx {
                type Fe = Fe;

                fn new(modulus_be: &[u8; BYTES]) -> Option<Self> {
                    let n = limbs_from_be(modulus_be);
                    if n[0] & 1 == 0 || n[N - 1] >> (BITS - 1) == 0 {
                        return None;
                    }
                    // Newton's iteration doubles the correct low bits of the inverse each
                    // round, starting from the three bits every odd number's own value gives.
                    let mut inv: L = n[0];
                    for _ in 0..6 {
                        inv = inv.wrapping_mul((2 as L).wrapping_sub(n[0].wrapping_mul(inv)));
                    }
                    let n0 = inv.wrapping_neg();
                    // n has its top bit set, so R - n is R mod n.
                    let r1 = sub(&[0 as L; N], &n);
                    // R^2 mod n by doubling R mod n another 2048 times.
                    let mut r2 = r1;
                    for _ in 0..(N as u32 * BITS) {
                        let over = r2[N - 1] >> (BITS - 1) != 0;
                        let mut carry: L = 0;
                        for limb in r2.iter_mut() {
                            let next = *limb >> (BITS - 1);
                            *limb = (*limb << 1) | carry;
                            carry = next;
                        }
                        if over || geq(&r2, &n) {
                            r2 = sub(&r2, &n);
                        }
                    }
                    Some(Ctx { n, n0, r1, r2 })
                }

                fn enter(&self, b: &[u8; BYTES]) -> Option<Fe> {
                    let raw = limbs_from_be(b);
                    if geq(&raw, &self.n) {
                        return None;
                    }
                    Some(self.mul_limbs(&raw, &self.r2))
                }

                fn leave(&self, a: &Fe) -> [u8; BYTES] {
                    let mut one = [0 as L; N];
                    one[0] = 1;
                    limbs_to_be(&self.mul_limbs(&a.0, &one).0)
                }

                fn one(&self) -> Fe {
                    Fe(self.r1)
                }

                #[inline]
                fn mul(&self, a: &Fe, b: &Fe) -> Fe {
                    self.mul_limbs(&a.0, &b.0)
                }

                #[inline]
                fn sqr(&self, a: &Fe) -> Fe {
                    self.sqr_limbs(&a.0)
                }
            }
        }
    };
}

backend!(
    /// 32 limbs of 64 bits, products in `u128`.
    b64, u64, u128, 64, 32
);
backend!(
    /// 64 limbs of 32 bits, products in `u64`.
    b32, u32, u64, 32, 64
);

/// 74 limbs of 28 bits held in `u32`, with whole columns of products summed in a `u64`
/// before any carry is taken.
///
/// WebAssembly has no multiply that gives the high half of a 64-bit product and no carry
/// flag, so the other two backends spend most of their time there moving carries. Here a
/// product of two limbs is 56 bits, and a column of the multiplication holds at most 148 of
/// them, which is under `2^64`. So the inner loop is a plain sum of products with no carry
/// in it, which a compiler can also turn into WebAssembly's 128-bit vector instructions.
/// The Montgomery radix is `2^2072`.
pub mod b28 {
    use super::{Backend, BYTES};

    const BITS: u32 = 28;
    const N: usize = 74;
    const MASK: u32 = (1 << BITS) - 1;

    /// A residue in Montgomery form: little-endian 28-bit limbs, below the modulus.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct Fe([u32; N]);

    /// The modulus and the constants derived from it.
    #[derive(Clone, Debug)]
    pub struct Ctx {
        n: [u32; N],
        /// The modulus with its limbs in the opposite order, so that both operands of a
        /// column's sum are read upwards.
        n_rev: [u32; N],
        /// `-n^-1 mod 2^28`.
        n0: u32,
        /// `2^2072 mod n`: the residue 1 in Montgomery form.
        r1: [u32; N],
        /// `2^4144 mod n`.
        r2: [u32; N],
    }

    fn limbs_from_be(b: &[u8; BYTES]) -> [u32; N] {
        let mut out = [0u32; N];
        for (i, &byte) in b.iter().rev().enumerate() {
            let bit = i * 8;
            let (limb, shift) = (bit / BITS as usize, bit % BITS as usize);
            let v = (byte as u64) << shift;
            out[limb] |= (v as u32) & MASK;
            if shift + 8 > BITS as usize {
                out[limb + 1] |= (v >> BITS) as u32;
            }
        }
        out
    }

    fn limbs_to_be(a: &[u32; N]) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        for (i, byte) in out.iter_mut().rev().enumerate() {
            let bit = i * 8;
            let (limb, shift) = (bit / BITS as usize, bit % BITS as usize);
            let mut v = (a[limb] >> shift) as u64;
            if shift + 8 > BITS as usize {
                v |= (a[limb + 1] as u64) << (BITS as usize - shift);
            }
            *byte = v as u8;
        }
        out
    }

    fn geq(a: &[u32; N], b: &[u32; N]) -> bool {
        for i in (0..N).rev() {
            if a[i] != b[i] {
                return a[i] > b[i];
            }
        }
        true
    }

    /// `a - b` for `a >= b`.
    fn sub(a: &[u32; N], b: &[u32; N]) -> [u32; N] {
        let mut out = [0u32; N];
        let mut borrow = 0u32;
        for i in 0..N {
            let d = a[i].wrapping_sub(b[i]).wrapping_sub(borrow);
            out[i] = d & MASK;
            borrow = d >> 31;
        }
        out
    }

    fn reversed(a: &[u32; N]) -> [u32; N] {
        let mut out = *a;
        out.reverse();
        out
    }

    /// The sum of the products of two equal-length runs of limbs.
    ///
    /// Four sums are kept side by side so that one product does not wait for the last to
    /// be added: the sum wraps at `2^64` in any order, and the callers keep it below that.
    #[inline(always)]
    fn dot(x: &[u32], y: &[u32]) -> u64 {
        let p = |a: &u32, b: &u32| *a as u64 * *b as u64;
        let mut acc = [0u64; 4];
        let mut xs = x.chunks_exact(4);
        let mut ys = y.chunks_exact(4);
        for (a, b) in (&mut xs).zip(&mut ys) {
            acc[0] = acc[0].wrapping_add(p(&a[0], &b[0]));
            acc[1] = acc[1].wrapping_add(p(&a[1], &b[1]));
            acc[2] = acc[2].wrapping_add(p(&a[2], &b[2]));
            acc[3] = acc[3].wrapping_add(p(&a[3], &b[3]));
        }
        let mut tail = 0u64;
        for (a, b) in xs.remainder().iter().zip(ys.remainder().iter()) {
            tail = tail.wrapping_add(p(a, b));
        }
        acc[0]
            .wrapping_add(acc[1])
            .wrapping_add(acc[2].wrapping_add(acc[3]))
            .wrapping_add(tail)
    }

    impl Ctx {
        fn settle(&self, t: [u32; N]) -> Fe {
            if geq(&t, &self.n) {
                Fe(sub(&t, &self.n))
            } else {
                Fe(t)
            }
        }

        /// The Montgomery product of `a` and `b`; `b_rev` is `b` with its limbs reversed.
        fn mul_limbs(&self, a: &[u32; N], b_rev: &[u32; N]) -> Fe {
            let mut m = [0u32; N];
            let mut out = [0u32; N];
            let mut acc = 0u64;
            for k in 0..N {
                // a_i * b_(k-i) for i = 0..=k, and m_i * n_(k-i) for i = 0..k.
                acc += dot(&a[..=k], &b_rev[N - 1 - k..]);
                acc += dot(&m[..k], &self.n_rev[N - 1 - k..N - 1]);
                let mk = (acc as u32).wrapping_mul(self.n0) & MASK;
                m[k] = mk;
                acc += mk as u64 * self.n[0] as u64;
                acc >>= BITS;
            }
            for k in N..2 * N - 1 {
                let lo = k - N + 1;
                acc += dot(&a[lo..], &b_rev[..N - lo]);
                acc += dot(&m[lo..], &self.n_rev[..N - lo]);
                out[k - N] = acc as u32 & MASK;
                acc >>= BITS;
            }
            out[N - 1] = acc as u32;
            self.settle(out)
        }

        /// The Montgomery square of `a`: each product of two different limbs is taken once
        /// and doubled.
        fn sqr_limbs(&self, a: &[u32; N]) -> Fe {
            let a_rev = reversed(a);
            let mut m = [0u32; N];
            let mut out = [0u32; N];
            let mut acc = 0u64;
            for k in 0..N {
                let h = k.div_ceil(2);
                acc += 2 * dot(&a[..h], &a_rev[N - 1 - k..N - 1 - k + h]);
                if k % 2 == 0 {
                    acc += a[k / 2] as u64 * a[k / 2] as u64;
                }
                acc += dot(&m[..k], &self.n_rev[N - 1 - k..N - 1]);
                let mk = (acc as u32).wrapping_mul(self.n0) & MASK;
                m[k] = mk;
                acc += mk as u64 * self.n[0] as u64;
                acc >>= BITS;
            }
            for k in N..2 * N - 1 {
                let lo = k - N + 1;
                let h = k.div_ceil(2);
                acc += 2 * dot(&a[lo..h], &a_rev[..h - lo]);
                if k % 2 == 0 {
                    acc += a[k / 2] as u64 * a[k / 2] as u64;
                }
                acc += dot(&m[lo..], &self.n_rev[..N - lo]);
                out[k - N] = acc as u32 & MASK;
                acc >>= BITS;
            }
            out[N - 1] = acc as u32;
            self.settle(out)
        }

        /// `2a mod n` for `a < n`.
        fn double(&self, a: &[u32; N]) -> [u32; N] {
            let mut out = [0u32; N];
            let mut carry = 0u32;
            for i in 0..N {
                let v = (a[i] << 1) | carry;
                out[i] = v & MASK;
                carry = v >> BITS;
            }
            // 2a is below 2^2049, which fits in 74 limbs, so nothing is carried out.
            if geq(&out, &self.n) {
                sub(&out, &self.n)
            } else {
                out
            }
        }
    }

    impl Backend for Ctx {
        type Fe = Fe;

        fn new(modulus_be: &[u8; BYTES]) -> Option<Self> {
            if modulus_be[BYTES - 1] & 1 == 0 || modulus_be[0] >> 7 == 0 {
                return None;
            }
            let n = limbs_from_be(modulus_be);
            let mut inv: u32 = n[0];
            for _ in 0..5 {
                inv = inv.wrapping_mul(2u32.wrapping_sub(n[0].wrapping_mul(inv)));
            }
            let n0 = inv.wrapping_neg() & MASK;
            let mut ctx = Ctx {
                n,
                n_rev: reversed(&n),
                n0,
                r1: [0; N],
                r2: [0; N],
            };
            let mut r = [0u32; N];
            r[0] = 1;
            for _ in 0..BITS as usize * N {
                r = ctx.double(&r);
            }
            ctx.r1 = r;
            for _ in 0..BITS as usize * N {
                r = ctx.double(&r);
            }
            ctx.r2 = r;
            Some(ctx)
        }

        fn enter(&self, b: &[u8; BYTES]) -> Option<Fe> {
            let raw = limbs_from_be(b);
            if geq(&raw, &self.n) {
                return None;
            }
            Some(self.mul_limbs(&raw, &reversed(&self.r2)))
        }

        fn leave(&self, a: &Fe) -> [u8; BYTES] {
            let mut one_rev = [0u32; N];
            one_rev[N - 1] = 1;
            limbs_to_be(&self.mul_limbs(&a.0, &one_rev).0)
        }

        fn one(&self) -> Fe {
            Fe(self.r1)
        }

        #[inline]
        fn mul(&self, a: &Fe, b: &Fe) -> Fe {
            self.mul_limbs(&a.0, &reversed(&b.0))
        }

        #[inline]
        fn sqr(&self, a: &Fe) -> Fe {
            self.sqr_limbs(&a.0)
        }
    }
}

/// The backend this target should use: [`b28`] in WebAssembly and on 32-bit processors,
/// [`b64`] everywhere else.
#[cfg(any(target_arch = "wasm32", not(target_pointer_width = "64")))]
pub type Native = b28::Ctx;

/// The backend this target should use: [`b28`] in WebAssembly and on 32-bit processors,
/// [`b64`] everywhere else.
#[cfg(not(any(target_arch = "wasm32", not(target_pointer_width = "64"))))]
pub type Native = b64::Ctx;
