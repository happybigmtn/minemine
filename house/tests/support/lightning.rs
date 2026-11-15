//! Exact expected cost with lightning (`docs/design/LIGHTNING.md`, "What the build must settle",
//! 1), for par tests: in big rationals, through the game's own rules module.
//!
//! A par sheet with lightning states each bet's C with the strike. These helpers work it out two
//! ways, which a test holds equal:
//!
//! - [`expected_cost`] enumerates every outcome of the game's law and every strike of every one
//!   of its tables (not struck, or each multiple at its weight), settles the book on each through
//!   `round::settle_struck`, the function the chain pays by, and takes the stake less the mean;
//! - [`expected_cost_closed`] uses the strike's independence from the outcome: a bet that wins
//!   returns, on average, its unstruck return times its table's mean multiple
//!   `E = 1 - q + q x (the multiples' mean)`, and a bet that does not win is not helped.
//!
//! Include it from a test with `#[path = "support/lightning.rs"] mod lightning;`.
#![allow(dead_code)]

use mine_house::games::Bet;
use mine_house::round;
use mine_house::rules::{Game, Lightning};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, Zero};

/// A fraction as a big rational.
pub fn q(n: u128, d: u128) -> BigRational {
    BigRational::new(BigInt::from(n), BigInt::from(d))
}

/// A table's law: the multiple a round carries (1: not struck) and its chance.
pub fn strike_law(l: &Lightning) -> Vec<(u32, BigRational)> {
    let (n, d) = (u128::from(l.chance.0), u128::from(l.chance.1));
    let w = u128::from(l.weight());
    let mut law = vec![(1, q(d - n, d))];
    for (m, x) in l.multiples {
        law.push((*m, q(n, d) * q(u128::from(*x), w)));
    }
    law
}

/// A table's mean multiple over every round, struck or not.
pub fn mean(l: &Lightning) -> BigRational {
    strike_law(l)
        .into_iter()
        .map(|(m, p)| p * q(u128::from(m), 1))
        .fold(BigRational::zero(), |a, b| a + b)
}

/// Every strike a round of the game can carry (one multiple per table, in the order of
/// `Game::tempers`), with its chance.
pub fn strikes(g: &dyn Game) -> Vec<(Vec<u32>, BigRational)> {
    let mut all = vec![(Vec::new(), BigRational::one())];
    for l in g.tempers() {
        let law = strike_law(l);
        all = all
            .into_iter()
            .flat_map(|(v, p)| {
                law.iter().map(move |(m, pm)| {
                    let mut v = v.clone();
                    v.push(*m);
                    (v, p.clone() * pm)
                })
            })
            .collect();
    }
    all
}

/// A book's exact expected cost in units, enumerating every outcome of `law` (each outcome as the
/// game's bytes, with its chance) and every strike, settled through `round::settle_struck`.
pub fn expected_cost(g: &dyn Game, bets: &[Bet], law: &[(Vec<u8>, BigRational)]) -> BigRational {
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    let mut back = BigRational::zero();
    for (outcome, p) in law {
        for (strike, ps) in strikes(g) {
            let s = round::settle_struck(g, bets, outcome, &strike).expect("an outcome it draws");
            back += p.clone() * ps * q(s.returned(), 1);
        }
    }
    q(stake, 1) - back
}

/// The same, by the strike's independence from the outcome: a winning bet's return times its
/// table's mean multiple.
pub fn expected_cost_closed(
    g: &dyn Game,
    bets: &[Bet],
    law: &[(Vec<u8>, BigRational)],
) -> BigRational {
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    let mut back = BigRational::zero();
    for (outcome, p) in law {
        let returns = g.settle(bets, outcome).expect("an outcome it draws");
        for (b, r) in bets.iter().zip(returns) {
            let e = match g.temper(b.kind).and_then(|t| g.tempers().get(t)) {
                Some(l) if mine_house::rules::wins(b.amount, r) => mean(l),
                _ => BigRational::one(),
            };
            back += p.clone() * e * q(r, 1);
        }
    }
    q(stake, 1) - back
}

/// A book's expected cost per unit staked.
pub fn per_unit(g: &dyn Game, bets: &[Bet], law: &[(Vec<u8>, BigRational)]) -> BigRational {
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    expected_cost(g, bets, law) / q(stake, 1)
}
