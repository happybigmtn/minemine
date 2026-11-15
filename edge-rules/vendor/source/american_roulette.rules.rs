//! Independent American GameSetup/help and American CDN mapping authority.
use rand::{rngs::StdRng, Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub const CHIPS: [i64; 7] = [10, 50, 100, 500, 2500, 10000, 50000];
pub const INITIAL_BALANCE: i64 = 100000;
/// The stake step and minimum per target, $0.10.
pub const STAKE_QUANTUM: i64 = 10;
/// The table maximum over the whole book (A7).
pub const TABLE_LIMIT: i64 = 25_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum Pocket {
    Number(u8),
    DoubleZero,
}
impl Pocket {
    pub fn from_index(index: u8) -> Self {
        if index == 37 {
            Self::DoubleZero
        } else {
            Self::Number(index)
        }
    }
    pub fn label(self) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::DoubleZero => "00".into(),
        }
    }
    pub fn valid(self) -> bool {
        matches!(self, Self::Number(0..=36) | Self::DoubleZero)
    }
    pub fn red(self) -> bool {
        matches!(
            self,
            Self::Number(
                1 | 3 | 5 | 7 | 9 | 12 | 14 | 16 | 18 | 19 | 21 | 23 | 25 | 27 | 30 | 32 | 34 | 36
            )
        )
    }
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum Bet {
    Straight(Pocket),
    Split([Pocket; 2]),
    Street(u8),
    ZeroStreet(u8),
    Corner(u8),
    Five,
    Line(u8),
    Column(u8),
    Dozen(u8),
    Red,
    Black,
    Even,
    Odd,
    Low,
    High,
}
impl Bet {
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
    pub fn valid(self) -> bool {
        Self::roster().contains(&self)
    }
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
    pub number: Pocket,
}
impl Round {
    pub fn validate(&self) -> Result<(), String> {
        if self.number.valid() {
            Ok(())
        } else {
            Err("Invalid American pocket".into())
        }
    }
    pub fn return_multiple(&self, bet: Bet) -> u16 {
        if bet.numbers().contains(&self.number) {
            bet.profit_ratio() + 1
        } else {
            0
        }
    }
}
#[derive(Clone, Debug)]
pub struct ResultRow {
    pub bet: Bet,
    pub stake: i64,
    pub gross: i64,
    pub net: i64,
}
#[derive(Clone)]
struct Book {
    balance: i64,
    stakes: BTreeMap<Bet, i64>,
}
pub struct Table {
    pub balance: i64,
    pub stakes: BTreeMap<Bet, i64>,
    pub history: Vec<Round>,
    pub results: Vec<ResultRow>,
    previous: BTreeMap<Bet, i64>,
    undo: Vec<Book>,
    rng: StdRng,
}
/// A wheel input expands into ordinary straight wagers, never a new payout class.
/// Two on each side is the observed default; the own American source allows0..9.
pub fn neighbours(center: Pocket, each_side: u8) -> Result<Vec<Bet>, String> {
    if each_side > 9 {
        return Err("American neighbours must be between0 and9 each side".into());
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
impl Table {
    pub fn new(seed: u64) -> Self {
        Self {
            balance: INITIAL_BALANCE,
            stakes: BTreeMap::new(),
            history: vec![],
            results: vec![],
            previous: BTreeMap::new(),
            undo: vec![],
            rng: StdRng::seed_from_u64(seed),
        }
    }
    pub fn active(&self) -> i64 {
        self.stakes.values().sum()
    }
    pub fn eligibility(&self, bet: Bet, amount: i64) -> Result<(), String> {
        if !bet.valid() {
            return Err("Target is outside this American topology".into());
        }
        if amount < STAKE_QUANTUM || amount % STAKE_QUANTUM != 0 {
            return Err("Local minimum/step is $0.10".into());
        }
        if amount > self.balance {
            return Err("Insufficient local balance".into());
        }
        if self.stakes.get(&bet).copied().unwrap_or(0) + amount > bet.limit() {
            return Err("Per-target limit reached".into());
        }
        if self.active() + amount > TABLE_LIMIT {
            return Err("Table limit reached".into());
        }
        Ok(())
    }
    fn remember(&mut self) {
        if self.undo.len() >= 128 {
            self.undo.remove(0);
        }
        self.undo.push(Book {
            balance: self.balance,
            stakes: self.stakes.clone(),
        });
    }
    /// Projects the exact native clamp and validation without reserving money or editing undo.
    ///
    /// # Errors
    /// Returns the same placement refusal as [`Self::place`].
    pub fn preview_place(&self, bet: Bet, amount: i64) -> Result<BTreeMap<Bet, i64>, String> {
        let amount = amount.min(bet.limit() - self.stakes.get(&bet).copied().unwrap_or(0));
        self.eligibility(bet, amount)?;
        let mut stakes = self.stakes.clone();
        *stakes.entry(bet).or_default() += amount;
        Ok(stakes)
    }
    pub fn place(&mut self, bet: Bet, amount: i64) -> Result<(), String> {
        let stakes = self.preview_place(bet, amount)?;
        let amount =
            stakes.get(&bet).copied().unwrap_or(0) - self.stakes.get(&bet).copied().unwrap_or(0);
        self.remember();
        self.balance -= amount;
        self.stakes = stakes;
        Ok(())
    }
    pub fn bundle_eligibility(&self, bets: &[Bet], amount: i64) -> Result<(), String> {
        if bets.is_empty()
            || bets.iter().collect::<std::collections::BTreeSet<_>>().len() != bets.len()
        {
            return Err("Bundle needs distinct targets".into());
        }
        for bet in bets {
            self.eligibility(*bet, amount)?;
        }
        let cost = amount * bets.len() as i64;
        if cost > self.balance || self.active() + cost > TABLE_LIMIT {
            return Err("Insufficient balance/table capacity for the complete bundle".into());
        }
        Ok(())
    }
    /// Projects an atomic bundle using the same current-book checks as native placement.
    ///
    /// # Errors
    /// Returns the same bundle refusal as [`Self::place_bundle`].
    pub fn preview_bundle(&self, bets: &[Bet], amount: i64) -> Result<BTreeMap<Bet, i64>, String> {
        self.bundle_eligibility(bets, amount)?;
        let mut stakes = self.stakes.clone();
        for bet in bets {
            *stakes.entry(*bet).or_default() += amount;
        }
        Ok(stakes)
    }
    pub fn place_bundle(&mut self, bets: &[Bet], amount: i64) -> Result<(), String> {
        let stakes = self.preview_bundle(bets, amount)?;
        self.remember();
        self.balance -= amount * bets.len() as i64;
        self.stakes = stakes;
        Ok(())
    }
    pub fn undo(&mut self) -> Result<(), String> {
        let b = self.undo.pop().ok_or("No edit to undo")?;
        self.balance = b.balance;
        self.stakes = b.stakes;
        Ok(())
    }
    pub fn clear(&mut self) {
        if !self.stakes.is_empty() {
            self.remember();
            self.balance += self.active();
            self.stakes.clear();
        }
    }
    pub fn double(&mut self) -> Result<(), String> {
        if self.stakes.is_empty() {
            return Err("Place a bet first".into());
        }
        let changed = self
            .stakes
            .iter()
            .map(|(b, s)| (*b, (*s * 2).min(b.limit())))
            .collect::<BTreeMap<_, _>>();
        let cost = changed.values().sum::<i64>() - self.active();
        if cost > self.balance || self.active() + cost > TABLE_LIMIT {
            return Err("Insufficient balance/table capacity to double all bets".into());
        }
        self.remember();
        self.balance -= cost;
        self.stakes = changed;
        Ok(())
    }
    pub fn rebet(&mut self) -> Result<(), String> {
        if !self.stakes.is_empty() {
            return Err("Clear the current book before rebetting".into());
        }
        let cost = self.previous.values().sum::<i64>();
        if cost == 0 || cost > self.balance {
            return Err("No affordable previous book".into());
        }
        self.remember();
        self.stakes = self.previous.clone();
        self.balance -= cost;
        Ok(())
    }
    /// The gross the book returns on `round`: each target's stake times its return multiple.
    pub fn gross(&self, round: &Round) -> i64 {
        self.stakes
            .iter()
            .map(|(bet, stake)| stake * i64::from(round.return_multiple(*bet)))
            .sum()
    }
    pub fn settle(&mut self, round: Round) -> Result<(), String> {
        round.validate()?;
        if self.stakes.is_empty() {
            return Err("No committed wagers".into());
        }
        self.previous = self.stakes.clone();
        self.results.clear();
        for (bet, stake) in std::mem::take(&mut self.stakes) {
            let gross = stake * i64::from(round.return_multiple(bet));
            self.balance += gross;
            self.results.push(ResultRow {
                bet,
                stake,
                gross,
                net: gross - stake,
            });
        }
        self.history.push(round);
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.undo.clear();
        Ok(())
    }
    /// Offline uniform American wheel, not a captured server RNG algorithm.
    pub fn demonstration_round(&mut self) -> Round {
        Round {
            number: Pocket::from_index(self.rng.random_range(0..38)),
        }
    }
}
