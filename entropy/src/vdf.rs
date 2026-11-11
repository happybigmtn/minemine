//! The delay function: `t` squarings in a row modulo RSA-2048, with Wesolowski's proof.
//!
//! # The construction
//!
//! Benjamin Wesolowski, "Efficient verifiable delay functions", EUROCRYPT 2019, in the group
//! of residues modulo `N` with `v` and `N - v` counted as one element.
//!
//! - **The group.** `N` is [`MODULUS_BE`](crate::modulus::MODULUS_BE). An element is written
//!   as the smaller of `v` and `N - v`, so every element has exactly one encoding: 256
//!   big-endian bytes holding a number from 1 to `(N - 1) / 2`. Folding the two together
//!   matters because `N - 1` is a known element of order two, and a proof system of this
//!   kind is only sound in a group where nobody knows an element of small order.
//! - **The input.** A 32-byte seed is stretched to a group element by [`hash_to_group`].
//! - **The delay.** `y = x^(2^t)`: `t` squarings, each needing the one before it.
//! - **The challenge.** `l`, a prime of exactly 128 bits drawn from a hash of `x`, `y` and
//!   `t` ([`challenge`]).
//! - **The proof.** `pi = x^q` where `q = floor(2^t / l)`.
//! - **The check.** With `r = 2^t mod l`, accept if `pi^l * x^r` is `y`. That is two short
//!   exponentiations whatever `t` is.
//!
//! # Why 128 bits of challenge
//!
//! To pass a false `y` a prover must find `pi` and `y` with `pi^l * x^r = y` where `l` is
//! itself the hash of `y`. Without a root of an element it did not choose, its only way is
//! to pick `l` first and hope the hash lands on it, which succeeds once in about `2^121`
//! tries. Factoring a 2048-bit modulus is estimated at about `2^112` work, so the modulus,
//! not the challenge, is the weaker part.
//!
//! # Making the proof
//!
//! `q` has as many bits as `t`, so the plain way to compute `x^q` costs another `t`
//! squarings and about `t / 2` multiplications ([`Vdf::prove_low_memory`]). The fast way
//! keeps some of the intermediate values of the delay itself and combines them
//! ([`Vdf::prove`]): the section 4.1 method of the paper. A [`ProofPlan`] trades memory for
//! time.

use std::sync::OnceLock;

use crate::hash::{tagged, Hash};
use crate::modulus::MODULUS_BE;
use crate::mont::{Backend, Native, BYTES};
use crate::prime::{pow2_mod, prime_from};

/// A group element in its one encoding: 256 big-endian bytes holding a number from 1 to
/// `(N - 1) / 2`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Elem([u8; BYTES]);

impl core::fmt::Debug for Elem {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Elem({}..)", crate::hash::hex(&self.0[..8]))
    }
}

impl Elem {
    /// The encoding.
    pub fn as_bytes(&self) -> &[u8; BYTES] {
        &self.0
    }

    /// An element from its encoding. Refuses zero and anything above `(N - 1) / 2`.
    pub fn from_bytes(b: &[u8; BYTES]) -> Result<Self, VdfError> {
        let half = half_modulus();
        if b.iter().all(|&x| x == 0) || b.as_slice() > half.as_slice() {
            return Err(VdfError::NotCanonical);
        }
        Ok(Elem(*b))
    }

    /// An element from a slice that must be exactly 256 bytes.
    pub fn from_slice(b: &[u8]) -> Result<Self, VdfError> {
        let arr: &[u8; BYTES] = b.try_into().map_err(|_| VdfError::NotCanonical)?;
        Self::from_bytes(arr)
    }
}

/// Why a delay's output or proof was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VdfError {
    /// An element was not 256 bytes holding a number from 1 to `(N - 1) / 2`.
    NotCanonical,
    /// The proof does not show that the output is the input squared `t` times.
    Mismatch,
}

impl core::fmt::Display for VdfError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            VdfError::NotCanonical => write!(f, "an element is not in its one encoding"),
            VdfError::Mismatch => write!(f, "the proof does not match the output"),
        }
    }
}

impl std::error::Error for VdfError {}

