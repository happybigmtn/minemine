//! Exact prices as `u128` fractions, and a payout with its last unit drawn
//! (`docs/build/HOUSE-MODE.md`, section 2.4).
//!
//! A payout of `stake x n / d` units is `q = floor(stake x n / d)`, plus one more unit when a draw
//! `u` from the round's seed, uniform on `[0, d)`, is below `r = stake x n mod d`. Its expectation
//! is `q + r / d = stake x n / d` exactly, so not even the rounding gives anyone an edge, and it
//! is never more than `ceil(stake x n / d)`, which is what the cover holds.

use mine_core::Hash;
use mine_kernel::num::{div_rem_wide, mul_wide};

/// A non-negative fraction `num / den`, kept in lowest terms. `den` is never zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ratio {
    /// The numerator.
    pub num: u128,
    /// The denominator.
    pub den: u128,
}

/// The greatest common divisor.
pub fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl Ratio {
    /// `num / den` in lowest terms. `den` must not be zero.
    pub fn new(num: u128, den: u128) -> Ratio {
        assert!(den != 0, "a fraction needs a denominator");
        let g = gcd(num, den).max(1);
        Ratio {
            num: num / g,
            den: den / g,
        }
    }

    /// A whole number.
    pub fn whole(n: u128) -> Ratio {
        Ratio { num: n, den: 1 }
    }

    /// One.
    pub const ONE: Ratio = Ratio { num: 1, den: 1 };

    /// Zero.
    pub const ZERO: Ratio = Ratio { num: 0, den: 1 };

    /// The product, in lowest terms. Panics on overflow: every product the house makes is
    /// bounded far below 2^128 (`blackjack.rs` says why for its own).
    pub fn mul(self, other: Ratio) -> Ratio {
        // Cross-reduce first, so that the products stay small.
        let g1 = gcd(self.num, other.den).max(1);
        let g2 = gcd(other.num, self.den).max(1);
        let num = (self.num / g1)
            .checked_mul(other.num / g2)
            .expect("a price's numerator fits");
        let den = (self.den / g2)
            .checked_mul(other.den / g1)
            .expect("a price's denominator fits");
        Ratio::new(num, den)
    }

    /// Whether `self <= other`.
    pub fn le(self, other: Ratio) -> bool {
        mul_wide(self.num, other.den) <= mul_wide(other.num, self.den)
    }

    /// `stake x self` as (floor, remainder): the floor in units, and the remainder over `den`.
    pub fn of(self, stake: u128) -> (u128, u128) {
        let (hi, lo) = mul_wide(stake, self.num);
        div_rem_wide(hi, lo, self.den).expect("a payout fits in 128 bits")
    }

    /// `stake x self`, rounded up: the most a payout of it can be.
    pub fn ceil_of(self, stake: u128) -> u128 {
        let (q, r) = self.of(stake);
        q + u128::from(r > 0)
    }

    /// The decimal of the fraction to four places, for the screen and the logs only.
    pub fn decimal(self) -> String {
        let scaled = self.of(10_000).0;
        format!("{}.{:04}", scaled / 10_000, scaled % 10_000)
    }

    /// The fraction as text: `n` or `n/d`.
    pub fn text(self) -> String {
        if self.den == 1 {
            format!("{}", self.num)
        } else {
            format!("{}/{}", self.num, self.den)
        }
    }
}

/// `stake x price`, with the last unit drawn from `seed` as the round's draw `UNIT + bet`
/// (`draw.rs`): exact in expectation.
pub fn pay(stake: u128, price: Ratio, seed: &Hash, round: u64, bet: u32) -> u128 {
    let (q, r) = price.of(stake);
    if r == 0 {
        return q;
    }
    let u = crate::draw::int(seed, round, crate::draw::UNIT + bet, price.den);
    q + u128::from(u < r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_reduce_and_multiply_exactly() {
        assert_eq!(Ratio::new(495, 244), Ratio { num: 495, den: 244 });
        assert_eq!(Ratio::new(156, 78), Ratio::whole(2));
        assert_eq!(Ratio::new(13, 9).mul(Ratio::new(9, 13)), Ratio::ONE);
        assert!(Ratio::new(36, 1).le(Ratio::whole(36)));
        assert!(!Ratio::new(361, 10).le(Ratio::whole(36)));
        assert_eq!(Ratio::new(11, 5).decimal(), "2.2000");
    }

    #[test]
    fn a_payout_is_its_floor_and_a_drawn_unit() {
        let price = Ratio::new(495, 244);
        let stake = 1_000_000_000_000_000_000u128;
        let (q, r) = price.of(stake);
        assert_eq!(q, stake * 495 / 244);
        assert_eq!(r, stake * 495 % 244);
        for round in 0..50 {
            let p = pay(stake, price, &[7; 32], round, 0);
            assert!(p == q || p == q + 1);
        }
        assert_eq!(price.ceil_of(stake), q + 1);
        assert_eq!(pay(244, price, &[1; 32], 0, 0), 495);
    }
}
