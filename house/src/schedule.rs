//! A bet's conventional schedule, and its price at true odds (GDD decision 145).
//!
//! The engine of the casino games (rsociety-company `products/edge`) settles each bet by a
//! conventional schedule: for each class of outcome, what the bet returns per unit staked, and the
//! class's exact probability. Its expected cost per unit, `C = 1 - sum(p x gross)`, is the edge
//! credit (`docs/ECONOMY.md` section 3 there). House mode pays the same schedule at true odds:
//! every class that wins (returns more than the stake) has its profit scaled by one exact
//! factor `k`, and every other class (a push, a half returned, a loss) is left as it is, so that
//! `sum(p x gross) = 1` exactly. `C` stays the bet's reference cost for the saved figure.

use crate::frac::Ratio;

/// `a + b`, exact.
pub fn add(a: Ratio, b: Ratio) -> Ratio {
    let g = crate::frac::gcd(a.den, b.den).max(1);
    let (da, db) = (a.den / g, b.den / g);
    Ratio::new(
        a.num * db + b.num * da,
        a.den.checked_mul(db).expect("a sum's denominator fits"),
    )
}

/// `a - b`, exact; `b` must not be over `a`.
pub fn sub(a: Ratio, b: Ratio) -> Ratio {
    let g = crate::frac::gcd(a.den, b.den).max(1);
    let (da, db) = (a.den / g, b.den / g);
    Ratio::new(
        a.num * db - b.num * da,
        a.den.checked_mul(db).expect("a difference's denominator fits"),
    )
}

/// One class of a bet's outcomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Class {
    /// Its exact probability.
    pub p: Ratio,
    /// What the conventional schedule returns per unit staked, the stake included.
    pub conventional: Ratio,
    /// What house mode returns: the conventional return for a class that does not win, and for
    /// one that does, one plus its profit times the schedule's factor.
    pub fair: Ratio,
}

/// A bet's classes, priced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// The classes, in the engine's order of settlement.
    pub classes: Vec<Class>,
    /// The conventional schedule's expected cost per unit: the engine's `C`.
    pub edge: Ratio,
    /// The factor every winning class's profit is scaled by.
    pub factor: Ratio,
}

impl Schedule {
    /// A schedule from its classes as (probability, conventional return). The probabilities
    /// must add up to one, and at least one class must win.
    pub fn new(classes: &[(Ratio, Ratio)]) -> Schedule {
        let total = classes.iter().fold(Ratio::ZERO, |s, (p, _)| add(s, *p));
        assert_eq!(total, Ratio::ONE, "a schedule's chances add up to one");
        let wins = |g: Ratio| !g.le(Ratio::ONE);
        let mean = classes.iter().fold(Ratio::ZERO, |s, (p, g)| add(s, p.mul(*g)));
        // C = 1 - E[gross]; a schedule at or over fair (an odds bet) has C = 0.
        let edge = if mean.le(Ratio::ONE) {
            sub(Ratio::ONE, mean)
        } else {
            Ratio::ZERO
        };
        let (mut won, mut profit, mut kept) = (Ratio::ZERO, Ratio::ZERO, Ratio::ZERO);
        for (p, g) in classes {
            if wins(*g) {
                won = add(won, *p);
                profit = add(profit, p.mul(sub(*g, Ratio::ONE)));
            } else {
                kept = add(kept, p.mul(*g));
            }
        }
        assert!(profit.num > 0, "a schedule wins somewhere");
        let factor = sub(sub(Ratio::ONE, kept), won).mul(Ratio::new(profit.den, profit.num));
        let classes = classes
            .iter()
            .map(|(p, g)| Class {
                p: *p,
                conventional: *g,
                fair: if wins(*g) {
                    add(Ratio::ONE, sub(*g, Ratio::ONE).mul(factor))
                } else {
                    *g
                },
            })
            .collect();
        Schedule {
            classes,
            edge,
            factor,
        }
    }

    /// The expected return per unit at the fair prices: exactly one.
    pub fn fair_mean(&self) -> Ratio {
        self.classes
            .iter()
            .fold(Ratio::ZERO, |s, c| add(s, c.p.mul(c.fair)))
    }

    /// The most a unit can return at the fair prices.
    pub fn top(&self) -> Ratio {
        self.classes
            .iter()
            .map(|c| c.fair)
            .fold(Ratio::ZERO, |m, g| if m.le(g) { g } else { m })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragon_with_its_half_back_on_a_tie_is_repriced_exactly() {
        // Eight decks: P(tie) = 31/415, P(Dragon) = 192/415; the engine's C is 31/830.
        let s = Schedule::new(&[
            (Ratio::new(192, 415), Ratio::whole(2)),
            (Ratio::new(31, 415), Ratio::new(1, 2)),
            (Ratio::new(192, 415), Ratio::ZERO),
        ]);
        assert_eq!(s.edge, Ratio::new(31, 830));
        assert_eq!(s.factor, Ratio::new(415, 384));
        assert_eq!(s.classes[0].fair, Ratio::new(799, 384));
        assert_eq!(s.fair_mean(), Ratio::ONE);
    }

    #[test]
    fn a_field_bet_keeps_its_two_levels() {
        let s = Schedule::new(&[
            (Ratio::new(14, 36), Ratio::whole(2)),
            (Ratio::new(2, 36), Ratio::whole(3)),
            (Ratio::new(20, 36), Ratio::ZERO),
        ]);
        assert_eq!(s.edge, Ratio::new(1, 18));
        assert_eq!(s.classes[0].fair, Ratio::new(19, 9));
        assert_eq!(s.classes[1].fair, Ratio::new(29, 9));
        assert_eq!(s.fair_mean(), Ratio::ONE);
    }
}
