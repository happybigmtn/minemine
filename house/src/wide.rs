//! Exact C for a fraction whose numerator or denominator passes 128 bits (Span's basic-strategy
//! cost; Ridge's BEACONS): fixed-width integers of six 64-bit limbs, least significant first,
//! and the C of an amount at such a fraction as whole units and the rest in 10^-18 of a unit,
//! both rounded down, as `round::cost_of` gives every other figure. Credited as two charges
//! ([`charges`]) whose denominators are 1 and 10^18, so they sum with any other charge of a step
//! without a wide common denominator.

use crate::round::SCALE;
use crate::rules::Charge;
use mine_edge_rules::law::Frac;

/// An unsigned integer of 384 bits, least significant limb first.
pub type Wide = [u64; 6];

/// `a × b`, `None` past 384 bits.
pub fn mul(a: u128, b: &Wide) -> Option<Wide> {
    let (a0, a1) = (a as u64, (a >> 64) as u64);
    let mut out = [0u64; 7];
    for (shift, ai) in [(0usize, a0), (1, a1)] {
        let mut carry = 0u128;
        for (j, bj) in b.iter().enumerate() {
            let t = u128::from(ai) * u128::from(*bj) + u128::from(out[shift + j]) + carry;
            out[shift + j] = t as u64;
            carry = t >> 64;
        }
        if shift + 6 < 7 {
            out[shift + 6] = carry as u64;
        } else if carry != 0 {
            return None;
        }
    }
    (out[6] == 0).then(|| out[..6].try_into().expect("six limbs"))
}

fn ge(a: &Wide, b: &Wide) -> bool {
    for i in (0..6).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn sub(a: &Wide, b: &Wide) -> Wide {
    let mut out = [0u64; 6];
    let mut borrow = 0u64;
    for i in 0..6 {
        let (d, o1) = a[i].overflowing_sub(b[i]);
        let (d, o2) = d.overflowing_sub(borrow);
        out[i] = d;
        borrow = u64::from(o1 || o2);
    }
    out
}

/// Quotient and remainder, by long division. `d` must not be zero.
pub fn divrem(x: &Wide, d: &Wide) -> (Wide, Wide) {
    let mut q = [0u64; 6];
    let mut r = [0u64; 6];
    for bit in (0..384).rev() {
        for i in (1..6).rev() {
            r[i] = (r[i] << 1) | (r[i - 1] >> 63);
        }
        r[0] = (r[0] << 1) | ((x[bit / 64] >> (bit % 64)) & 1);
        if ge(&r, d) {
            r = sub(&r, d);
            q[bit / 64] |= 1 << (bit % 64);
        }
    }
    (q, r)
}

/// A decimal string as a wide integer; `None` for anything but digits, or past 384 bits.
pub fn parse(s: &str) -> Option<Wide> {
    let mut w = [0u64; 6];
    for ch in s.bytes() {
        if !ch.is_ascii_digit() {
            return None;
        }
        w = mul(10, &w)?;
        let mut carry = u128::from(ch - b'0');
        for limb in &mut w {
            let t = u128::from(*limb) + carry;
            *limb = t as u64;
            carry = t >> 64;
        }
        if carry != 0 {
            return None;
        }
    }
    Some(w)
}

/// The C of `amount` at `num / den` per unit: whole units and the rest in 10^-18 of a unit, both
/// rounded down. `None` past 128 bits of whole units, or for a zero denominator.
pub fn cost_parts(amount: u128, num: &Wide, den: &Wide) -> Option<(u128, u128)> {
    if den.iter().all(|l| *l == 0) {
        return None;
    }
    let (q, r) = divrem(&mul(amount, num)?, den);
    if q[2..].iter().any(|l| *l != 0) {
        return None;
    }
    let whole = u128::from(q[0]) | (u128::from(q[1]) << 64);
    let (f, _) = divrem(&mul(SCALE, &r)?, den);
    let frac = u128::from(f[0]) | (u128::from(f[1]) << 64);
    Some((whole, frac))
}

/// The two charges that credit exactly `(whole, frac)` of [`cost_parts`]: the whole units at one
/// per unit, the rest at 10^-18 per unit.
pub fn split(whole: u128, frac: u128) -> Vec<Charge> {
    vec![
        Charge {
            amount: whole,
            edge: Frac { num: 1, den: 1 },
        },
        Charge {
            amount: frac,
            edge: Frac { num: 1, den: SCALE },
        },
    ]
}

/// The charges that credit [`cost_parts`] of `amount` at `num / den`.
pub fn charges(amount: u128, num: &Wide, den: &Wide) -> Option<Vec<Charge>> {
    let (whole, frac) = cost_parts(amount, num, den)?;
    Some(split(whole, frac))
}

/// A fraction that fits in 128 bits, as wide limbs.
pub fn of(f: Frac) -> (Wide, Wide) {
    let w = |x: u128| [x as u64, (x >> 64) as u64, 0, 0, 0, 0];
    (w(f.num), w(f.den))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_fraction_credits_as_cost_of_does() {
        let f = Frac { num: 7, den: 495 };
        for amount in [0u128, 1, 495, 10u128.pow(18), 123_456_789_000_000_000_007] {
            let (n, d) = of(f);
            assert_eq!(
                cost_parts(amount, &n, &d),
                crate::round::cost_of(&[Charge { amount, edge: f }]),
                "{amount}"
            );
        }
    }

    #[test]
    fn parse_reads_decimal() {
        assert_eq!(parse("0"), Some([0; 6]));
        assert_eq!(
            parse("18446744073709551616"),
            Some([0, 1, 0, 0, 0, 0]),
            "2^64"
        );
        assert_eq!(parse("1x"), None);
    }
}