/// `a - b` on big-endian bytes, for `a >= b`.
fn sub_be(a: &[u8; BYTES], b: &[u8; BYTES]) -> [u8; BYTES] {
    let mut out = [0u8; BYTES];
    let mut borrow = 0i16;
    for i in (0..BYTES).rev() {
        let d = a[i] as i16 - b[i] as i16 - borrow;
        out[i] = d.rem_euclid(256) as u8;
        borrow = (d < 0) as i16;
    }
    out
}

/// `(N - 1) / 2`, big-endian.
fn half_modulus() -> &'static [u8; BYTES] {
    static HALF: OnceLock<[u8; BYTES]> = OnceLock::new();
    HALF.get_or_init(|| {
        // N is odd, so shifting it right by one bit gives (N - 1) / 2.
        let mut out = [0u8; BYTES];
        let mut carry = 0u8;
        for (o, b) in out.iter_mut().zip(MODULUS_BE.iter()) {
            *o = (b >> 1) | (carry << 7);
            carry = b & 1;
        }
        out
    })
}

/// The smaller of `v` and `N - v`, for `v` below `N`.
fn fold(v: [u8; BYTES]) -> [u8; BYTES] {
    if v.as_slice() > half_modulus().as_slice() {
        sub_be(&MODULUS_BE, &v)
    } else {
        v
    }
}

/// The group element a 32-byte seed stands for.
///
/// For a counter starting at zero: the eight digests
/// `tagged("draupnir/vdf/group/v1", [seed, counter as u32, i as u32])` for `i` from 0 to 7,
/// joined, are read as a 2048-bit big-endian number `v`. If `v` is below `N` and its folded
/// form is at least 2, that folded form is the element. Otherwise the counter goes up by
/// one. About four tries in five succeed at once.
pub fn hash_to_group(seed: &Hash) -> Elem {
    let mut counter: u32 = 0;
    loop {
        let mut v = [0u8; BYTES];
        for i in 0..8u32 {
            let d = tagged(
                "draupnir/vdf/group/v1",
                &[seed, &counter.to_be_bytes(), &i.to_be_bytes()],
            );
            v[i as usize * 32..(i as usize + 1) * 32].copy_from_slice(&d);
        }
        if v.as_slice() < MODULUS_BE.as_slice() {
            let folded = fold(v);
            let small = folded[..BYTES - 1].iter().all(|&b| b == 0) && folded[BYTES - 1] < 2;
            if !small {
                return Elem(folded);
            }
        }
        counter += 1;
    }
}

/// The proof's challenge: a 128-bit prime drawn from the input, the output and the number
/// of squarings.
///
/// It is [`prime_from`] the digest
/// `tagged("draupnir/vdf/challenge/v1", [x, y, t as u64 big-endian])`.
pub fn challenge(x: &Elem, y: &Elem, t: u64) -> u128 {
    prime_from(&tagged(
        "draupnir/vdf/challenge/v1",
        &[&x.0, &y.0, &t.to_be_bytes()],
    ))
}

/// One step of dividing `2^t` by `l` in binary: the next bit of the quotient, and the new
/// remainder, from the remainder `r < l`.
#[inline]
fn divide_step(r: u128, l: u128) -> (bool, u128) {
    let d = r << 1;
    if r >> 127 == 1 || d >= l {
        (true, d.wrapping_sub(l))
    } else {
        (false, d)
    }
}

/// How [`Vdf::prove`] spends memory to save time.
///
/// The delay's intermediate value is kept every `window * spacing` squarings, 256 bytes
/// each. The proof then costs about `t / window + spacing * 2^(window + 1)`
/// multiplications on top of the `t` squarings of the delay itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProofPlan {
    /// Bits of the quotient taken at a time: 1 to 16.
    pub window: u32,
    /// Keep one intermediate value in this many windows: at least 1.
    pub spacing: u32,
}

