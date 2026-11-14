//! American Roulette: 38 pockets, 0 and 00 (the engine's `src/american_roulette/rules.rs`).
//!
//! Copied without its `Table` (balance, undo, rebet, a `StdRng` wheel) and without `serde`
//! (`VENDOR.md`). The topology, the roster of 159 targets, their payouts and the return of a
//! round are the engine's, unchanged.

/// The engine's chips, in cents (reference only).
pub const CHIPS: [i64; 7] = [10, 50, 100, 500, 2500, 10000, 50000];
/// The engine's stake step and minimum per target, in cents (reference only).
pub const STAKE_QUANTUM: i64 = 10;
/// The engine's table maximum over the whole book, in cents (reference only).
pub const TABLE_LIMIT: i64 = 25_000_000;

/// A pocket of the wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Pocket {
    /// 0 to 36.
    Number(u8),
    /// 00.
    DoubleZero,
}

impl Pocket {
    /// The pocket of index 0 to 37: 0 to 36, then 00.
    pub fn from_index(index: u8) -> Self {
        if index == 37 {
            Self::DoubleZero
        } else {
            Self::Number(index)
        }
    }

    /// Its index, 0 to 37: the inverse of [`Pocket::from_index`].
    pub fn index(self) -> u8 {
        match self {
            Self::Number(n) => n,
            Self::DoubleZero => 37,
        }
    }

    /// Its label: the number, or "00".
    pub fn label(self) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::DoubleZero => "00".into(),
        }
    }

    /// Whether it is on this wheel.
    pub fn valid(self) -> bool {
        matches!(self, Self::Number(0..=36) | Self::DoubleZero)
    }

    /// Whether it is red.
    pub fn red(self) -> bool {
        matches!(
            self,
            Self::Number(
                1 | 3 | 5 | 7 | 9 | 12 | 14 | 16 | 18 | 19 | 21 | 23 | 25 | 27 | 30 | 32 | 34 | 36
            )
        )
    }

    /// Whether it is 0 or 00.
    pub fn zero(self) -> bool {
        matches!(self, Self::Number(0) | Self::DoubleZero)
    }

    /// The pocket's colour as a word, so the result never relies on colour alone.
    #[must_use]
    pub fn colour(self) -> &'static str {
        if self.zero() {
            "GREEN"
        } else if self.red() {
            "RED"
        } else {
            "BLACK"
        }
    }
}

/// The wheel's order of pockets.
pub const WHEEL: [Pocket; 38] = [
    Pocket::Number(0),
    Pocket::Number(28),
    Pocket::Number(9),
    Pocket::Number(26),
    Pocket::Number(30),
    Pocket::Number(11),
    Pocket::Number(7),
    Pocket::Number(20),
    Pocket::Number(32),
    Pocket::Number(17),
    Pocket::Number(5),
    Pocket::Number(22),
    Pocket::Number(34),
    Pocket::Number(15),
    Pocket::Number(3),
    Pocket::Number(24),
    Pocket::Number(36),
    Pocket::Number(13),
    Pocket::Number(1),
    Pocket::DoubleZero,
    Pocket::Number(27),
    Pocket::Number(10),
    Pocket::Number(25),
    Pocket::Number(29),
    Pocket::Number(12),
    Pocket::Number(8),
    Pocket::Number(19),
    Pocket::Number(31),
    Pocket::Number(18),
    Pocket::Number(6),
    Pocket::Number(21),
    Pocket::Number(33),
    Pocket::Number(16),
    Pocket::Number(4),
    Pocket::Number(23),
    Pocket::Number(35),
    Pocket::Number(14),
    Pocket::Number(2),
];

/// A target on the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bet {
    /// One pocket, 35:1.
    Straight(Pocket),
    /// Two neighbouring pockets, 17:1.
    Split([Pocket; 2]),
    /// A row of three from `n`, 11:1.
    Street(u8),
    /// One of the three streets that take a zero, 11:1.
    ZeroStreet(u8),
    /// Four pockets around a corner from `n`, 8:1.
    Corner(u8),
    /// 0, 00, 1, 2 and 3, 6:1.
    Five,
    /// Two rows from `n`, six pockets, 5:1.
    Line(u8),
    /// A column, 2:1.
    Column(u8),
    /// A dozen, 2:1.
    Dozen(u8),
    /// Red, 1:1.
    Red,
    /// Black, 1:1.
    Black,
    /// Even, 1:1.
    Even,
    /// Odd, 1:1.
    Odd,
    /// 1 to 18, 1:1.
    Low,
    /// 19 to 36, 1:1.
    High,
}

