//! Each wager's exact law: its edge per unit staked, its largest profit per unit, and the
//! distribution of its net per unit, as fractions. Copied from the engine's
//! `research/economics/model/inputs/wager-params-v2.json` (`edge_exact`, `max_profit_multiple`,
//! `outcome_distribution_exact`); `tests/laws.rs` holds every figure to that file and to an exact
//! enumeration of the draw.

/// A fraction `num / den`, `den > 0`, in lowest terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frac {
    /// Numerator.
    pub num: u128,
    /// Denominator.
    pub den: u128,
}

/// A signed fraction, a net per unit staked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    /// Numerator, signed.
    pub num: i128,
    /// Denominator.
    pub den: u128,
}

const fn f(num: u128, den: u128) -> Frac {
    Frac { num, den }
}

const fn n(num: i128, den: u128) -> Net {
    Net { num, den }
}

/// One wager's law.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Law {
    /// The engine's wager id.
    pub wager: &'static str,
    /// The house edge per unit staked: the expected cost C of one unit.
    pub edge: Frac,
    /// The most a unit staked can win, net.
    pub max_profit: u128,
    /// Each net per unit and its probability; the probabilities sum to one.
    pub outcomes: &'static [(Frac, Net)],
}

/// Every wager of the vendored games.
pub const LAWS: &[Law] = &[
    Law {
        wager: "american-roulette.straight",
        edge: f(1, 19),
        max_profit: 35,
        outcomes: &[(f(37, 38), n(-1, 1)), (f(1, 38), n(35, 1))],
    },
    Law {
        wager: "american-roulette.split",
        edge: f(1, 19),
        max_profit: 17,
        outcomes: &[(f(18, 19), n(-1, 1)), (f(1, 19), n(17, 1))],
    },
    Law {
        wager: "american-roulette.street",
        edge: f(1, 19),
        max_profit: 11,
        outcomes: &[(f(35, 38), n(-1, 1)), (f(3, 38), n(11, 1))],
    },
    Law {
        wager: "american-roulette.zerostreet",
        edge: f(1, 19),
        max_profit: 11,
        outcomes: &[(f(35, 38), n(-1, 1)), (f(3, 38), n(11, 1))],
    },
    Law {
        wager: "american-roulette.corner",
        edge: f(1, 19),
        max_profit: 8,
        outcomes: &[(f(17, 19), n(-1, 1)), (f(2, 19), n(8, 1))],
    },
    Law {
        wager: "american-roulette.line",
        edge: f(1, 19),
        max_profit: 5,
        outcomes: &[(f(16, 19), n(-1, 1)), (f(3, 19), n(5, 1))],
    },
    Law {
        wager: "american-roulette.column",
        edge: f(1, 19),
        max_profit: 2,
        outcomes: &[(f(13, 19), n(-1, 1)), (f(6, 19), n(2, 1))],
    },
    Law {
        wager: "american-roulette.dozen",
        edge: f(1, 19),
        max_profit: 2,
        outcomes: &[(f(13, 19), n(-1, 1)), (f(6, 19), n(2, 1))],
    },
    Law {
        wager: "american-roulette.red",
        edge: f(1, 19),
        max_profit: 1,
        outcomes: &[(f(10, 19), n(-1, 1)), (f(9, 19), n(1, 1))],
    },
    Law {
        wager: "american-roulette.five",
        edge: f(3, 38),
        max_profit: 6,
        outcomes: &[(f(33, 38), n(-1, 1)), (f(5, 38), n(6, 1))],
    },
    Law {
        wager: "dragon-tiger.main",
        edge: f(31, 830),
        max_profit: 1,
        outcomes: &[
            (f(192, 415), n(-1, 1)),
            (f(31, 415), n(-1, 2)),
            (f(192, 415), n(1, 1)),
        ],
    },
    Law {
        wager: "dragon-tiger.tie",
        edge: f(43, 415),
        max_profit: 11,
        outcomes: &[(f(384, 415), n(-1, 1)), (f(31, 415), n(11, 1))],
    },
    Law {
        wager: "dragon-tiger.suited_tie",
        edge: f(58, 415),
        max_profit: 50,
        outcomes: &[(f(408, 415), n(-1, 1)), (f(7, 415), n(50, 1))],
    },
];

/// The law of a wager id.
pub fn law(wager: &str) -> Option<&'static Law> {
    LAWS.iter().find(|l| l.wager == wager)
}

/// The wager id the engine prices an American Roulette target under.
pub fn roulette_wager(bet: crate::american_roulette::Bet) -> &'static str {
    use crate::american_roulette::Bet as B;
    match bet {
        B::Straight(_) => "american-roulette.straight",
        B::Split(_) => "american-roulette.split",
        B::Street(_) => "american-roulette.street",
        B::ZeroStreet(_) => "american-roulette.zerostreet",
        B::Corner(_) => "american-roulette.corner",
        B::Five => "american-roulette.five",
        B::Line(_) => "american-roulette.line",
        B::Column(_) => "american-roulette.column",
        B::Dozen(_) => "american-roulette.dozen",
        // The six even-money targets share one row.
        B::Red | B::Black | B::Even | B::Odd | B::Low | B::High => "american-roulette.red",
    }
}

/// The wager id the engine prices a Dragon Tiger target under.
pub fn dragon_tiger_wager(bet: crate::dragon_tiger::Bet) -> &'static str {
    use crate::dragon_tiger::Bet as B;
    match bet {
        B::Dragon | B::Tiger => "dragon-tiger.main",
        B::Tie => "dragon-tiger.tie",
        B::SuitedTie => "dragon-tiger.suited_tie",
    }
}
