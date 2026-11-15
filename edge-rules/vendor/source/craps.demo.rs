//! Offline Evolution-dialect rehearsal, deliberately separate from PaperRNG.
//! Ratios are observed client facts; this is not Evolution's server implementation.
use crate::craps::economy::STAKE_QUANTUM;
use crate::craps::view::{BetView, ResultKind, SettlementView, TableView};
use serde::{Deserialize, Serialize};

pub type Money = i64; // cents, profit rounded down locally; server rounding unverified
pub const INITIAL_BALANCE: Money = 100_000;
pub use crate::presentation::CHIP_CENTS as CHIPS;
pub const POINTS: [u8; 6] = [4, 5, 6, 8, 9, 10];
/// The totals with a hardway: the pairs a HARD bet waits for (4, 6, 8 and 10).
pub const HARD_TOTALS: [u8; 4] = [4, 6, 8, 10];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum Bet {
    Pass,
    DontPass,
    Come,
    DontCome,
    Win(u8),
    Lose(u8),
    Hard(u8),
    Field,
    Seven,
    Craps,
    Two,
    Three,
    Twelve,
    Eleven,
    Ce,
}
impl Bet {
    pub fn target_id(self) -> String {
        let name = match self {
            Self::Pass => "pass".into(),
            Self::DontPass => "dont-pass".into(),
            Self::Come => "come".into(),
            Self::DontCome => "dont-come".into(),
            Self::Win(n) => format!("win.{n}"),
            Self::Lose(n) => format!("lose.{n}"),
            Self::Hard(n) => format!("hardway.{n}"),
            Self::Field => "field".into(),
            Self::Seven => "seven".into(),
            Self::Craps => "craps".into(),
            Self::Two => "two".into(),
            Self::Three => "three".into(),
            Self::Eleven => "eleven".into(),
            Self::Twelve => "twelve".into(),
            Self::Ce => "ce".into(),
        };
        format!("craps.{name}")
    }
    pub fn all() -> Vec<Self> {
        let mut bets = vec![
            Self::Pass,
            Self::DontPass,
            Self::Come,
            Self::DontCome,
            Self::Field,
        ];
        bets.extend(POINTS.map(Self::Win));
        bets.extend(POINTS.map(Self::Lose));
        bets.extend(HARD_TOTALS.map(Self::Hard));
        bets.extend([
            Self::Seven,
            Self::Craps,
            Self::Two,
            Self::Three,
            Self::Eleven,
            Self::Twelve,
            Self::Ce,
        ]);
        bets
    }
    pub fn label(self) -> String {
        match self {
            Self::Pass => "Pass Line".into(),
            Self::DontPass => "Don't Pass".into(),
            Self::Come => "Come".into(),
            Self::DontCome => "Don't Come".into(),
            Self::Win(n) => format!("Place to Win {n}"),
            Self::Lose(n) => format!("Place to Lose {n}"),
            Self::Hard(n) => format!("Hard {n}"),
            Self::Field => "Field".into(),
            Self::Seven => "Seven".into(),
            Self::Craps => "Craps".into(),
            Self::Two => "Crap 2".into(),
            Self::Three => "Crap 3".into(),
            Self::Twelve => "Crap 12".into(),
            Self::Eleven => "Eleven".into(),
            Self::Ce => "C · E".into(),
        }
    }
    pub fn short(self) -> String {
        match self {
            Self::Win(n) => format!("WIN {n}"),
            Self::Lose(n) => format!("LOSE {n}"),
            Self::Hard(n) => format!("HARD {n}"),
            _ => self.label().to_uppercase(),
        }
    }
    pub fn easy(self) -> bool {
        matches!(
            self,
            Self::Win(_)
                | Self::Field
                | Self::Seven
                | Self::Two
                | Self::Three
                | Self::Twelve
                | Self::Eleven
        )
    }
    pub fn multi(self) -> bool {
        matches!(
            self,
            Self::Pass
                | Self::DontPass
                | Self::Come
                | Self::DontCome
                | Self::Win(_)
                | Self::Lose(_)
                | Self::Hard(_)
        )
    }
    pub fn dark(self) -> bool {
        matches!(self, Self::DontPass | Self::DontCome)
    }
    pub fn line(self) -> bool {
        matches!(
            self,
            Self::Pass | Self::DontPass | Self::Come | Self::DontCome
        )
    }
    pub fn limit(self) -> Money {
        match self {
            Self::Win(4 | 5 | 9 | 10) | Self::Field => 250_000,
            Self::Hard(_) | Self::Seven | Self::Craps | Self::Ce => 100_000,
            Self::Two | Self::Three | Self::Twelve | Self::Eleven => 50_000,
            _ => 500_000,
        }
    }
    /// Profit ratio, not gross return. Field and C/E depend on the roll.
    pub fn ratio(self, total: u8) -> (Money, Money) {
        match self {
            Self::Win(4 | 10) => (9, 5),
            Self::Win(5 | 9) => (7, 5),
            Self::Win(_) => (7, 6),
            Self::Lose(4 | 10) => (5, 11),
            Self::Lose(5 | 9) => (5, 8),
            Self::Lose(_) => (4, 5),
            Self::Hard(4 | 10) => (7, 1),
            Self::Hard(_) => (9, 1),
            Self::Field if total == 2 || total == 12 => (2, 1),
            Self::Seven => (4, 1),
            Self::Craps => (7, 1),
            Self::Two | Self::Twelve => (30, 1),
            Self::Three | Self::Eleven => (15, 1),
            Self::Ce if total == 11 => (7, 1),
            Self::Ce => (3, 1),
            _ => (1, 1),
        }
    }
    pub fn ratio_label(self) -> String {
        match self {
            Self::Field => "1:1 · 2/12 2:1".into(),
            Self::Ce => "C 3:1 · E 7:1".into(),
            _ => {
                let (n, d) = self.ratio(0);
                format!("{n}:{d}")
            }
        }
    }
    pub fn explanation(self) -> String {
        match self {
        Self::Pass|Self::Come=>"Opening roll: 7/11 wins; 2/3/12 loses. Otherwise travel to that number. Then make your number before 7.".into(),
        Self::DontPass|Self::DontCome=>"Opening roll: 2/3 wins; 12 pushes; 7/11 loses. Otherwise travel. Then 7 wins before your number.".into(),
        Self::Win(n)=>format!("Roll {n} before 7. Other numbers leave the wager waiting. Profit pays {}.",self.ratio_label()),
        Self::Lose(n)=>format!("Roll 7 before {n}. Other numbers leave the wager waiting. Profit pays {}.",self.ratio_label()),
        Self::Hard(n)=>format!("Roll {} + {} before an easy {n} or any 7. Other rolls leave it waiting.",n/2,n/2),
        Self::Field=>"One roll. 2/12 pay double profit; 3/4/9/10/11 pay even money. 5/6/7/8 lose.".into(),
        Self::Seven=>"One roll. Any total of 7 wins at 4:1; every other total loses.".into(),
        Self::Craps=>"One roll. 2/3/12 wins at 7:1; every other total loses.".into(),
        Self::Two=>"One roll. 1 + 1 wins at 30:1.".into(),Self::Three=>"One roll. A total of 3 wins at 15:1.".into(),
        Self::Twelve=>"One roll. 6 + 6 wins at 30:1.".into(),Self::Eleven=>"One roll. A total of 11 wins at 15:1.".into(),
        Self::Ce=>"One roll. 2/3/12 pays 3:1 on the combined stake; 11 pays 7:1. Everything else loses.".into(),
    }
    }
}