impl ProofPlan {
    /// The cheapest plan for `t` squarings whose kept values fit in `max_bytes`.
    ///
    /// With too little memory for any plan it returns the smallest one, which keeps a
    /// single value.
    pub fn for_memory(t: u64, max_bytes: u64) -> Self {
        let mut best = ProofPlan {
            window: 1,
            spacing: u32::MAX,
        };
        let mut best_cost = u128::MAX;
        let slots = (max_bytes / BYTES as u64).max(1);
        for window in 1..=16u32 {
            let chunks = t.div_ceil(window as u64).max(1);
            let spacing = chunks.div_ceil(slots).max(1);
            let Ok(spacing) = u32::try_from(spacing) else {
                continue;
            };
            let plan = ProofPlan { window, spacing };
            let cost = plan.multiplications(t);
            if cost < best_cost {
                best = plan;
                best_cost = cost;
            }
        }
        best
    }

    /// The bytes of intermediate values this plan keeps for `t` squarings.
    pub fn memory(&self, t: u64) -> u64 {
        let chunks = t.div_ceil(self.window as u64);
        chunks.div_ceil(self.spacing as u64) * BYTES as u64
    }

    /// About how many multiplications and squarings the proof costs beyond the delay.
    pub fn multiplications(&self, t: u64) -> u128 {
        let chunks = t.div_ceil(self.window as u64) as u128;
        let per_pass = (2u128 << self.window) + self.window as u128;
        chunks + self.spacing as u128 * per_pass
    }
}

/// A delay's output and the proof of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proved {
    /// `x^(2^t)`.
    pub y: Elem,
    /// `x^floor(2^t / l)`.
    pub proof: Elem,
}

/// The delay function over one backend. [`vdf`] gives the one this target should use.
#[derive(Debug)]
pub struct Vdf<B: Backend> {
    ctx: B,
}

impl<B: Backend> Default for Vdf<B> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: Backend> Vdf<B> {
    /// The delay function modulo RSA-2048.
    pub fn new() -> Self {
        Vdf {
            ctx: B::new(&MODULUS_BE).expect("RSA-2048 is odd and has its top bit set"),
        }
    }

    fn enter(&self, e: &Elem) -> B::Fe {
        self.ctx
            .enter(&e.0)
            .expect("an element is below the modulus")
    }

    fn leave(&self, a: &B::Fe) -> Elem {
        Elem(fold(self.ctx.leave(a)))
    }

    /// `x` squared `t` times. This is the work.
    pub fn evaluate(&self, x: &Elem, t: u64) -> Elem {
        let mut cur = self.enter(x);
        for _ in 0..t {
            cur = self.ctx.sqr(&cur);
        }
        self.leave(&cur)
    }

    /// The delay and its proof together, keeping intermediate values as `plan` says.
    ///
    /// # Panics
    ///
    /// If the plan's window is not from 1 to 16 or its spacing is zero.
    pub fn prove(&self, x: &Elem, t: u64, plan: ProofPlan) -> Proved {
        assert!(
            (1..=16).contains(&plan.window) && plan.spacing >= 1,
            "not a plan"
        );
        let window = plan.window as u64;
        let spacing = plan.spacing as u64;
        let chunks = t.div_ceil(window);

        // The delay, keeping x^(2^(window * j)) for every j that is a multiple of spacing.
        let mut kept: Vec<B::Fe> = Vec::with_capacity(chunks.div_ceil(spacing) as usize);
        let mut cur = self.enter(x);
        let keep_every = window * spacing;
        for s in 0..t {
            if s % keep_every == 0 {
                kept.push(cur);
            }
            cur = self.ctx.sqr(&cur);
        }
        let y = self.leave(&cur);
        let l = challenge(x, &y, t);

        // The quotient floor(2^t / l) in digits of `window` bits, most significant first.
        // The first digit is short when `window` does not divide `t`. Digit i multiplies
        // x^(2^(window * (chunks - 1 - i))).
        let mut digits: Vec<u16> = Vec::with_capacity(chunks as usize);
        let mut r: u128 = 1;
        let first = t - window * chunks.saturating_sub(1);
        for i in 0..chunks {
            let bits = if i == 0 { first } else { window };
            let mut d = 0u16;
            for _ in 0..bits {
                let (bit, next) = divide_step(r, l);
                d = (d << 1) | bit as u16;
                r = next;
            }
            digits.push(d);
        }

        // pi = product over j of (x^(2^(window * j)))^digit(j). Writing j = spacing * a + o,
        // the power of x is the kept value `a` squared `window * o` more times, so the
        // product is built from the highest offset down, squaring between offsets.
        let one = self.ctx.one();
        let mut acc = one;
        let mut buckets: Vec<Option<B::Fe>> = vec![None; 1 << plan.window];
        for o in (0..spacing).rev() {
            if acc != one {
                for _ in 0..window {
                    acc = self.ctx.sqr(&acc);
                }
            }
            buckets.iter_mut().for_each(|b| *b = None);
            let mut any = false;
            let mut j = o;
            while j < chunks {
                let d = digits[(chunks - 1 - j) as usize] as usize;
                if d != 0 {
                    let base = &kept[(j / spacing) as usize];
                    buckets[d] = Some(match &buckets[d] {
                        Some(b) => self.ctx.mul(b, base),
                        None => *base,
                    });
                    any = true;
                }
                j += spacing;
            }
            if !any {
                continue;
            }
            // The product of bucket[d]^d over d: a running product of the buckets from the
            // top, multiplied into the total once for each step down.
            let mut running: Option<B::Fe> = None;
            let mut total: Option<B::Fe> = None;
            for b in buckets.iter().skip(1).rev() {
                if let Some(b) = b {
                    running = Some(match &running {
                        Some(r) => self.ctx.mul(r, b),
                        None => *b,
                    });
                }
                if let Some(r) = &running {
                    total = Some(match &total {
                        Some(t) => self.ctx.mul(t, r),
                        None => *r,
                    });
                }
            }
            if let Some(total) = total {
                acc = self.ctx.mul(&acc, &total);
            }
        }
        Proved {
            y,
            proof: self.leave(&acc),
        }
    }