impl Bet {
    /// Every target, in the engine's order: 159 of them.
    pub fn roster() -> Vec<Self> {
        let mut bets = (0..38)
            .map(|n| Self::Straight(Pocket::from_index(n)))
            .collect::<Vec<_>>();
        for a in 1..=36 {
            if a % 3 != 0 {
                bets.push(Self::Split([Pocket::Number(a), Pocket::Number(a + 1)]));
            }
            if a <= 33 {
                bets.push(Self::Split([Pocket::Number(a), Pocket::Number(a + 3)]));
            }
        }
        bets.extend([
            Self::Split([Pocket::Number(0), Pocket::Number(1)]),
            Self::Split([Pocket::Number(0), Pocket::DoubleZero]),
            Self::Split([Pocket::DoubleZero, Pocket::Number(3)]),
        ]);
        for n in (1..=34).step_by(3) {
            bets.push(Self::Street(n));
        }
        bets.extend([
            Self::ZeroStreet(1),
            Self::ZeroStreet(2),
            Self::ZeroStreet(3),
            Self::Five,
        ]);
        for n in 1..=32 {
            if n % 3 != 0 {
                bets.push(Self::Corner(n));
            }
        }
        for n in (1..=31).step_by(3) {
            bets.push(Self::Line(n));
        }
        for n in 1..=3 {
            bets.extend([Self::Column(n), Self::Dozen(n)]);
        }
        bets.extend([
            Self::Red,
            Self::Black,
            Self::Even,
            Self::Odd,
            Self::Low,
            Self::High,
        ]);
        bets
    }

    /// Whether the target is on this layout.
    pub fn valid(self) -> bool {
        Self::roster().contains(&self)
    }

    /// The pockets it covers; none for a target not on the layout.
    pub fn numbers(self) -> Vec<Pocket> {
        if !self.valid() {
            return vec![];
        }
        match self {
            Self::Straight(n) => vec![n],
            Self::Split(n) => n.to_vec(),
            Self::Street(n) => (n..n + 3).map(Pocket::Number).collect(),
            Self::ZeroStreet(1) => vec![Pocket::Number(0), Pocket::Number(1), Pocket::Number(2)],
            Self::ZeroStreet(2) => vec![Pocket::DoubleZero, Pocket::Number(2), Pocket::Number(3)],
            Self::ZeroStreet(_) => vec![Pocket::Number(0), Pocket::DoubleZero, Pocket::Number(2)],
            Self::Corner(n) => [n, n + 1, n + 3, n + 4]
                .into_iter()
                .map(Pocket::Number)
                .collect(),
            Self::Five => vec![
                Pocket::Number(0),
                Pocket::DoubleZero,
                Pocket::Number(1),
                Pocket::Number(2),
                Pocket::Number(3),
            ],
            Self::Line(n) => (n..n + 6).map(Pocket::Number).collect(),
            Self::Column(n) => (n..=36).step_by(3).map(Pocket::Number).collect(),
            Self::Dozen(n) => ((n - 1) * 12 + 1..=n * 12).map(Pocket::Number).collect(),
            Self::Red => (1..=36).map(Pocket::Number).filter(|n| n.red()).collect(),
            Self::Black => (1..=36).map(Pocket::Number).filter(|n| !n.red()).collect(),
            Self::Even => (2..=36).step_by(2).map(Pocket::Number).collect(),
            Self::Odd => (1..=35).step_by(2).map(Pocket::Number).collect(),
            Self::Low => (1..=18).map(Pocket::Number).collect(),
            Self::High => (19..=36).map(Pocket::Number).collect(),
        }
    }