/// The one rule that decides whether a stake may be admitted to the table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StakeRefusal {
    /// The bet is not one of the table's public targets.
    OffRoster,
    /// The amount is not a whole number of chips.
    OffQuantum,
}

/// The one rule that decides whether the odds riding on a contract may be admitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OddsRefusal {
    /// The odds would pass the 1x cap of the stake they ride behind.
    OverCap,
    /// The odds are not a whole number of chips.
    OffQuantum,
}

/// The table's one admission rule for a stake, shared with the ledger's own admission of the
/// table's wagers: the bet must be one of the public targets and the amount a whole number of
/// chips. The felt asks it before it takes the money, the ledger asks it before it admits the
/// wager, so neither can accept what the other refuses.
pub fn admits_stake(bet: Bet, amount: Money) -> Result<(), StakeRefusal> {
    if !Bet::all().contains(&bet) {
        return Err(StakeRefusal::OffRoster);
    }
    if amount % STAKE_QUANTUM != 0 {
        return Err(StakeRefusal::OffQuantum);
    }
    Ok(())
}

/// The table's one admission rule for the odds riding on a contract, shared with the ledger's
/// own admission of the same contract. It is written on the resulting total, because the felt
/// adds to a contract while the ledger judges the contract as it stands.
pub fn admits_odds(total: Money, stake: Money) -> Result<(), OddsRefusal> {
    if total > stake {
        return Err(OddsRefusal::OverCap);
    }
    if total < 0 || total % STAKE_QUANTUM != 0 {
        return Err(OddsRefusal::OffQuantum);
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Wager {
    pub id: u64,
    pub bet: Bet,
    pub stake: Money,
    pub odds: Money,
    pub point: Option<u8>,
}
impl Wager {
    /// The supported reference configuration caps attached odds at 1x principal.
    /// Replay loading and interactive edits must use the same cap.
    pub fn odds_limit(&self) -> Money {
        self.stake
    }
    pub fn removable(&self) -> bool {
        !(self.point.is_some() && matches!(self.bet, Bet::Pass | Bet::Come))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Book {
    balance: Money,
    wagers: Vec<Wager>,
    next_id: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoTable {
    book: Book,
    pub point: Option<u8>,
    pub dice: Option<[u8; 2]>,
    pub history: Vec<[u8; 2]>,
    pub settlements: Vec<SettlementView>,
    pub keep_winners: bool,
    pub off_next: bool,
    pub off_come_out: bool,
    pub last_net: Money,
    pub last_return: Money,
    undo: Vec<Book>,
    repeat: Vec<(Bet, Money)>,
    pub rolls: usize,
}
impl Default for DemoTable {
    fn default() -> Self {
        Self {
            book: Book {
                balance: INITIAL_BALANCE,
                wagers: Vec::new(),
                next_id: 1,
            },
            point: None,
            dice: None,
            history: Vec::new(),
            settlements: Vec::new(),
            keep_winners: false,
            off_next: false,
            off_come_out: false,
            last_net: 0,
            last_return: 0,
            undo: Vec::new(),
            repeat: Vec::new(),
            rolls: 0,
        }
    }
}
impl DemoTable {
    /// Initialize an explicitly labeled offline witness at its recorded book boundary.
    pub fn from_captured_state(
        balance: Money,
        point: Option<u8>,
        rolls: usize,
        wagers: Vec<Wager>,
    ) -> Result<Self, String> {
        let mut ids = std::collections::BTreeSet::new();
        if balance < 0
            || point.is_some_and(|p| !POINTS.contains(&p))
            || wagers.iter().any(|w| {
                !ids.insert(w.id)
                    || w.id == 0
                    || w.stake < 50
                    || w.stake > w.bet.limit()
                    || w.odds < 0
                    || if w.bet.line() {
                        !w.point.is_some_and(|p| POINTS.contains(&p))
                    } else {
                        !w.bet.multi() || w.point.is_some() || w.odds != 0
                    }
                    || matches!(w.bet, Bet::Pass | Bet::DontPass) && w.point != point
                    || w.odds > w.odds_limit()
            })
        {
            return Err("Unsupported captured held contract".into());
        }
        let next_id = wagers.iter().map(|w| w.id).max().unwrap_or(0) + 1;
        Ok(Self {
            book: Book {
                balance,
                wagers,
                next_id,
            },
            point,
            rolls,
            ..Self::default()
        })
    }
    pub(crate) fn check_owned_edits(
        &self,
        previous: &Self,
    ) -> Result<(), crate::economy::journal::ledger::DomainError> {
        use crate::craps::continuation::invalid;
        if self.book.next_id < previous.book.next_id {
            return Err(invalid("Craps identifier regressed"));
        }
        for wager in self.wagers() {
            let prior = previous.wagers().iter().any(|w| w.id == wager.id);
            if !prior && wager.id < previous.book.next_id {
                return Err(invalid("Craps retired identifier reused"));
            }
        }
        Ok(())
    }
    pub(crate) fn check_owned_layout(
        &self,
        held: &std::collections::BTreeMap<u64, crate::craps::economy::Held>,
    ) -> Result<(), crate::economy::journal::ledger::DomainError> {
        use crate::craps::continuation::invalid;
        let mut ids = std::collections::BTreeSet::new();
        let mut total = 0i64;
        for wager in &self.book.wagers {
            self.check_owned_wager(wager)?;
            if !ids.insert(wager.id) || wager.id >= self.book.next_id {
                return Err(invalid("Craps wager identifier differs"));
            }
            self.check_wager_role(wager, held)?;
            total = self.add_wager(total, wager)?;
        }
        Ok(())
    }
    fn check_wager_role(
        &self,
        wager: &Wager,
        held: &std::collections::BTreeMap<u64, crate::craps::economy::Held>,
    ) -> Result<(), crate::economy::journal::ledger::DomainError> {
        if !held.contains_key(&wager.id) {
            self.check_new_wager(wager)?;
        }
        Ok(())
    }
    fn add_wager(
        &self,
        total: i64,
        wager: &Wager,
    ) -> Result<i64, crate::economy::journal::ledger::DomainError> {
        use crate::economy::journal::ledger::DomainError;
        total
            .checked_add(wager.stake)
            .and_then(|v| v.checked_add(wager.odds))
            .ok_or(DomainError::Overflow)
    }
    /// The ledger's own admission of a wager this table holds: the identity must be the
    /// table's, and the stake must be one the table's own rule admits.
    pub fn check_owned_wager(
        &self,
        wager: &Wager,
    ) -> Result<(), crate::economy::journal::ledger::DomainError> {
        use crate::craps::continuation::invalid;
        if wager.id == 0 {
            return Err(invalid("Craps identity differs"));
        }
        match admits_stake(wager.bet, wager.stake) {
            Ok(()) => {}
            Err(StakeRefusal::OffRoster) => return Err(invalid("Craps identity differs")),
            Err(StakeRefusal::OffQuantum) => return Err(invalid("Craps stake differs")),
        }
        if wager.stake < STAKE_QUANTUM || wager.stake > wager.bet.limit() {
            return Err(invalid("Craps stake differs"));
        }
        self.check_owned_odds(wager)
    }
    fn check_owned_odds(
        &self,
        wager: &Wager,
    ) -> Result<(), crate::economy::journal::ledger::DomainError> {
        admits_odds(wager.odds, wager.stake)
            .map_err(|_| crate::craps::continuation::invalid("Craps odds differ"))
    }
    fn check_new_wager(
        &self,
        wager: &Wager,
    ) -> Result<(), crate::economy::journal::ledger::DomainError> {
        use crate::craps::continuation::invalid;
        if wager.point.is_some() || wager.odds != 0 {
            return Err(invalid(
                "unaccepted Craps contract has no established point or odds",
            ));
        }
        self.availability(wager.bet)
            .map_err(|_| invalid("Craps wager not publicly available"))
    }
    pub fn balance(&self) -> Money {
        self.book.balance
    }
    /// Rewrites the balance view (a wallet-seated table shows the economy's available CHIPS
    /// minus its own reservations).
    pub fn set_balance(&mut self, balance: Money) {
        self.book.balance = balance;
    }
    /// Whether a removable bet sits out the next roll (off for one roll, or off on come-out).
    #[must_use]
    pub fn off(&self, bet: Bet) -> bool {
        (self.off_next || (self.off_come_out && self.point.is_none()))
            && matches!(bet, Bet::Win(_) | Bet::Lose(_) | Bet::Hard(_))
    }
    pub fn wagers(&self) -> &[Wager] {
        &self.book.wagers
    }
    pub fn total(&self) -> Money {
        self.book.wagers.iter().map(|w| w.stake + w.odds).sum()
    }
    pub fn availability(&self, bet: Bet) -> Result<(), String> {
        match bet {
            Bet::Pass | Bet::DontPass if self.point.is_some() => {
                Err("Wait for the come-out roll".into())
            }
            Bet::Come | Bet::DontCome if self.point.is_none() => {
                Err("Wait until a table point is on".into())
            }
            _ => Ok(()),
        }
    }
    fn remember(&mut self) {
        if self.undo.len() == 128 {
            self.undo.remove(0);
        }
        self.undo.push(self.book.clone());
    }
    pub fn can_place(&self, bet: Bet, amount: Money) -> Result<(), String> {
        self.can_hold(bet, amount)?;
        match admits_stake(bet, amount) {
            Ok(()) => Ok(()),
            Err(StakeRefusal::OffRoster) => Err("That bet is not on this table".into()),
            Err(StakeRefusal::OffQuantum) => Err("Stakes are in whole chips of 0.50".into()),
        }
    }
    /// Whether the felt has room for `amount` on `bet` now, without asking the admission
    /// rule a new stake must pass.
    fn can_hold(&self, bet: Bet, amount: Money) -> Result<(), String> {
        self.availability(bet)?;
        if amount < STAKE_QUANTUM {
            return Err("Minimum stake is 0.50".into());
        }
        if amount > self.book.balance {
            return Err("Not enough demo credits".into());
        }
        let current: Money = self
            .book
            .wagers
            .iter()
            .filter(|w| w.bet == bet && w.point.is_none())
            .map(|w| w.stake)
            .sum();
        if current + amount > bet.limit() {
            return Err(format!("Spot limit is {}", money(bet.limit())));
        }
        Ok(())
    }
    fn place_untracked(&mut self, bet: Bet, amount: Money) -> Result<(), String> {
        self.can_place(bet, amount)?;
        self.hold(bet, amount);
        Ok(())
    }
    fn hold(&mut self, bet: Bet, amount: Money) {
        self.book.balance -= amount;
        if let Some(w) = self
            .book
            .wagers
            .iter_mut()
            .find(|w| w.bet == bet && w.point.is_none())
        {
            w.stake += amount;
        } else {
            let id = self.book.next_id;
            self.book.next_id += 1;
            self.book.wagers.push(Wager {
                id,
                bet,
                stake: amount,
                odds: 0,
                point: None,
            });
        }
    }
    pub fn place(&mut self, bet: Bet, amount: Money) -> Result<(), String> {
        let previous = self.book.clone();
        self.place_untracked(bet, amount)?;
        self.undo.push(previous);
        if self.undo.len() > 128 {
            self.undo.remove(0);
        }
        Ok(())
    }
    pub fn odds(&mut self, id: u64, amount: Money) -> Result<(), String> {
        let w = self
            .book
            .wagers
            .iter()
            .find(|w| w.id == id)
            .ok_or("No contract selected")?;
        if !w.bet.line() || w.point.is_none() {
            return Err("Odds need an established line or come contract".into());
        }
        if amount < STAKE_QUANTUM || amount > self.book.balance {
            return Err("Odds require at least 0.50 and available demo credits".into());
        }
        match admits_odds(w.odds.saturating_add(amount), w.stake) {
            Ok(()) => {}
            Err(OddsRefusal::OverCap) => {
                return Err("Odds cannot exceed their base stake (1x)".into());
            }
            Err(OddsRefusal::OffQuantum) => {
                return Err("Odds are in whole chips of 0.50".into());
            }
        }
        self.remember();
        self.book.balance -= amount;
        self.book
            .wagers
            .iter_mut()
            .find(|w| w.id == id)
            .unwrap()
            .odds += amount;
        Ok(())
    }
    pub fn remove(&mut self, id: u64) -> Result<(), String> {
        let w = self
            .book
            .wagers
            .iter()
            .find(|w| w.id == id)
            .ok_or("No wager selected")?;
        if !w.removable() {
            return Err(
                "This established Pass/Come contract must resolve; odds can be removed separately"
                    .into(),
            );
        }
        self.remember();
        let index = self.book.wagers.iter().position(|w| w.id == id).unwrap();
        let w = self.book.wagers.remove(index);
        self.book.balance += w.stake + w.odds;
        Ok(())
    }
    pub fn remove_odds(&mut self, id: u64) -> Result<(), String> {
        let w = self
            .book
            .wagers
            .iter()
            .find(|w| w.id == id)
            .ok_or("No contract selected")?;
        if w.odds == 0 {
            return Err("This contract has no odds".into());
        }
        self.remember();
        let w = self.book.wagers.iter_mut().find(|w| w.id == id).unwrap();
        self.book.balance += w.odds;
        w.odds = 0;
        Ok(())
    }
    pub fn clear(&mut self) -> Result<(), String> {
        self.clear_keeping(|_| false, |_| false)
    }
    /// Clears the layout but keeps the wagers `keep` names and the odds `keep_odds` names
    /// (a wallet-seated table keeps its accepted contracts and odds, which are locked).
    ///
    /// # Errors
    ///
    /// The layout holds no bet.
    pub fn clear_keeping(
        &mut self,
        keep: impl Fn(u64) -> bool,
        keep_odds: impl Fn(u64) -> bool,
    ) -> Result<(), String> {
        if self.book.wagers.is_empty() {
            return Err("No bets to clear".into());
        }
        self.remember();
        let mut returned = 0;
        self.book.wagers.retain_mut(|w| {
            if w.removable() && !keep(w.id) {
                returned += w.stake + w.odds;
                return false;
            }
            if !keep_odds(w.id) {
                returned += w.odds;
                w.odds = 0;
            }
            true
        });
        self.book.balance += returned;
        Ok(())
    }
    pub fn undo(&mut self) -> Result<(), String> {
        let mut restored = self
            .undo
            .pop()
            .ok_or("No betting edit to undo in this roll")?;
        // Identities only move forward: an identity a journaled roll already saw is
        // retired, so Undo restores the layout but never the allocation counter.
        restored.next_id = restored.next_id.max(self.book.next_id);
        self.book = restored;
        Ok(())
    }
    /// Ends the edit history when an admission take-down retires wager identities.
    pub(crate) fn clear_undo(&mut self) {
        self.undo.clear();
    }
    pub fn double(&mut self) -> Result<(), String> {
        let targets: Vec<_> = self
            .book
            .wagers
            .iter()
            .filter(|w| w.point.is_none())
            .map(|w| (w.bet, w.stake))
            .collect();
        if targets.is_empty() {
            return Err("No editable bets to double".into());
        }
        self.place_batch(&targets)
    }
    pub fn place_batch(&mut self, bets: &[(Bet, Money)]) -> Result<(), String> {
        if bets.is_empty() {
            return Err("No eligible spots for this number".into());
        }
        let old = self.book.clone();
        for &(bet, stake) in bets {
            if let Err(e) = self.place_untracked(bet, stake) {
                self.book = old;
                return Err(e);
            }
        }
        self.undo.push(old);
        if self.undo.len() > 128 {
            self.undo.remove(0);
        }
        Ok(())
    }
    pub fn rebet(&mut self) -> Result<(), String> {
        let repeat: Vec<_> = self
            .repeat
            .iter()
            .filter(|(bet, _)| {
                self.availability(*bet).is_ok()
                    && !self
                        .book
                        .wagers
                        .iter()
                        .any(|w| w.bet == *bet && w.point.is_none())
            })
            .copied()
            .collect();
        if repeat.is_empty() {
            return Err("No previous bets are available to repeat".into());
        }
        self.place_batch(&repeat)
    }
    pub fn roll(&mut self, dice: [u8; 2]) -> Result<(), String> {
        if dice.iter().any(|d| !(1..=6).contains(d)) {
            return Err("Each die must be 1 through 6".into());
        }
        if self.book.wagers.is_empty() {
            return Err("Place a bet before rolling".into());
        }
        let total = dice[0] + dice[1];
        let opening_point = self.point;
        self.repeat = self
            .book
            .wagers
            .iter()
            .filter(|w| w.point.is_none())
            .map(|w| (w.bet, w.stake))
            .collect();
        self.settlements.clear();
        self.last_net = 0;
        self.last_return = 0;
        let mut survivors = Vec::new();
        let mut retained = Vec::new();
        for mut w in std::mem::take(&mut self.book.wagers) {
            // Local hypothesis: optional multi-roll positions are off; locked
            // contracts remain working. Browser family/odds scope is still open.
            let kind = if self.off(w.bet) {
                ResultKind::Off
            } else {
                outcome(&w, dice)
            };
            let old_point = w.point;
            let mut net = 0;
            match kind {
                ResultKind::Win => {
                    let (n, d) = w.bet.ratio(total);
                    net = w.stake * n / d;
                    if let Some(p) = w.point {
                        let (n, d) = odds_ratio(p, w.bet.dark());
                        net += w.odds * n / d;
                    }
                    let returned = w.stake + w.odds + net;
                    self.book.balance += returned;
                    self.last_return += returned;
                    if self.keep_winners {
                        retained.push((w.bet, w.stake));
                    }
                }
                ResultKind::Loss => net = -(w.stake + w.odds),
                ResultKind::Push => {
                    self.book.balance += w.stake + w.odds;
                    self.last_return += w.stake + w.odds;
                }
                ResultKind::Travel => {
                    w.point = Some(total);
                    survivors.push(w.clone());
                }
                ResultKind::Off | ResultKind::Unresolved => survivors.push(w.clone()),
            }
            self.last_net += net;
            self.settlements.push(SettlementView {
                id: w.id,
                bet: w.bet,
                stake: w.stake,
                odds: w.odds,
                point: if kind == ResultKind::Travel {
                    Some(total)
                } else {
                    old_point
                },
                kind,
                net,
                gross_return: if matches!(kind, ResultKind::Win | ResultKind::Push) {
                    w.stake + w.odds + net
                } else {
                    0
                },
            });
        }
        self.book.wagers = survivors;
        self.point = match opening_point {
            None if POINTS.contains(&total) => Some(total),
            Some(p) if total == p || total == 7 => None,
            other => other,
        };
        // Restore only currently available winning spots. Come odds remain attached to their contracts.
        // A kept winner was admitted when it was placed, so it goes back under that standing
        // even when it predates the whole-chip rule (a captured legacy stake).
        for (bet, stake) in retained {
            if self.can_hold(bet, stake).is_ok() {
                self.hold(bet, stake);
            }
        }
        self.off_next = false;
        self.dice = Some(dice);
        self.history.push(dice);
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.rolls += 1;
        self.undo.clear();
        Ok(())
    }
    /// The layout's net if `total` rolls next, counting an even total as the easy way
    /// (`representative_dice`): a HARD bet at its own total reads as a loss.
    pub fn net_for(&self, total: u8) -> Money {
        self.net_for_dice(total, representative_dice(total, false))
    }
    /// The layout's net if `total` rolls next as a pair (`representative_dice(total, true)`),
    /// the hardway way: the HARD bet at its own total wins.
    pub fn net_for_hard(&self, total: u8) -> Money {
        self.net_for_dice(total, representative_dice(total, true))
    }
    /// The layout's net if the dice land as `dice` and the total is `total`.
    fn net_for_dice(&self, total: u8, dice: [u8; 2]) -> Money {
        self.book
            .wagers
            .iter()
            .map(|w| {
                match if self.off(w.bet) {
                    ResultKind::Off
                } else {
                    outcome(w, dice)
                } {
                    ResultKind::Win => {
                        let (n, d) = w.bet.ratio(total);
                        let mut profit = w.stake * n / d;
                        if let Some(p) = w.point {
                            let (n, d) = odds_ratio(p, w.bet.dark());
                            profit += w.odds * n / d;
                        }
                        profit
                    }
                    ResultKind::Loss => -(w.stake + w.odds),
                    _ => 0,
                }
            })
            .sum()
    }
    pub fn view(&self) -> TableView {
        TableView {
            balance: self.balance(),
            active_stake: self.total(),
            point: self.point,
            dice: self.dice,
            bets: self
                .book
                .wagers
                .iter()
                .map(|w| BetView {
                    id: w.id,
                    bet: w.bet,
                    stake: w.stake,
                    odds: w.odds,
                    point: w.point,
                    removable: w.removable(),
                })
                .collect(),
            settlements: self.settlements.clone(),
            history: self.history.clone(),
            roll_number: self.rolls,
            last_net: self.last_net,
            last_return: self.last_return,
        }
    }
}

pub fn outcome(w: &Wager, dice: [u8; 2]) -> ResultKind {
    use ResultKind::*;
    let total = dice[0] + dice[1];
    let wins = match w.bet {
        Bet::Pass | Bet::Come | Bet::DontPass | Bet::DontCome => {
            if let Some(point) = w.point {
                if total != point && total != 7 {
                    return Unresolved;
                }
                (total == 7) == w.bet.dark()
            } else if POINTS.contains(&total) {
                return Travel;
            } else if w.bet.dark() && total == 12 {
                return Push;
            } else if w.bet.dark() {
                total == 2 || total == 3
            } else {
                total == 7 || total == 11
            }
        }
        Bet::Win(n) => {
            if total != n && total != 7 {
                return Unresolved;
            }
            total == n
        }
        Bet::Lose(n) => {
            if total != n && total != 7 {
                return Unresolved;
            }
            total == 7
        }
        Bet::Hard(n) => {
            if total != n && total != 7 {
                return Unresolved;
            }
            total == n && dice[0] == dice[1]
        }
        Bet::Field => [2, 3, 4, 9, 10, 11, 12].contains(&total),
        Bet::Seven => total == 7,
        Bet::Craps => [2, 3, 12].contains(&total),
        Bet::Two => total == 2,
        Bet::Three => total == 3,
        Bet::Twelve => total == 12,
        Bet::Eleven => total == 11,
        Bet::Ce => [2, 3, 11, 12].contains(&total),
    };
    if wins {
        Win
    } else {
        Loss
    }
}
pub fn odds_ratio(point: u8, dark: bool) -> (Money, Money) {
    let (n, d) = match point {
        4 | 10 => (2, 1),
        5 | 9 => (3, 2),
        _ => (6, 5),
    };
    if dark {
        (d, n)
    } else {
        (n, d)
    }
}
pub fn representative_dice(total: u8, hard: bool) -> [u8; 2] {
    if hard && total.is_multiple_of(2) && (2..=12).contains(&total) {
        return [total / 2, total / 2];
    }
    let first = total.saturating_sub(6).max(1);
    [first, total.saturating_sub(first)]
}
pub fn money(value: Money) -> String {
    crate::presentation::money(value)
}