    /// The proof for an output already known, keeping nothing: `t` more squarings and about
    /// `t / 2` multiplications.
    pub fn prove_low_memory(&self, x: &Elem, t: u64, y: &Elem) -> Elem {
        let l = challenge(x, y, t);
        let base = self.enter(x);
        let mut acc = self.ctx.one();
        let mut r: u128 = 1;
        for _ in 0..t {
            acc = self.ctx.sqr(&acc);
            let (bit, next) = divide_step(r, l);
            if bit {
                acc = self.ctx.mul(&acc, &base);
            }
            r = next;
        }
        self.leave(&acc)
    }

    /// Checks that `y` is `x` squared `t` times, by its proof.
    pub fn verify(&self, x: &Elem, t: u64, y: &Elem, proof: &Elem) -> Result<(), VdfError> {
        let l = challenge(x, y, t);
        let r = pow2_mod(t, l);
        let base = self.enter(x);
        let pi = self.enter(proof);
        let both = self.ctx.mul(&base, &pi);
        // pi^l * x^r, both exponents walked together from the top bit of l, which is set.
        let mut acc = pi;
        if r >> 127 == 1 {
            acc = both;
        }
        for i in (0..127).rev() {
            acc = self.ctx.sqr(&acc);
            match ((l >> i) & 1 == 1, (r >> i) & 1 == 1) {
                (true, true) => acc = self.ctx.mul(&acc, &both),
                (true, false) => acc = self.ctx.mul(&acc, &pi),
                (false, true) => acc = self.ctx.mul(&acc, &base),
                (false, false) => {}
            }
        }
        if self.leave(&acc) == *y {
            Ok(())
        } else {
            Err(VdfError::Mismatch)
        }
    }
}

/// The delay function on the backend this target should use.
pub fn vdf() -> &'static Vdf<Native> {
    static VDF: OnceLock<Vdf<Native>> = OnceLock::new();
    VDF.get_or_init(Vdf::new)
}

/// The memory [`prove`] lets the proof keep: 16 MiB.
pub const DEFAULT_PROOF_MEMORY: u64 = 16 << 20;

/// `x` squared `t` times.
pub fn evaluate(x: &Elem, t: u64) -> Elem {
    vdf().evaluate(x, t)
}

/// The delay and its proof, with at most [`DEFAULT_PROOF_MEMORY`] of intermediate values.
pub fn prove(x: &Elem, t: u64) -> Proved {
    vdf().prove(x, t, ProofPlan::for_memory(t, DEFAULT_PROOF_MEMORY))
}