    /// Its label.
    pub fn label(self) -> String {
        match self {
            Self::Straight(n) => format!("Straight {}", n.label()),
            Self::Split([a, b]) => format!("Split {}/{}", a.label(), b.label()),
            Self::Street(n) => format!("Street {n}–{}", n + 2),
            Self::ZeroStreet(_) => format!(
                "Street {}",
                self.numbers()
                    .iter()
                    .map(|n| n.label())
                    .collect::<Vec<_>>()
                    .join("/")
            ),
            Self::Corner(n) => format!("Corner {n}/{}/{}/{}", n + 1, n + 3, n + 4),
            Self::Five => "Five 0/00/1/2/3".into(),
            Self::Line(n) => format!("Line {n}–{}", n + 5),
            Self::Column(n) => format!("Column {n}"),
            Self::Dozen(n) => format!("Dozen {n}"),
            Self::Red => "Red".into(),
            Self::Black => "Black".into(),
            Self::Even => "Even".into(),
            Self::Odd => "Odd".into(),
            Self::Low => "1–18".into(),
            Self::High => "19–36".into(),
        }
    }

    /// Its short name, for a keyboard or an agent.
    pub fn mnemonic(self) -> String {
        match self {
            Self::Straight(n) => n.label(),
            Self::Split([a, b]) => format!("s{}/{}", a.label(), b.label()),
            Self::Street(n) => format!("st{n}"),
            Self::ZeroStreet(n) => format!("z{n}"),
            Self::Corner(n) => format!("c{n}"),
            Self::Five => "f5".into(),
            Self::Line(n) => format!("l{n}"),
            Self::Column(n) => format!("co{n}"),
            Self::Dozen(n) => format!("d{n}"),
            Self::Red => "r".into(),
            Self::Black => "b".into(),
            Self::Even => "e".into(),
            Self::Odd => "o".into(),
            Self::Low => "lo".into(),
            Self::High => "hi".into(),
        }
    }

    /// What a win pays to one staked: `b` of `b:1`.
    pub fn profit_ratio(self) -> u16 {
        match self {
            Self::Straight(_) => 35,
            Self::Split(_) => 17,
            Self::Street(_) | Self::ZeroStreet(_) => 11,
            Self::Corner(_) => 8,
            Self::Five => 6,
            Self::Line(_) => 5,
            Self::Column(_) | Self::Dozen(_) => 2,
            _ => 1,
        }
    }

    /// The engine's per-target limit, in cents (reference only).
    pub fn limit(self) -> i64 {
        match self {
            Self::Straight(_) => 50000,
            Self::Split(_) => 100000,
            Self::Street(_) | Self::ZeroStreet(_) => 150000,
            Self::Corner(_) => 200000,
            Self::Five => 250000,
            Self::Line(_) => 300000,
            Self::Column(_) | Self::Dozen(_) => 600000,
            _ => 1000000,
        }
    }
}

/// A spin's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    /// The pocket the ball rests in.
    pub number: Pocket,
}

impl Round {
    /// Refuses a pocket not on the wheel.
    pub fn validate(&self) -> Result<(), String> {
        if self.number.valid() {
            Ok(())
        } else {
            Err("Invalid American pocket".into())
        }
    }

    /// What one staked on `bet` returns, the stake included: `b + 1` on a win, else 0.
    pub fn return_multiple(&self, bet: Bet) -> u16 {
        if bet.numbers().contains(&self.number) {
            bet.profit_ratio() + 1
        } else {
            0
        }
    }
}

/// A wheel input expands into ordinary straight wagers, never a new payout class.
/// Two on each side is the observed default; the own American source allows 0 to 9.
pub fn neighbours(center: Pocket, each_side: u8) -> Result<Vec<Bet>, String> {
    if each_side > 9 {
        return Err("American neighbours must be between 0 and 9 each side".into());
    }
    let index = WHEEL
        .iter()
        .position(|number| *number == center)
        .ok_or("Neighbour centre is outside this American wheel")?;
    let span = isize::from(each_side);
    Ok((-span..=span)
        .map(|offset| Bet::Straight(WHEEL[(index as isize + offset).rem_euclid(38) as usize]))
        .collect())
}
