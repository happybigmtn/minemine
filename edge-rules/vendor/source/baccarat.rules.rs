//! Offline reference rules. This module has no wallet, chain, or server authority.
pub mod continuation;
use crate::economy::quote::shoe::ShoeState;
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub type Money = i64;
pub use crate::presentation::CHIP_CENTS as CHIPS;
/// Decks in a fresh shoe.
pub const DECKS: u16 = 8;
/// Cards kept below the cut card, never dealt: the depth the Dragon Tiger reference's cut card
/// sits at and the Blackjack shoe cuts at. The composition the server publishes always holds
/// these cards beside the ones a coup can deal. A shoe journaled with its cut from some coup
/// keeps this value from that coup on: a different reserve is a new law, never a new value here.
pub const CUT_RESERVE: usize = 104;
/// The shoe is reshuffled before a coup's quote when fewer cards than this remain (D72). A coup
/// takes at most six cards, so no coup deals into the reserve below the cut.
pub const RESHUFFLE_BELOW: usize = CUT_RESERVE + 6;
/// Where every coup journaled before the cut card reshuffled: it dealt to within twelve cards of
/// the shoe's end.
const RESHUFFLE_BELOW_BEFORE_THE_CUT: usize = 12;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Bet {
    Player,
    Banker,
    Tie,
    PlayerPair,
    BankerPair,
    PerfectPair,
    EitherPair,
    PlayerBonus,
    BankerBonus,
    SuperSix,
}
impl Bet {
    pub const ALL: [Self; 10] = [
        Self::Player,
        Self::Banker,
        Self::Tie,
        Self::PlayerPair,
        Self::BankerPair,
        Self::PerfectPair,
        Self::EitherPair,
        Self::PlayerBonus,
        Self::BankerBonus,
        Self::SuperSix,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Player => "Player",
            Self::Banker => "Banker",
            Self::Tie => "Tie",
            Self::PlayerPair => "Player Pair",
            Self::BankerPair => "Banker Pair",
            Self::PerfectPair => "Perfect Pair",
            Self::EitherPair => "Either Pair",
            Self::PlayerBonus => "Player Bonus",
            Self::BankerBonus => "Banker Bonus",
            Self::SuperSix => "Super 6",
        }
    }
    pub fn mnemonic(self) -> &'static str {
        match self {
            Self::Player => "p",
            Self::Banker => "b",
            Self::Tie => "t",
            Self::PlayerPair => "pp",
            Self::BankerPair => "bp",
            Self::PerfectPair => "pf",
            Self::EitherPair => "ep",
            Self::PlayerBonus => "pb",
            Self::BankerBonus => "bb",
            Self::SuperSix => "s6",
        }
    }
    pub fn ratio(self) -> &'static str {
        match self {
            Self::Player => "1:1",
            Self::Banker => "0.95:1",
            Self::Tie => "8:1",
            Self::PlayerPair | Self::BankerPair => "11:1",
            Self::PerfectPair => "25:1 / 200:1",
            Self::EitherPair => "5:1",
            Self::PlayerBonus | Self::BankerBonus => "1:1 – 30:1",
            Self::SuperSix => "15:1",
        }
    }
    pub fn limits(self) -> (Money, Money) {
        match self {
            Self::Player | Self::Banker => (100, 1000000),
            Self::PerfectPair => (50, 10000),
            Self::PlayerBonus | Self::BankerBonus => (50, 50000),
            Self::SuperSix => (50, 25000),
            _ => (100, 250000),
        }
    }
    pub fn constrained(self) -> bool {
        matches!(
            self,
            Self::PerfectPair | Self::PlayerBonus | Self::BankerBonus | Self::SuperSix
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub rank: u8,
    pub suit: u8,
}
impl Card {
    pub fn value(self) -> u8 {
        if self.rank >= 10 {
            0
        } else {
            self.rank
        }
    }
    pub fn label(self) -> String {
        let rank = match self.rank {
            1 => "A".into(),
            11 => "J".into(),
            12 => "Q".into(),
            13 => "K".into(),
            n => n.to_string(),
        };
        format!("{}{}", rank, ["♠", "♥", "♦", "♣"][self.suit as usize])
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Winner {
    Player,
    Banker,
    Tie,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hand {
    pub player: Vec<Card>,
    pub banker: Vec<Card>,
    pub winner: Winner,
    pub natural: bool,
}
pub fn score(cards: &[Card]) -> u8 {
    cards.iter().map(|c| c.value()).sum::<u8>() % 10
}
pub fn banker_draw(total: u8, player_third: Option<u8>) -> bool {
    match player_third {
        None => total <= 5,
        Some(v) => match total {
            0..=2 => true,
            3 => v != 8,
            4 => matches!(v, 2..=7),
            5 => matches!(v, 4..=7),
            6 => matches!(v, 6..=7),
            _ => false,
        },
    }
}
/// The six cards the next coup can consume, fixed by the shuffle. Opaque: nothing reads the
/// coup before [`Table::deal_coup`] deals it.
#[derive(Debug)]
pub struct Coup {
    revision: u64,
    window: [Card; 6],
}
/// Deals a coup from its six-card window: Player, Banker, Player, Banker, then the third
/// cards in order. Returns the hand and the number of cards it consumed.
fn deal_window(window: [Card; 6]) -> (Hand, usize) {
    let [p1, b1, p2, b2, fifth, sixth] = window;
    let mut player = vec![p1, p2];
    let mut banker = vec![b1, b2];
    let natural = score(&player) >= 8 || score(&banker) >= 8;
    if !natural {
        let third = (score(&player) <= 5).then(|| {
            player.push(fifth);
            fifth.value()
        });
        if banker_draw(score(&banker), third) {
            banker.push(if third.is_some() { sixth } else { fifth });
        }
    }
    let used = player.len() + banker.len();
    (hand(player, banker, natural), used)
}
fn hand(player: Vec<Card>, banker: Vec<Card>, natural: bool) -> Hand {
    let winner = match score(&player).cmp(&score(&banker)) {
        std::cmp::Ordering::Greater => Winner::Player,
        std::cmp::Ordering::Less => Winner::Banker,
        std::cmp::Ordering::Equal => Winner::Tie,
    };
    Hand {
        player,
        banker,
        winner,
        natural,
    }
}
pub fn deal(cards: &mut impl Iterator<Item = Card>) -> Result<Hand, String> {
    let mut take = || cards.next().ok_or_else(|| String::from("Shoe is empty"));
    let p1 = take()?;
    let b1 = take()?;
    let p2 = take()?;
    let b2 = take()?;
    let mut player = vec![p1, p2];
    let mut banker = vec![b1, b2];
    let natural = score(&player) >= 8 || score(&banker) >= 8;
    if !natural {
        let third = if score(&player) <= 5 {
            let c = take()?;
            player.push(c);
            Some(c.value())
        } else {
            None
        };
        if banker_draw(score(&banker), third) {
            banker.push(take()?);
        }
    }
    Ok(hand(player, banker, natural))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub bet: Bet,
    pub stake: Money,
    pub gross: Money,
    pub net: Money,
    pub push: bool,
}
/// Supplied shoe configuration, independent of the number of locally dealt cards.
/// Coefficients are rational so truncation to cents matches the captured money helper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BettingPolicy {
    pub limits: BTreeMap<Bet, (Money, Money)>,
    pub coefficients: BTreeMap<Bet, (i64, i64)>,
}
impl Default for BettingPolicy {
    fn default() -> Self {
        Self {
            limits: Bet::ALL.into_iter().map(|b| (b, b.limits())).collect(),
            coefficients: Bet::ALL
                .into_iter()
                .filter(|b| b.constrained())
                .map(|b| (b, (1, 2)))
                .collect(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacementQuote {
    pub requested: Money,
    pub effective: Money,
    pub total: Money,
    pub minimum: Money,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Submission {
    pub preview: Money,
    pub submitted: Money,
    pub refund: Money,
    pub changes: Vec<(Bet, Money, Money)>,
}
#[derive(Clone, Debug)]
pub struct Table {
    pub balance: Money,
    pub stakes: BTreeMap<Bet, Money>,
    pub last_stakes: BTreeMap<Bet, Money>,
    pub last_preview: BTreeMap<Bet, Money>,
    pub history: Vec<Hand>,
    pub settlements: Vec<Settlement>,
    pub completed: Option<crate::results::CompletedMeta>,
    pub no_commission: bool,
    pub shoe_remaining: usize,
    pub cards_dealt: usize,
    pub round_number: usize,
    pub policy: BettingPolicy,
    shoe: Vec<Card>,
    /// The public unseen composition: the fresh shoe minus every card dealt face up since
    /// the shuffle. The face-down burns stay in it (ECONOMY §3.1).
    unseen: ShoeState,
    rng: StdRng,
    origin_seed: u64,
    dealt_coups: u64,
    /// The coup from which the shoe keeps the cut reserve. `None` only for a shoe restored from
    /// a continuation journaled before the cut card, until its next coup.
    cut_from: Option<u64>,
    undo: Vec<(Money, BTreeMap<Bet, Money>)>,
    submitted: bool,
}
impl Table {
    pub fn new(seed: u64) -> Self {
        let mut t = Self {
            balance: 100000,
            stakes: BTreeMap::new(),
            last_stakes: BTreeMap::new(),
            last_preview: BTreeMap::new(),
            history: vec![],
            settlements: vec![],
            completed: None,
            no_commission: false,
            shoe_remaining: 0,
            cards_dealt: 0,
            round_number: 0,
            policy: BettingPolicy::default(),
            shoe: vec![],
            unseen: ShoeState::fresh(DECKS),
            rng: StdRng::seed_from_u64(seed),
            origin_seed: seed,
            dealt_coups: 0,
            cut_from: Some(0),
            undo: vec![],
            submitted: false,
        };
        t.shuffle();
        t
    }
    pub fn shuffle(&mut self) {
        self.shoe = (0..DECKS)
            .flat_map(|_| (0..4).flat_map(|suit| (1..=13).map(move |rank| Card { rank, suit })))
            .collect();
        self.shoe.shuffle(&mut self.rng);
        self.unseen = ShoeState::fresh(DECKS);
        let first = self.shoe.remove(0);
        let burn = if first.rank >= 10 {
            10
        } else {
            first.rank as usize
        };
        self.shoe.drain(..burn);
        self.shoe_remaining = self.shoe.len();
        self.cards_dealt = 0;
        self.round_number = 0;
        self.history.clear();
    }
    pub fn active(&self) -> Money {
        self.stakes.values().sum()
    }
    fn snapshot(&mut self) {
        if self.undo.len() >= 128 {
            self.undo.remove(0);
        }
        self.undo.push((self.balance, self.stakes.clone()));
    }
    pub fn quote(&self, bet: Bet, amount: Money) -> Result<PlacementQuote, String> {
        let (minimum, maximum) = self
            .policy
            .limits
            .get(&bet)
            .copied()
            .ok_or("Bet target is unavailable in this shoe")?;
        if bet == Bet::SuperSix && !self.no_commission {
            return Err("Super 6 requires No Commission".into());
        }
        if amount <= 0 {
            return Err("Choose a positive chip amount".into());
        }
        let existing = self.stakes.get(&bet).copied().unwrap_or(0);
        if existing == 0 && self.balance < minimum {
            return Err("Insufficient demo balance".into());
        }
        if minimum <= 0 || maximum < minimum {
            return Err("Invalid supplied bet limits".into());
        }
        let mut effective = amount;
        let mut warnings = vec![];
        if let Some(cap) = self.coefficient_cap(bet)? {
            let room = cap.saturating_sub(existing);
            if room <= 0 {
                return Err("Side wager has no remaining main-wager allowance".into());
            }
            if effective > room {
                effective = room;
                warnings.push("Main-wager allowance reached".into());
            }
        }
        let room = maximum.saturating_sub(existing);
        if room <= 0 {
            return Err(format!("{} maximum is {}", bet.name(), money(maximum)));
        }
        if effective > room {
            effective = room;
            warnings.push(format!("Maximum {}", money(maximum)));
        }
        let total = existing.checked_add(effective).ok_or("Stake overflow")?;
        if total < minimum {
            warnings.push(format!("Preview only · minimum {} at Deal", money(minimum)));
        }
        if effective > self.balance {
            return Err("Insufficient demo balance".into());
        }
        Ok(PlacementQuote {
            requested: amount,
            effective,
            total,
            minimum,
            warnings,
        })
    }
    fn coefficient_amount(&self, bet: Bet) -> Result<Option<(Money, Money)>, String> {
        let Some(&(numerator, denominator)) = self.policy.coefficients.get(&bet) else {
            return Ok(None);
        };
        if numerator == 0 {
            return Ok(None);
        }
        if numerator < 0 || denominator <= 0 {
            return Err("Invalid supplied main-wager coefficient".into());
        }
        let main: Money = [Bet::Player, Bet::Banker, Bet::Tie]
            .iter()
            .map(|b| self.stakes.get(b).copied().unwrap_or(0))
            .sum();
        if main == 0 {
            return Err("Place a main wager first".into());
        }
        Ok(Some((
            main.checked_mul(numerator).ok_or("Coefficient overflow")?,
            denominator,
        )))
    }
    fn coefficient_cap(&self, bet: Bet) -> Result<Option<Money>, String> {
        self.coefficient_amount(bet)
            .map(|amount| amount.map(|(n, d)| n / d))
    }
    pub fn eligibility(&self, bet: Bet, amount: Money) -> Result<(), String> {
        self.quote(bet, amount).map(|_| ())
    }
    pub fn place(&mut self, bet: Bet, amount: Money) -> Result<(), String> {
        let quote = self.quote(bet, amount)?;
        self.snapshot();
        self.balance -= quote.effective;
        self.stakes.insert(bet, quote.total);
        Ok(())
    }
    /// Revalidate reservations before consuming cards. Minimum warnings have no
    /// replacement amount in the reference, so those targets are removed/refunded.
    pub fn submission_projection(&self) -> Result<Submission, String> {
        let mut candidate = self.clone();
        candidate.project_submission()
    }
    fn project_submission(&mut self) -> Result<Submission, String> {
        let preview = self.active();
        let mut changes = vec![];
        for bet in Bet::ALL {
            let Some(&old) = self.stakes.get(&bet) else {
                continue;
            };
            let total = self
                .policy
                .limits
                .get(&bet)
                .copied()
                .and_then(|(min, max)| {
                    if bet == Bet::SuperSix && !self.no_commission {
                        return None;
                    }
                    match self.coefficient_amount(bet) {
                        Ok(Some((n, d))) => {
                            // The source truncates the negative rejected part
                            // toward zero. Positive placement truncates instead
                            // the accepted increment: these are different.
                            if (old as i128) * (d as i128) > n as i128 {
                                let rejected =
                                    ((old as i128) * (d as i128) - n as i128) / d as i128;
                                return if rejected == 0 {
                                    None
                                } else {
                                    Some(old - rejected as i64)
                                };
                            }
                        }
                        Ok(None) => (),
                        Err(_) => return None,
                    }
                    // A negative replacement ends the captured validation pass.
                    // Do not invent a second minimum sweep after a cap reduction.
                    if old > max {
                        return Some(max.max(0));
                    }
                    (old >= min).then_some(old)
                })
                .unwrap_or(0);
            if old != total {
                changes.push((bet, old, total));
                if total == 0 {
                    self.stakes.remove(&bet);
                } else {
                    self.stakes.insert(bet, total);
                }
            }
        }
        let submitted = self.active();
        let refund = preview - submitted;
        Ok(Submission {
            preview,
            submitted,
            refund,
            changes,
        })
    }
    pub fn submit(&mut self) -> Result<Submission, String> {
        let submission = self.submission_projection()?;
        if submission.submitted == 0 {
            return Err("No valid wager · preview retained · add or clear bets".into());
        }
        self.last_preview = self.stakes.clone();
        for &(bet, _, amount) in &submission.changes {
            if amount == 0 {
                self.stakes.remove(&bet);
            } else {
                self.stakes.insert(bet, amount);
            }
        }
        self.balance += submission.refund;
        self.submitted = true;
        Ok(submission)
    }
    pub fn remove(&mut self, bet: Bet, amount: Money) -> Result<(), String> {
        let stake = self.stakes.get(&bet).copied().unwrap_or(0);
        let refund = stake.min(amount.max(0));
        if refund == 0 {
            return Ok(());
        }
        let mut candidate = self.stakes.clone();
        if stake == refund {
            candidate.remove(&bet);
        } else {
            candidate.insert(bet, stake - refund);
        }
        let mut preview = self.clone();
        preview.stakes = candidate.clone();
        if candidate.iter().any(|(b, s)| {
            preview.coefficient_cap(*b).is_err()
                || preview
                    .coefficient_cap(*b)
                    .ok()
                    .flatten()
                    .is_some_and(|cap| *s > cap)
        }) {
            return Err("Remove dependent side wagers before reducing the main wager".into());
        }
        self.snapshot();
        self.balance += refund;
        self.stakes = candidate;
        Ok(())
    }
    pub fn clear(&mut self) {
        if self.active() > 0 {
            self.snapshot();
            self.balance += self.active();
            self.stakes.clear();
        }
    }
    pub fn undo(&mut self) {
        if let Some((balance, stakes)) = self.undo.pop() {
            self.balance = balance;
            self.stakes = stakes;
        }
    }
    pub fn double(&mut self) -> Result<(), String> {
        if self.stakes.is_empty() {
            return Err("Place a chip first".into());
        }
        let book = self.stakes.clone();
        let potential: Money = book
            .iter()
            .map(|(bet, stake)| {
                let max = self.policy.limits.get(bet).map_or(0, |l| l.1);
                (*stake).min(max.saturating_sub(*stake).max(0))
            })
            .sum();
        if potential == 0 {
            return Err("All wager targets are at their maximum".into());
        }
        if potential > self.balance {
            return Err("Insufficient demo balance".into());
        }
        let mut candidate = self.clone();
        let mut added = 0;
        for (&bet, &amount) in &book {
            // Per-target failures preserve that target; accepted mains increase
            // the allowance seen by later sides. One user action, one undo.
            if let Ok(q) = candidate.quote(bet, amount) {
                candidate.stakes.insert(bet, q.total);
                added += q.effective;
            }
        }
        if candidate.stakes == self.stakes {
            return Err("No wager can be increased".into());
        }
        self.snapshot();
        self.balance -= added;
        self.stakes = candidate.stakes;
        Ok(())
    }
    pub fn repeat(&mut self) -> Result<(), String> {
        if self.last_preview.is_empty() {
            return Err("No previous wager".into());
        }
        if self.last_preview.values().sum::<Money>() > self.balance {
            return Err("Insufficient demo balance".into());
        }
        let mut candidate = self.clone();
        candidate.stakes.clear();
        for (&bet, &amount) in &self.last_preview {
            if let Ok(q) = candidate.quote(bet, amount) {
                candidate.stakes.insert(bet, q.total);
            }
        }
        if candidate.stakes.is_empty() {
            return Err("Previous wagers are unavailable".into());
        }
        self.snapshot();
        self.balance += self.active() - candidate.active();
        self.stakes = candidate.stakes;
        Ok(())
    }
    /// The public unseen composition the next coup's quote is conditioned on.
    pub fn unseen(&self) -> ShoeState {
        self.unseen
    }
    /// The composition the next coup will be dealt from: a fresh shoe when it will be
    /// reshuffled first, else the public unseen composition, which always holds the reserve
    /// below the cut too.
    pub fn next_coup_shoe(&self) -> ShoeState {
        if self.shoe.len() < RESHUFFLE_BELOW {
            ShoeState::fresh(DECKS)
        } else {
            self.unseen
        }
    }
    /// Readies the next coup before it is quoted: reshuffles a shoe with fewer than
    /// [`RESHUFFLE_BELOW`] cards, so the shoe a quote sees is the shoe the coup is dealt
    /// from and no reshuffle ever happens inside the draw (D72). A shoe restored from before
    /// the cut card keeps the cut from this coup on.
    pub fn prepare_coup(&mut self) -> Result<Coup, String> {
        self.cut_from.get_or_insert(self.dealt_coups);
        self.prepare_replayed_coup()
    }
    /// Readies the next coup under the law its shoe dealt it by: the cut reserve from
    /// `cut_from` on, and before it the old reshuffle within twelve cards of the end.
    fn prepare_replayed_coup(&mut self) -> Result<Coup, String> {
        let revision = self
            .dealt_coups
            .checked_add(1)
            .ok_or("Shoe counter overflow")?;
        if self.reshuffles_next() {
            self.shuffle();
        }
        let window = self
            .shoe
            .get(..6)
            .and_then(|cards| <[Card; 6]>::try_from(cards).ok())
            .ok_or("The shoe cannot deal a coup")?;
        Ok(Coup { window, revision })
    }
    /// Whether the next coup starts a new shoe, under the law its shoe deals it by.
    fn reshuffles_next(&self) -> bool {
        let below = match self.cut_from {
            Some(from) if from <= self.dealt_coups => RESHUFFLE_BELOW,
            _ => RESHUFFLE_BELOW_BEFORE_THE_CUT,
        };
        self.shoe.len() < below
    }
    /// Deals the readied coup; the cards it shows leave the public unseen composition.
    pub fn deal_coup(&mut self, coup: Coup) -> Hand {
        let (hand, used) = deal_window(coup.window);
        self.dealt_coups = coup.revision;
        self.shoe.drain(..used.min(self.shoe.len()));
        for card in hand.player.iter().chain(&hand.banker) {
            if let Some(unseen) = self.unseen.seen(card.rank, card.suit) {
                self.unseen = unseen;
            }
        }
        self.shoe_remaining = self.shoe.len();
        self.cards_dealt += used;
        hand
    }
    pub fn settle(&mut self, hand: Hand) {
        if !self.submitted && !self.stakes.is_empty() {
            self.last_preview = self.stakes.clone();
        }
        self.last_stakes = self.stakes.clone();
        self.submitted = false;
        self.settlements = self
            .stakes
            .iter()
            .map(|(&bet, &stake)| settlement(bet, stake, &hand, self.no_commission))
            .collect();
        self.balance += self.settlements.iter().map(|s| s.gross).sum::<Money>();
        self.stakes.clear();
        self.undo.clear();
        self.history.push(hand);
        self.round_number += 1;
        self.completed = Some(crate::results::CompletedMeta::next(
            self.completed,
            self.round_number as u64,
            self.balance,
        ));
        if self.history.len() > 120 {
            self.history.remove(0);
        }
    }
    /// The gross the book on the table returns on `hand`, as [`Table::settle`] pays it.
    pub fn gross(&self, hand: &Hand) -> Money {
        self.stakes
            .iter()
            .map(|(&bet, &stake)| settlement(bet, stake, hand, self.no_commission).gross)
            .sum()
    }
}
/// One target's settlement: the profit is truncated to cents, `⌊stake × ratio⌋`.
fn settlement(bet: Bet, stake: Money, hand: &Hand, no_commission: bool) -> Settlement {
    let (profit_ratio, push) = payout(bet, hand, no_commission);
    let profit = stake * profit_ratio.0 / profit_ratio.1;
    let gross = if profit_ratio.0 > 0 {
        stake + profit
    } else if push {
        stake
    } else {
        0
    };
    Settlement {
        bet,
        stake,
        gross,
        net: gross - stake,
        push,
    }
}
pub use crate::presentation::money;
pub fn payout(bet: Bet, h: &Hand, no_commission: bool) -> ((i64, i64), bool) {
    let player_pair = h.player[0].rank == h.player[1].rank;
    let banker_pair = h.banker[0].rank == h.banker[1].rank;
    let natural_player = score(&h.player[..2]) >= 8;
    let natural_banker = score(&h.banker[..2]) >= 8;
    let margin = (score(&h.player) as i16 - score(&h.banker) as i16).unsigned_abs();
    let tie = h.winner == Winner::Tie;
    let ratio = match bet {
        Bet::Player if h.winner == Winner::Player => (1, 1),
        Bet::Banker if h.winner == Winner::Banker => {
            if no_commission {
                if score(&h.banker) == 6 {
                    (1, 2)
                } else {
                    (1, 1)
                }
            } else {
                (95, 100)
            }
        }
        Bet::Tie if tie => (8, 1),
        Bet::PlayerPair if player_pair => (11, 1),
        Bet::BankerPair if banker_pair => (11, 1),
        Bet::EitherPair if player_pair || banker_pair => (5, 1),
        Bet::PerfectPair => {
            let count = u8::from(h.player[0] == h.player[1]) + u8::from(h.banker[0] == h.banker[1]);
            match count {
                2 => (200, 1),
                1 => (25, 1),
                _ => (0, 1),
            }
        }
        Bet::SuperSix if no_commission && h.winner == Winner::Banker && score(&h.banker) == 6 => {
            (15, 1)
        }
        Bet::PlayerBonus | Bet::BankerBonus => {
            let won = if bet == Bet::PlayerBonus {
                h.winner == Winner::Player
            } else {
                h.winner == Winner::Banker
            };
            if won && (natural_player || natural_banker) {
                (1, 1)
            } else if won {
                (
                    match margin {
                        9 => 30,
                        8 => 10,
                        7 => 6,
                        6 => 4,
                        5 => 2,
                        4 => 1,
                        _ => 0,
                    },
                    1,
                )
            } else {
                (0, 1)
            }
        }
        _ => (0, 1),
    };
    let push = tie
        && (matches!(bet, Bet::Player | Bet::Banker)
            || (matches!(bet, Bet::PlayerBonus | Bet::BankerBonus)
                && (natural_player || natural_banker)));
    (ratio, push)
}

#[cfg(test)]
mod tests {
    use super::{payout, score, Bet, Card, Hand, Table, Winner};

    fn card(rank: u8) -> Card {
        Card { rank, suit: 0 }
    }

    /// A Banker win of six over a Player two: the hand the No Commission terms are about.
    fn banker_six() -> Hand {
        Hand {
            player: vec![card(2), card(10)],
            banker: vec![card(2), card(4)],
            winner: Winner::Banker,
            natural: false,
        }
    }

    /// A below-minimum target is a preview, not a wager: at submission it is released and
    /// its stake is refunded, and the book that is played is the submitted one.
    #[test]
    fn a_below_minimum_target_is_released_and_its_stake_refunded_at_submission() {
        let mut table = Table::new(1);
        let opening = table.balance;
        // A 0.50 Player is under the 1.00 minimum: the crate keeps it as a preview.
        let quote = table
            .quote(Bet::Player, 50)
            .unwrap_or_else(|error| unreachable!("quote: {error}"));
        assert_eq!(quote.effective, 50);
        assert!(
            quote.warnings.iter().any(|w| w.starts_with("Preview only")),
            "{quote:?}"
        );
        table
            .place(Bet::Player, 50)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        assert_eq!(table.active(), 50);
        assert_eq!(table.balance, opening - 50);
        // A 1.00 Banker keeps the book valid.
        table
            .place(Bet::Banker, 100)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        let submission = table
            .submit()
            .unwrap_or_else(|error| unreachable!("submit: {error}"));
        assert_eq!(submission.changes, vec![(Bet::Player, 50, 0)]);
        assert_eq!(submission.preview, 150);
        assert_eq!(submission.submitted, 100);
        assert_eq!(submission.refund, 50);
        // The released stake cost nothing: the balance is the opening less the Banker.
        assert_eq!(table.balance, opening - 100);
        assert_eq!(table.stakes.get(&Bet::Player), None);
        assert_eq!(table.stakes.get(&Bet::Banker), Some(&100));
    }

    /// A book of nothing but a released preview is not a wager: the crate keeps the preview
    /// and refuses the submission.
    #[test]
    fn a_book_of_only_a_below_minimum_preview_is_refused_and_kept() {
        let mut table = Table::new(1);
        table
            .place(Bet::Player, 50)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        let refused = table.submit().unwrap_err();
        assert_eq!(
            refused,
            "No valid wager · preview retained · add or clear bets"
        );
        assert_eq!(table.stakes.get(&Bet::Player), Some(&50));
    }

    /// The No Commission shoe's own terms: Banker at 1:1, and at 1:2 on a winning six,
    /// with Banker Six at 15:1 on that six. The Commission shoe keeps 5% and offers no
    /// Banker Six at all.
    #[test]
    fn a_no_commission_banker_six_pays_half_and_banker_six_pays_fifteen_to_one() {
        let hand = banker_six();
        assert_eq!(score(&hand.banker), 6);
        assert_eq!(payout(Bet::Banker, &hand, true), ((1, 2), false));
        assert_eq!(payout(Bet::SuperSix, &hand, true), ((15, 1), false));
        assert_eq!(payout(Bet::Banker, &hand, false), ((95, 100), false));
        assert_eq!(payout(Bet::SuperSix, &hand, false), ((0, 1), false));
    }

    /// The money those terms pay: a No Commission Banker at 1:1 and a Banker Six at 15:1
    /// on a Banker six, where the Commission shoe pays 0.95:1 and no Banker Six.
    #[test]
    fn a_no_commission_table_settles_a_banker_six_at_its_own_terms() {
        let mut table = Table::new(1);
        table.no_commission = true;
        table
            .place(Bet::Banker, 100)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        table
            .place(Bet::SuperSix, 50)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        table.settle(banker_six());
        let banker = table
            .settlements
            .iter()
            .find(|settlement| settlement.bet == Bet::Banker)
            .unwrap_or_else(|| unreachable!("no Banker settlement"));
        assert_eq!(banker.gross, 150);
        assert_eq!(banker.net, 50);
        let six = table
            .settlements
            .iter()
            .find(|settlement| settlement.bet == Bet::SuperSix)
            .unwrap_or_else(|| unreachable!("no Banker Six settlement"));
        assert_eq!(six.gross, 800);
        assert_eq!(six.net, 750);

        // The same hand at the Commission shoe: 0.95:1, and no Banker Six to settle.
        let mut commission = Table::new(1);
        commission
            .place(Bet::Banker, 100)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        commission.settle(banker_six());
        let banker = commission
            .settlements
            .iter()
            .find(|settlement| settlement.bet == Bet::Banker)
            .unwrap_or_else(|| unreachable!("no Banker settlement"));
        assert_eq!(banker.gross, 195);
        assert_eq!(banker.net, 95);
        assert!(!commission
            .settlements
            .iter()
            .any(|s| s.bet == Bet::SuperSix));
    }

    /// Banker Six is a No Commission target: the Commission shoe refuses it, and the No
    /// Commission shoe offers it beside a main wager, up to half of it.
    #[test]
    fn a_commission_shoe_refuses_banker_six() {
        let commission = Table::new(1);
        assert_eq!(
            commission.quote(Bet::SuperSix, 50).unwrap_err(),
            "Super 6 requires No Commission"
        );

        let mut shoe = Table::new(1);
        shoe.no_commission = true;
        shoe.place(Bet::Banker, 100)
            .unwrap_or_else(|error| unreachable!("place: {error}"));
        let quote = shoe
            .quote(Bet::SuperSix, 50)
            .unwrap_or_else(|error| unreachable!("quote: {error}"));
        assert_eq!(quote.effective, 50);
        // Over the allowance: the side is clipped to half the main wager.
        let over = shoe
            .quote(Bet::SuperSix, 80)
            .unwrap_or_else(|error| unreachable!("quote: {error}"));
        assert_eq!(over.effective, 50);
        assert!(
            over.warnings.iter().any(|w| w.contains("allowance")),
            "{over:?}"
        );
    }
}