/// Checks that `y` is `x` squared `t` times, by its proof.
pub fn verify(x: &Elem, t: u64, y: &Elem, proof: &Elem) -> Result<(), VdfError> {
    vdf().verify(x, t, y, proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mont::{b28, b32, b64};
    use proptest::prelude::*;

    fn seed(n: u64) -> Hash {
        tagged("test/seed", &[&n.to_be_bytes()])
    }

    #[test]
    fn modulus_is_rsa_2048() {
        // The decimal digits as published, converted here by long multiplication, must be
        // the bytes the arithmetic uses; and their sum is the published checksum.
        let dec = crate::modulus::MODULUS_DECIMAL;
        assert_eq!(dec.len(), 617);
        assert_eq!(dec.bytes().map(|d| (d - b'0') as u32).sum::<u32>(), 2738);
        let mut acc = [0u8; BYTES];
        for d in dec.bytes() {
            let mut carry = (d - b'0') as u32;
            for b in acc.iter_mut().rev() {
                let v = *b as u32 * 10 + carry;
                *b = v as u8;
                carry = v >> 8;
            }
            assert_eq!(carry, 0);
        }
        assert_eq!(acc, MODULUS_BE);
        assert_eq!(MODULUS_BE[0] >> 7, 1, "exactly 2048 bits");
    }

    #[test]
    fn elements_have_one_encoding() {
        let half = *half_modulus();
        assert!(Elem::from_bytes(&half).is_ok());
        let mut above = half;
        above[BYTES - 1] += 1; // (N - 1) / 2 ends in an even byte or not; either way no carry.
        assert_eq!(half[BYTES - 1] & 1, 1 - (above[BYTES - 1] & 1));
        assert_eq!(Elem::from_bytes(&above), Err(VdfError::NotCanonical));
        assert_eq!(Elem::from_bytes(&[0; BYTES]), Err(VdfError::NotCanonical));
        assert_eq!(Elem::from_bytes(&MODULUS_BE), Err(VdfError::NotCanonical));
        assert_eq!(Elem::from_slice(&[1; 255]), Err(VdfError::NotCanonical));
        let mut one = [0u8; BYTES];
        one[BYTES - 1] = 1;
        assert!(Elem::from_bytes(&one).is_ok());
    }

    #[test]
    fn zero_squarings_is_the_identity() {
        let x = hash_to_group(&seed(1));
        let p = prove(&x, 0);
        assert_eq!(p.y, x);
        assert!(verify(&x, 0, &p.y, &p.proof).is_ok());
    }

    #[test]
    fn a_short_delay_proves_with_the_identity_and_verifies() {
        // Up to 127 squarings 2^t is smaller than any challenge, so the proof is 1.
        let x = hash_to_group(&seed(2));
        let p = prove(&x, 100);
        let mut one = [0u8; BYTES];
        one[BYTES - 1] = 1;
        assert_eq!(p.proof.as_bytes(), &one);
        assert!(verify(&x, 100, &p.y, &p.proof).is_ok());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// The two backends, and squaring against multiplying, agree on every step.
        #[test]
        fn backends_agree(s: u64, steps in 1usize..40) {
            let x = hash_to_group(&seed(s));
            let c64 = b64::Ctx::new(&MODULUS_BE).unwrap();
            let c32 = b32::Ctx::new(&MODULUS_BE).unwrap();
            let mut a = c64.enter(x.as_bytes()).unwrap();
            let mut a_mul = a;
            let mut b = c32.enter(x.as_bytes()).unwrap();
            let c28 = b28::Ctx::new(&MODULUS_BE).unwrap();
            let mut c = c28.enter(x.as_bytes()).unwrap();
            let mut c_mul = c;
            for _ in 0..steps {
                c = c28.sqr(&c);
                c_mul = c28.mul(&c_mul, &c_mul);
                prop_assert_eq!(c, c_mul);
                a = c64.sqr(&a);
                a_mul = c64.mul(&a_mul, &a_mul);
                b = c32.sqr(&b);
                prop_assert_eq!(a, a_mul);
                prop_assert_eq!(c64.leave(&a), c32.leave(&b));
                prop_assert_eq!(c64.leave(&a), c28.leave(&c));
            }
            let m64 = c64.mul(&a, &c64.enter(x.as_bytes()).unwrap());
            let m32 = c32.mul(&b, &c32.enter(x.as_bytes()).unwrap());
            prop_assert_eq!(c64.leave(&m64), c32.leave(&m32));
            let m28 = c28.mul(&c, &c28.enter(x.as_bytes()).unwrap());
            prop_assert_eq!(c64.leave(&m64), c28.leave(&m28));
            prop_assert_eq!(c28.leave(&c28.one())[BYTES - 1], 1);
        }

        /// Every plan gives the same proof as the plain method, and it verifies.
        #[test]
        fn every_plan_gives_the_one_proof(s: u64, t in 0u64..700, window in 1u32..=9, spacing in 1u32..=12) {
            let x = hash_to_group(&seed(s));
            let v = vdf();
            let y = v.evaluate(&x, t);
            let plain = v.prove_low_memory(&x, t, &y);
            let p = v.prove(&x, t, ProofPlan { window, spacing });
            prop_assert_eq!(p.y, y);
            prop_assert_eq!(p.proof, plain);
            prop_assert!(v.verify(&x, t, &y, &plain).is_ok());
        }

        /// The delay composes: t1 squarings then t2 is t1 + t2 squarings.
        #[test]
        fn squarings_add_up(s: u64, t1 in 0u64..300, t2 in 0u64..300) {
            let x = hash_to_group(&seed(s));
            // The folded form of an intermediate value squares to the same thing.
            prop_assert_eq!(evaluate(&evaluate(&x, t1), t2), evaluate(&x, t1 + t2));
        }

        /// Nothing but the right output with the right proof for the right input and
        /// length is accepted.
        #[test]
        fn a_proof_serves_one_statement_only(s: u64, t in 130u64..600, flip in 0usize..BYTES, bit in 0u8..8) {
            let x = hash_to_group(&seed(s));
            let p = prove(&x, t);
            prop_assert!(verify(&x, t, &p.y, &p.proof).is_ok());
            // Another length, another input.
            prop_assert!(verify(&x, t + 1, &p.y, &p.proof).is_err());
            prop_assert!(verify(&x, t - 1, &p.y, &p.proof).is_err());
            let other = hash_to_group(&seed(s.wrapping_add(1)));
            prop_assert!(verify(&other, t, &p.y, &p.proof).is_err());
            // One bit of the output or of the proof changed.
            let mut yb = *p.y.as_bytes();
            yb[flip] ^= 1 << bit;
            if let Ok(bad) = Elem::from_bytes(&yb) {
                prop_assert!(verify(&x, t, &bad, &p.proof).is_err());
            }
            let mut pb = *p.proof.as_bytes();
            pb[flip] ^= 1 << bit;
            if let Ok(bad) = Elem::from_bytes(&pb) {
                prop_assert!(verify(&x, t, &p.y, &bad).is_err());
            }
            // The output of a shorter delay with an honest proof of that shorter delay.
            let short = prove(&x, t - 1);
            prop_assert!(verify(&x, t, &short.y, &short.proof).is_err());
        }
    }

    #[test]
    fn the_unfolded_twin_of_an_output_is_refused() {
        // N - y is the same group element as y. Only the folded one is an encoding, so a
        // claim cannot be made twice with two spellings of one output.
        let x = hash_to_group(&seed(9));
        let p = prove(&x, 200);
        let twin = sub_be(&MODULUS_BE, p.y.as_bytes());
        assert_eq!(Elem::from_bytes(&twin), Err(VdfError::NotCanonical));
    }

    #[test]
    fn plans_fit_their_memory() {
        for (t, mem) in [
            (900_000u64, 8u64 << 20),
            (3_370_000, 64 << 20),
            (60_000_000, 64 << 20),
            (10, 1),
        ] {
            let plan = ProofPlan::for_memory(t, mem);
            assert!(plan.memory(t) <= mem.max(BYTES as u64), "{plan:?}");
            assert!((1..=16).contains(&plan.window));
        }
    }

    #[test]
    fn hash_to_group_is_canonical_and_spread() {
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..200 {
            let x = hash_to_group(&seed(i));
            assert!(Elem::from_bytes(x.as_bytes()).is_ok());
            assert!(seen.insert(x));
        }
    }
}
