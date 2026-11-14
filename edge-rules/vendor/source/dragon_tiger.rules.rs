pub mod continuation;

use crate::{baccarat::rules::Card, economy::quote::shoe::ShoeState};
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CHIPS: [i64; 7] = [50, 100, 200, 500, 2500, 10000, 50000];
/// The stake step and minimum per target, $0.50.
pub const STAKE_QUANTUM: i64 = 50;
/// Decks in a fresh shoe.
pub const DECKS: u16 = 8;
/// Cards kept below the cut card, never dealt: the captured reference's cut card position
/// (`games/dragon-tiger/manifest.json`). A round is dealt only while it leaves this many cards
/// in the shoe, so the composition the server publishes always holds cards no round deals.
/// [`ShoeLaw::CutCard`] names this value in journaled continuations: a different reserve is a
/// new law, never a new value here.
pub const CUT_RESERVE: usize = 104;
/// The law a shoe is dealt under. A continuation names the law its cursor was dealt under, so a
/// shoe journaled before the cut card still validates as it was dealt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShoeLaw {
    /// Dealt to its last card, then reshuffled: every shoe journaled before the cut card.
    #[default]
    ToTheEnd,
    /// The cut card [`CUT_RESERVE`] cards from the bottom: the next round starts a new shoe once
    /// a round would deal into the reserve.
    CutCard,
}
impl ShoeLaw {
    /// The law every round is dealt under now; a shoe restored under an older law changes to it
    /// at its next round.
    pub const CURRENT: Self = Self::CutCard;
    /// The cards this law keeps below the cut.
    #[must_use]
    pub const fn reserve(self) -> usize {
        match self {
            Self::ToTheEnd => 0,
            Self::CutCard => CUT_RESERVE,
        }
    }
    /// Whether a shoe holding `remaining` cards deals its next round under this law: the round's
    /// two cards must come from above the reserve.
    #[must_use]
    pub const fn deals(self, remaining: usize) -> bool {
        remaining >= self.reserve() + 2
    }
    /// The law of every continuation journaled before the cut card, which it leaves unwritten.
    #[must_use]
    pub fn is_to_the_end(&self) -> bool {
        *self == Self::ToTheEnd
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bet {
    Dragon,
    Tiger,
    Tie,
    SuitedTie,
}
impl Bet {
    pub const ALL: [Self; 4] = [Self::Dragon, Self::Tiger, Self::Tie, Self::SuitedTie];
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Dragon => "Dragon",
            Self::Tiger => "Tiger",
            Self::Tie => "Tie",
            Self::SuitedTie => "Suited Tie",
        }
    }
    #[must_use]
    pub fn mnemonic(self) -> &'static str {
        match self {
            Self::Dragon => "d",
            Self::Tiger => "t",
            Self::Tie => "ti",
            Self::SuitedTie => "st",
        }
    }
    #[must_use]
    pub fn ratio(self) -> &'static str {
        match self {
            Self::Dragon | Self::Tiger => "1:1 · half returned on ties",
            Self::Tie => "11:1",
            Self::SuitedTie => "50:1",
        }
    }
    #[must_use]
    pub fn max(self) -> i64 {
        match self {
            Self::Dragon | Self::Tiger => 500_000,
            Self::Tie => 100_000,
            Self::SuitedTie => 50000,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Dragon,
    Tiger,
    Tie,
    SuitedTie,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
    pub dragon: Card,
    pub tiger: Card,
}
impl Round {
    /// # Errors
    /// Returns an error for a card rank or suit outside the deck.
    pub fn validate(self) -> Result<(), String> {
        if [self.dragon, self.tiger]
            .iter()
            .any(|c| !(1..=13).contains(&c.rank) || c.suit >= 4)
        {
            return Err("Invalid Dragon Tiger card identity".into());
        }
        Ok(())
    }
    #[must_use]
    pub fn outcome(self) -> Outcome {
        match self.dragon.rank.cmp(&self.tiger.rank) {
            std::cmp::Ordering::Greater => Outcome::Dragon,
            std::cmp::Ordering::Less => Outcome::Tiger,
            std::cmp::Ordering::Equal if self.dragon.suit == self.tiger.suit => Outcome::SuitedTie,
            std::cmp::Ordering::Equal => Outcome::Tie,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub bet: Bet,
    pub stake: i64,
    pub gross: i64,
    pub net: i64,
    pub half_return: bool,
}
/// # Errors
/// Returns an error for invalid cards or wagers outside the target limits and quantum.
pub fn settle_book(book: &BTreeMap<Bet, i64>, round: Round) -> Result<Vec<Settlement>, String> {
    round.validate()?;
    book.iter()
        .map(|(&bet, &stake)| {
            if stake < STAKE_QUANTUM || stake > bet.max() || stake % STAKE_QUANTUM != 0 {
                return Err("Stake must fit captured limits and 50-cent chips".into());
            }
            Ok(settlement(bet, stake, round))
        })
        .collect()
}
/// The gross `book` returns on `round`, as [`settle_book`] pays it.
#[must_use]
pub fn gross(book: &BTreeMap<Bet, i64>, round: Round) -> i64 {
    book.iter()
        .map(|(&bet, &stake)| settlement(bet, stake, round).gross)
        .sum()
}
fn settlement(bet: Bet, stake: i64, round: Round) -> Settlement {
    let outcome = round.outcome();
    let half_return = matches!(bet, Bet::Dragon | Bet::Tiger)
        && matches!(outcome, Outcome::Tie | Outcome::SuitedTie);
    // Equal ranks satisfy the help's Tie definition, including equal suits.
    // Suited-Tie overlap is help-derived; its ordinary witness stays open.
    let wins = match bet {
        Bet::Dragon => outcome == Outcome::Dragon,
        Bet::Tiger => outcome == Outcome::Tiger,
        Bet::Tie => round.dragon.rank == round.tiger.rank,
        Bet::SuitedTie => outcome == Outcome::SuitedTie,
    };
    let gross = if half_return {
        stake / 2
    } else if wins {
        stake
            * match bet {
                Bet::Dragon | Bet::Tiger => 2,
                Bet::Tie => 12,
                Bet::SuitedTie => 51,
            }
    } else {
        0
    };
    Settlement {
        bet,
        stake,
        gross,
        net: gross - stake,
        half_return,
    }
}
/// The two cards the next round deals, fixed by the shuffle. Opaque: nothing reads the
/// round before [`Table::deal_round`] deals it.
#[derive(Debug)]
pub struct Deal {
    round: Round,
}
impl Deal {
    fn into_round(self) -> Round {
        self.round
    }
}
#[derive(Clone)]
struct Snapshot {
    balance: i64,
    book: BTreeMap<Bet, i64>,
}
pub struct Table {
    pub balance: i64,
    pub book: BTreeMap<Bet, i64>,
    pub last_book: BTreeMap<Bet, i64>,
    pub history: Vec<Round>,
    pub settlements: Vec<Settlement>,
    pub completed: Option<crate::results::CompletedMeta>,
    pub rounds: u64,
    pub cards_dealt: usize,
    shoe: Vec<Card>,
    /// The public unseen composition: the fresh shoe minus every card dealt since the
    /// shuffle (ECONOMY §3.1).
    unseen: ShoeState,
    rng: StdRng,
    origin_seed: u64,
    shuffle_generation: u64,
    /// The law the current shoe's cursor was dealt under: [`ShoeLaw::CURRENT`] unless the shoe
    /// was restored from an older continuation and has dealt no round since.
    law: ShoeLaw,
    /// The validated cursor at which this seed's history adopted the cut-card law.
    cut_origin: Option<continuation::CutOrigin>,
    undo: Vec<Snapshot>,
}
impl Table {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        let shoe = Self::shuffled_shoe(&mut rng);
        Self {
            balance: 100_000,
            book: BTreeMap::new(),
            last_book: BTreeMap::new(),
            history: vec![],
            settlements: vec![],
            completed: None,
            rounds: 0,
            cards_dealt: 0,
            shoe,
            unseen: ShoeState::fresh(DECKS),
            rng,
            origin_seed: seed,
            shuffle_generation: 1,
            law: ShoeLaw::CURRENT,
            cut_origin: Some(continuation::CutOrigin::new(1, 0)),
            undo: vec![],
        }
    }
    fn shuffled_shoe(rng: &mut StdRng) -> Vec<Card> {
        let mut shoe: Vec<_> = (0..DECKS)
            .flat_map(|_| (0..4).flat_map(|suit| (1..=13).map(move |rank| Card { rank, suit })))
            .collect();
        shoe.shuffle(rng);
        shoe
    }
    fn shuffle(&mut self) -> Result<(), continuation::ContinuationError> {
        let generation = self
            .shuffle_generation
            .checked_add(1)
            .ok_or(continuation::ContinuationError::Overflow)?;
        self.shoe = Self::shuffled_shoe(&mut self.rng);
        self.shuffle_generation = generation;
        self.unseen = ShoeState::fresh(DECKS);
        self.cards_dealt = 0;
        self.law = ShoeLaw::CURRENT;
        // The burn is observed but uncaptured: the shoe starts at the shuffled order, and the
        // cut card sits CUT_RESERVE cards from its bottom.
        Ok(())
    }
    #[must_use]
    pub fn active(&self) -> i64 {
        self.book.values().sum()
    }
    fn snapshot(&mut self) {
        if self.undo.len() == 128 {
            self.undo.remove(0);
        }
        self.undo.push(Snapshot {
            balance: self.balance,
            book: self.book.clone(),
        });
    }
    /// # Errors
    /// Returns an error for an invalid chip amount, insufficient balance or target limit.
    pub fn eligibility(&self, bet: Bet, amount: i64) -> Result<(), String> {
        if amount <= 0 || amount % STAKE_QUANTUM != 0 || amount > bet.max() {
            return Err("Invalid captured chip quantum or target limit".into());
        }
        let stake = self.book.get(&bet).copied().unwrap_or(0) + amount;
        if amount <= 0 || amount % STAKE_QUANTUM != 0 || stake < STAKE_QUANTUM || stake > bet.max()
        {
            return Err(format!("{} limits $0.50–{}", bet.name(), bet.max() / 100));
        }
        if amount > self.balance {
            return Err("Balance cannot cover this chip".into());
        }
        Ok(())
    }
    /// Projects native placement without reserving funds or recording an undo edit.
    ///
    /// # Errors
    /// Returns the same native placement refusal as [`Self::place`].
    pub fn preview_place(&self, bet: Bet, amount: i64) -> Result<BTreeMap<Bet, i64>, String> {
        self.eligibility(bet, amount)?;
        let mut book = self.book.clone();
        *book.entry(bet).or_default() += amount;
        Ok(book)
    }
    /// # Errors
    /// Returns an error when the additional wager fails eligibility.
    pub fn place(&mut self, bet: Bet, amount: i64) -> Result<(), String> {
        let book = self.preview_place(bet, amount)?;
        let amount =
            book.get(&bet).copied().unwrap_or(0) - self.book.get(&bet).copied().unwrap_or(0);
        self.snapshot();
        self.balance -= amount;
        self.book = book;
        Ok(())
    }
    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.balance = s.balance;
            self.book = s.book;
        }
    }
    pub fn clear(&mut self) {
        if !self.book.is_empty() {
            self.snapshot();
            self.balance += self.active();
            self.book.clear();
        }
    }
    /// # Errors
    /// Returns an error for a nonpositive amount or an amount outside the chip quantum.
    pub fn remove(&mut self, bet: Bet, amount: i64) -> Result<(), String> {
        if amount <= 0 || amount % STAKE_QUANTUM != 0 {
            return Err("Invalid chip amount".into());
        }
        let current = self.book.get(&bet).copied().unwrap_or(0);
        let removed = current.min(amount);
        if removed == 0 {
            return Ok(());
        }
        self.snapshot();
        self.balance += removed;
        if current == removed {
            self.book.remove(&bet);
        } else {
            self.book.insert(bet, current - removed);
        }
        Ok(())
    }
    fn add_book(&mut self, book: BTreeMap<Bet, i64>) -> Result<(), String> {
        if book.is_empty() {
            return Err("No wagers to repeat or double".into());
        }
        let cost: i64 = book.values().sum();
        if cost > self.balance {
            return Err("Balance cannot cover the complete book".into());
        }
        let mut next = self.book.clone();
        for (b, s) in book {
            *next.entry(b).or_default() += s;
        }
        if next.iter().any(|(b, s)| *s > (*b).max()) {
            return Err("Complete book exceeds a target limit".into());
        }
        self.snapshot();
        self.book = next;
        self.balance -= cost;
        Ok(())
    }
    /// # Errors
    /// Returns an error for an empty prior book, insufficient balance or target limit.
    pub fn repeat(&mut self) -> Result<(), String> {
        self.add_book(self.last_book.clone())
    }
    /// # Errors
    /// Returns an error for an empty book, insufficient balance or target limit.
    pub fn double(&mut self) -> Result<(), String> {
        self.add_book(self.book.clone())
    }
    /// The public unseen composition the next round's quote is conditioned on.
    #[must_use]
    pub fn unseen(&self) -> ShoeState {
        self.unseen
    }
    /// Whether the cut card is out: the next round would deal into the reserve, so it starts a
    /// new shoe.
    #[must_use]
    pub fn cut_reached(&self) -> bool {
        !ShoeLaw::CURRENT.deals(self.shoe.len())
    }
    /// The composition the next round will be dealt from: a fresh shoe once the cut card is out,
    /// else the public unseen composition, which always holds the reserve too.
    #[must_use]
    pub fn next_coup_shoe(&self) -> ShoeState {
        if self.cut_reached() {
            ShoeState::fresh(DECKS)
        } else {
            self.unseen
        }
    }
    /// Readies the next round before it is quoted: a shoe whose cut card is out is reshuffled
    /// here, so the shoe a quote sees is the shoe the round is dealt from and no reshuffle ever
    /// happens inside the draw.
    ///
    /// # Errors
    /// Returns an error if the shuffle generation overflows or no round can be dealt.
    pub fn prepare_round(&mut self) -> Result<Deal, String> {
        let cut_origin = self.cut_origin.unwrap_or_else(|| {
            continuation::CutOrigin::new(self.shuffle_generation, self.cards_dealt)
        });
        if self.cut_reached() {
            self.shuffle().map_err(|error| error.to_string())?;
        }
        // The origin is the pre-shuffle legacy cursor, even when the cut forces a new shoe.
        self.cut_origin = Some(cut_origin);
        self.law = ShoeLaw::CURRENT;
        match self.shoe.as_slice() {
            [.., tiger, dragon] => Ok(Deal {
                round: Round {
                    dragon: *dragon,
                    tiger: *tiger,
                },
            }),
            _ => Err("The shoe cannot deal a round".into()),
        }
    }
    /// Deals the readied round; its two cards leave the public unseen composition.
    pub fn deal_round(&mut self, deal: Deal) -> Round {
        let round = deal.into_round();
        self.shoe.truncate(self.shoe.len().saturating_sub(2));
        for card in [round.dragon, round.tiger] {
            if let Some(unseen) = self.unseen.seen(card.rank, card.suit) {
                self.unseen = unseen;
            }
        }
        self.cards_dealt += 2;
        round
    }
    /// # Errors
    /// Returns an error if the round or current wagers fail settlement validation.
    pub fn settle(&mut self, round: Round) -> Result<(), String> {
        let settlements = settle_book(&self.book, round)?;
        self.balance += settlements.iter().map(|s| s.gross).sum::<i64>();
        self.last_book = self.book.clone();
        self.book.clear();
        self.undo.clear();
        self.settlements = settlements;
        self.history.push(round);
        self.rounds += 1;
        self.completed = Some(crate::results::CompletedMeta::next(
            self.completed,
            self.rounds,
            self.balance,
        ));
        Ok(())
    }
}
