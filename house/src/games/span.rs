//! Blackjack, the Adit's Span (`docs/design/CASINO-GAMES.md`, entry 9; `docs/build/par/span.md`):
//! a round of many steps on the EDGE engine's rules (`mine_edge_rules::blackjack`; CASINO-GRILL
//! G3): eight decks, the dealer stands on all 17s, a natural pays 3 to 2, double on any two cards
//! including after a split, split to four hands, split aces take one card each, the dealer peeks
//! under an ace or a ten, insurance pays 2 to 1 on half the stake.
//!
//! - **The book** is one bet, [`MAIN`]. Its worst case is reserved at acceptance: the stake may
//!   grow to 8.5 times (four hands doubled, and insurance), and it may win 8 times.
//! - **Every card is drawn at the step that shows it, from a fresh shoe** (G19, Revision 3): the
//!   positions of the 416 already shown are taken out, and nothing not yet shown is in the round's
//!   state. The opening step deals the player's first card, the up card and the player's second.
//!   The dealer's hidden card is never drawn before it is shown. Under an ace (after the insurance
//!   choice) or a ten, the **peek** is its own draw: a card position uniform among those not
//!   shown; if it is one that makes the dealer a natural, that is the hidden card, shown at once;
//!   otherwise nothing of it is kept, and the round records only that the dealer has no natural
//!   ([`CLEAR`]). From then on every card is drawn conditional on that: a card that could have made
//!   the natural is weighted `n − t`, any other `n − t − 1` (`n` cards not shown, `t` of them able
//!   to make it), which is the law of a shoe holding one unknown card that cannot; and the hidden
//!   card, when the dealer plays, is uniform among the cards not shown that cannot make it.
//! - **Choices**: [`HIT`], [`STAND`], [`DOUBLE`] (two cards, any hand: the hand's stake again), and
//!   [`SPLIT`] (two cards of one value, fewer than four hands: the stake again for the new hand),
//!   at the hand on its turn; [`INSURE`] (half the stake) or [`DECLINE`] under an ace. Thirty
//!   seconds a choice, then the hand stands and insurance is declined (G31).
//! - **C, exactly** (G16, G17 and Revision 3's "Blackjack's C"): one MINE staked earns
//!   [`COST_NUM`]` / `[`COST_DEN`], the exact expected cost per unit staked under the declared basic
//!   strategy (`chain/span-solver`), credited on the stake at acceptance and on every double and
//!   split's stake at the step that deals it; so a round played by basic strategy earns, in
//!   expectation, exactly what the house expects to win from it. The figure has a 165-bit
//!   denominator, so it is credited by exact wide arithmetic ([`cost_parts`]), not as a `Frac`.
//!   Insurance earns its own exact cost given the shoe at the offer, `(n − 3t) / n` of its stake
//!   (`n` = 413 cards not shown, `t` tens among them), credited at the step that peeks.
//! - **A choice that adds stake and ends the players' play** (a last double or split, or insurance
//!   followed by the peek finding a natural or ending the round) leaves the round open for one
//!   more step, [`DEALER`], so that its C is credited: the timeout rule makes it at once
//!   ([`Game::wait_ms`]), and the dealer's cards are drawn there, from that step's seed.

use crate::draw::{card_at, Draws};
use crate::games::{Bet, SPAN};
use crate::round::SCALE;
use crate::rules::{Charge, Entry, Game, Step, Timeout, Worst};
use mine_edge_rules::blackjack::{self as bj, HandView, Play};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The main bet: the only bet of a book.
pub const MAIN: u64 = 0;

/// A choice: take a card.
pub const HIT: u8 = 1;
/// A choice: take no more.
pub const STAND: u8 = 2;
/// A choice: double the hand's stake, take one card and stand.
pub const DOUBLE: u8 = 3;
/// A choice: split the pair; the new hand takes the stake again.
pub const SPLIT: u8 = 4;
/// A choice under an ace: insure for half the stake.
pub const INSURE: u8 = 5;
/// A choice under an ace: no insurance.
pub const DECLINE: u8 = 6;
/// The step after a choice that added stake and ended the players' play: the dealer plays. The
/// timeout rule makes it at once.
pub const DEALER: u8 = 7;
/// An event, not a choice: the dealer peeked and has no natural.
pub const CLEAR: u8 = 8;
/// The last byte of a settled round's outcome.
pub const END: u8 = 0xFF;
/// A card event: `CARD | position >> 8`, then `position & 0xFF`.
pub const CARD: u8 = 0x80;

/// Cards in the shoe.
pub const SHOE: u16 = 52 * bj::DECKS;

/// How long a choice waits (G31).
pub const DECISION_MS: u64 = 30_000;

/// C per unit staked on the main bet, exactly: the numerator (the solver's `cost.num`,
/// `docs/build/par/span-solver.json`).
pub const COST_NUM: &str = "100434720809535673480804234420345364348536957633";
/// The denominator.
pub const COST_DEN: &str = "26291642885256793933271676578718254048786872137825";
/// The expected net of one unit staked under the declared basic strategy, insurance declined.
pub const NET_NUM: &str = "-100434720809535673480804234420345364348536957633";
/// Its denominator.
pub const NET_DEN: &str = "23223096779137014173037683050061666913138787090125";
/// The expected total staked per unit of the main bet (doubles and splits included).
pub const STAKED: (u128, u128) = (35601746632616089, 31446601156262565);

/// [`COST_NUM`] and [`COST_DEN`] as 64-bit limbs, least significant first.
const NUM: Wide = [0xcd9e4d7092f12ac1, 0x5855a8efbe6c6a85, 0x1197a60d, 0, 0, 0];
const DEN: Wide = [
    0x265f11d2acd9f861,
    0xa4103b8e90546012,
    0x11fd4e0aa5,
    0,
    0,
    0,
];

/// The nearest fraction to C with a 64-bit denominator, within 1.1 × 10^-38: what the catalogue
/// shows. Every credit uses the exact figure.
pub const COST_SHOWN: Frac = Frac {
    num: 16948257161066653,
    den: 4436688041890327707,
};

type Wide = [u64; 6];

fn mul(a: u128, b: &Wide) -> Option<Wide> {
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

fn divrem(x: &Wide, d: &Wide) -> (Wide, Wide) {
    let mut q = [0u64; 6];
    let mut r = [0u64; 6];
    for bit in (0..384).rev() {
        // r = r << 1 | bit of x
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

/// The exact C of `amount` staked on the main bet: whole units and the rest in 10^-18 of a unit,
/// both rounded down, as `round::cost_of` gives every other game's.
pub fn cost_parts(amount: u128) -> Option<(u128, u128)> {
    let (q, r) = divrem(&mul(amount, &NUM)?, &DEN);
    if q[2..].iter().any(|l| *l != 0) {
        return None;
    }
    let whole = u128::from(q[0]) | (u128::from(q[1]) << 64);
    let (f, _) = divrem(&mul(SCALE, &r)?, &DEN);
    let frac = u128::from(f[0]) | (u128::from(f[1]) << 64);
    Some((whole, frac))
}

/// The charges that credit exactly [`cost_parts`] of `amount`: its whole units at one per unit,
/// and its rest at 10^-18 per unit.
pub fn main_charges(amount: u128) -> Option<Vec<Charge>> {
    let (whole, frac) = cost_parts(amount)?;
    Some(vec![
        Charge {
            amount: whole,
            edge: Frac { num: 1, den: 1 },
        },
        Charge {
            amount: frac,
            edge: Frac { num: 1, den: SCALE },
        },
    ])
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Insurance's exact C per unit at an offer with `n` cards not shown, `t` of them tens:
/// `1 − 3t/n`, in lowest terms.
pub fn insurance_cost(t: u128, n: u128) -> Frac {
    let num = n.saturating_sub(3 * t);
    let g = gcd(num, n).max(1);
    Frac {
        num: num / g,
        den: n / g,
    }
}

/// A card's value at a shoe position.
pub fn value_at(pos: u16) -> u8 {
    bj::value(card_at(pos).rank)
}

/// A hand at the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hand {
    /// Its cards, as shoe positions.
    pub cards: Vec<u16>,
    /// Whether it doubled.
    pub doubled: bool,
    /// Whether it was made by a split.
    pub from_split: bool,
    /// Whether it takes no more cards.
    pub stood: bool,
}

impl Hand {
    /// Its cards' values.
    pub fn values(&self) -> Vec<u8> {
        self.cards.iter().map(|p| value_at(*p)).collect()
    }

    /// Its total and whether an ace counts eleven.
    pub fn score(&self) -> (u8, bool) {
        bj::score(&self.values())
    }

    /// Its stake.
    pub fn stake(&self, unit: u128) -> u128 {
        if self.doubled {
            unit * 2
        } else {
            unit
        }
    }

    /// Whether it is a natural.
    pub fn natural(&self) -> bool {
        bj::natural(&self.values(), self.from_split)
    }
}

/// Where a round stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The first three cards are being dealt.
    Deal,
    /// Under an ace: insure or not.
    Insurance,
    /// The dealer peeks.
    Peek,
    /// A hand's choice.
    Player,
    /// The step that lets a last added stake's C be credited: the dealer plays next.
    DealerNext,
    /// The dealer plays.
    Dealer,
    /// Everything is decided.
    Over,
}

/// A round replayed from its book and what it has shown.
#[derive(Clone, Debug)]
pub struct Table {
    /// The main bet's stake.
    pub unit: u128,
    /// What the round has shown: its events, in order.
    pub events: Vec<u8>,
    /// The hands, in the order they are played.
    pub hands: Vec<Hand>,
    /// The dealer's cards: the up card, then the hidden card and the draws once shown.
    pub dealer: Vec<u16>,
    /// Whether insurance was taken.
    pub insured: bool,
    /// Whether the dealer peeked and has no natural.
    pub clear: bool,
    /// Where the round stands.
    pub phase: Phase,
    /// The hand on its turn.
    pub turn: usize,
    /// The choice whose cards are still to come, and how many.
    pending: Option<(u8, usize)>,
    /// Whether the last choice added stake.
    pub raised: bool,
    /// How many cards were not shown, and how many of them tens, when insurance was offered.
    pub offer: Option<(u128, u128)>,
}

impl Table {
    /// A round of this book, before its first card. Only a book of one main bet, of a stake
    /// that halves exactly.
    pub fn new(bets: &[Bet]) -> Option<Table> {
        let [b] = bets else {
            return None;
        };
        if b.kind != MAIN || b.amount == 0 || b.amount % 2 != 0 {
            return None;
        }
        Some(Table {
            unit: b.amount,
            events: Vec::new(),
            hands: vec![Hand {
                cards: Vec::new(),
                doubled: false,
                from_split: false,
                stood: false,
            }],
            dealer: Vec::new(),
            insured: false,
            clear: false,
            phase: Phase::Deal,
            turn: 0,
            pending: None,
            raised: false,
            offer: None,
        })
    }

    /// Every position shown.
    pub fn seen(&self) -> Vec<u16> {
        self.hands
            .iter()
            .flat_map(|h| h.cards.iter().copied())
            .chain(self.dealer.iter().copied())
            .collect()
    }

    /// The up card's value.
    pub fn up(&self) -> Option<u8> {
        self.dealer.first().map(|p| value_at(*p))
    }

    /// The value the hidden card cannot have once the dealer peeked clear.
    pub fn barred(&self) -> Option<u8> {
        if self.clear {
            self.up().and_then(bj::natural_hole)
        } else {
            None
        }
    }

    /// Whether the dealer has a natural.
    pub fn dealer_natural(&self) -> bool {
        bj::natural(&self.dealer_values(), false)
    }

    /// The dealer's values.
    pub fn dealer_values(&self) -> Vec<u8> {
        self.dealer.iter().map(|p| value_at(*p)).collect()
    }

    /// Whether some hand can still win or push against the dealer's draws.
    fn live(&self) -> bool {
        self.hands.iter().any(|h| h.score().0 <= 21 && !h.natural())
    }

    /// Whether the dealer has finished: its hidden card shown, and no draw due.
    fn dealer_done(&self) -> bool {
        self.dealer.len() >= 2 && !(self.live() && bj::dealer_draws(&self.dealer_values()))
    }

    /// What the table waits for next.
    pub fn wants(&self) -> Want {
        match self.phase {
            Phase::Deal => Want::Card(Kind::Open),
            Phase::Insurance => Want::Choice,
            Phase::Peek => Want::Peek,
            Phase::Player => match self.pending {
                Some(_) => Want::Card(if self.clear { Kind::Barred } else { Kind::Open }),
                None => Want::Choice,
            },
            Phase::DealerNext => Want::Choice,
            Phase::Dealer => {
                if self.dealer.len() == 1 && self.clear {
                    Want::Card(Kind::Hole)
                } else {
                    Want::Card(Kind::Open)
                }
            }
            Phase::Over => Want::End,
        }
    }

    /// Whether a choice is allowed now, and what it adds to the stake.
    pub fn allows(&self, choice: u8) -> Result<u128, &'static str> {
        let no = Err("house/not-now");
        match (self.phase, choice) {
            (Phase::Insurance, INSURE) => Ok(self.unit / 2),
            (Phase::Insurance, DECLINE) => Ok(0),
            (Phase::DealerNext, DEALER) => Ok(0),
            (Phase::Player, c) if self.pending.is_none() => {
                let h = self.hands.get(self.turn).ok_or("house/not-now")?;
                if h.stood {
                    return no;
                }
                let two = h.cards.len() == 2;
                let v = h.values();
                match c {
                    HIT | STAND => Ok(0),
                    DOUBLE if two => Ok(self.unit),
                    SPLIT if two && v[0] == v[1] && self.hands.len() < bj::MOST_HANDS => {
                        Ok(self.unit)
                    }
                    _ => no,
                }
            }
            _ => no,
        }
    }

    /// The choices allowed now.
    pub fn choices(&self) -> Vec<u8> {
        [HIT, STAND, DOUBLE, SPLIT, INSURE, DECLINE, DEALER]
            .into_iter()
            .filter(|c| self.allows(*c).is_ok())
            .collect()
    }

    fn next_turn(&mut self) {
        match self.hands.iter().position(|h| !h.stood) {
            Some(i) => {
                self.turn = i;
                self.phase = Phase::Player;
            }
            None => {
                self.phase = if self.raised {
                    Phase::DealerNext
                } else {
                    Phase::Dealer
                };
                self.enter_dealer();
            }
        }
    }

    fn enter_dealer(&mut self) {
        if self.phase == Phase::Dealer && self.dealer_done() {
            self.phase = Phase::Over;
        }
    }

    fn after_deal(&mut self) {
        let h = &mut self.hands[0];
        let natural = h.natural();
        if natural {
            h.stood = true;
        }
        match self.up() {
            Some(1) => {
                let seen = self.seen().len() as u128;
                let n = u128::from(SHOE) - seen;
                let t = self.unseen_of(|v| v == 10);
                self.offer = Some((n, t));
                self.phase = Phase::Insurance;
            }
            Some(10) => self.phase = Phase::Peek,
            _ => self.next_turn(),
        }
    }

    /// How many cards not shown have a value the test accepts.
    fn unseen_of(&self, test: impl Fn(u8) -> bool) -> u128 {
        let seen = self.seen();
        (0..SHOE)
            .filter(|p| !seen.contains(p) && test(value_at(*p)))
            .count() as u128
    }

    fn card(&mut self, pos: u16) -> Option<()> {
        if pos >= SHOE || self.seen().contains(&pos) {
            return None;
        }
        match self.phase {
            Phase::Deal => {
                match self.seen().len() {
                    0 | 2 => self.hands[0].cards.push(pos),
                    _ => self.dealer.push(pos),
                }
                if self.seen().len() == 3 {
                    self.after_deal();
                }
            }
            Phase::Peek => {
                // The peek shows the hidden card only when it makes the natural.
                let up = self.up()?;
                if Some(value_at(pos)) != bj::natural_hole(up) {
                    return None;
                }
                self.dealer.push(pos);
                for h in &mut self.hands {
                    h.stood = true;
                }
                self.phase = if self.raised {
                    Phase::DealerNext
                } else {
                    Phase::Dealer
                };
                self.enter_dealer();
            }
            Phase::Player => {
                let (choice, left) = self.pending?;
                let i = self.turn;
                match choice {
                    HIT | DOUBLE => {
                        let h = &mut self.hands[i];
                        h.cards.push(pos);
                        if choice == DOUBLE || h.score().0 >= 21 {
                            h.stood = true;
                        }
                    }
                    SPLIT => {
                        // The split hand's card first, then the new hand's.
                        let target = if left == 2 { i } else { i + 1 };
                        let h = &mut self.hands[target];
                        h.cards.push(pos);
                        let ace = value_at(h.cards[0]) == 1;
                        h.stood = ace || h.score().0 == 21;
                    }
                    _ => return None,
                }
                self.pending = if left > 1 {
                    Some((choice, left - 1))
                } else {
                    None
                };
                if self.pending.is_none() {
                    self.next_turn();
                }
            }
            Phase::Dealer => {
                if self.dealer.len() == 1 {
                    if let Some(b) = self.barred() {
                        if value_at(pos) == b {
                            return None;
                        }
                    }
                } else if self.dealer_done() {
                    return None;
                }
                self.dealer.push(pos);
                self.enter_dealer();
            }
            _ => return None,
        }
        Some(())
    }

    fn choose(&mut self, choice: u8) -> Option<()> {
        self.allows(choice).ok()?;
        match choice {
            INSURE | DECLINE => {
                self.insured = choice == INSURE;
                self.raised = self.insured;
                self.phase = Phase::Peek;
            }
            DEALER => {
                self.raised = false;
                self.phase = Phase::Dealer;
                self.enter_dealer();
            }
            STAND => {
                self.raised = false;
                self.hands[self.turn].stood = true;
                self.next_turn();
            }
            HIT => {
                self.raised = false;
                self.pending = Some((HIT, 1));
            }
            DOUBLE => {
                self.raised = true;
                self.hands[self.turn].doubled = true;
                self.pending = Some((DOUBLE, 1));
            }
            SPLIT => {
                self.raised = true;
                let i = self.turn;
                let card = self.hands[i].cards.pop()?;
                self.hands[i].from_split = true;
                self.hands.insert(
                    i + 1,
                    Hand {
                        cards: vec![card],
                        doubled: false,
                        from_split: true,
                        stood: false,
                    },
                );
                self.pending = Some((SPLIT, 2));
            }
            _ => return None,
        }
        Some(())
    }

    fn clear_peek(&mut self) -> Option<()> {
        if self.phase != Phase::Peek {
            return None;
        }
        self.clear = true;
        self.next_turn();
        Some(())
    }

    /// One event applied, checked by the rules. `None` if the round could not have shown it.
    pub fn apply_event(&mut self, event: &[u8]) -> Option<()> {
        match *event {
            [c, lo] if c & CARD != 0 => {
                let pos = (u16::from(c & 0x7F) << 8) | u16::from(lo);
                self.card(pos)?;
            }
            [CLEAR] => self.clear_peek()?,
            [c] if c < CARD && c != CLEAR => self.choose(c)?,
            _ => return None,
        }
        self.events.extend_from_slice(event);
        Some(())
    }

    /// What the round returns, its stake included: once everything is decided.
    pub fn returns(&self) -> Option<u128> {
        if self.phase != Phase::Over {
            return None;
        }
        let dealer = self.dealer_values();
        let mut back = 0u128;
        for h in &self.hands {
            let r = bj::hand_return(h.stake(self.unit), &h.values(), h.from_split, &dealer)?;
            back = back.checked_add(r)?;
        }
        if self.insured {
            back = back.checked_add(bj::insurance_return(self.unit / 2, self.dealer_natural())?)?;
        }
        Some(back)
    }

    /// Each hand's return, the stake included, once everything is decided.
    pub fn hand_returns(&self) -> Option<Vec<u128>> {
        if self.phase != Phase::Over {
            return None;
        }
        let dealer = self.dealer_values();
        self.hands
            .iter()
            .map(|h| bj::hand_return(h.stake(self.unit), &h.values(), h.from_split, &dealer))
            .collect()
    }

    /// The stake the round holds now.
    pub fn staked(&self) -> u128 {
        let hands: u128 = self.hands.iter().map(|h| h.stake(self.unit)).sum();
        hands + if self.insured { self.unit / 2 } else { 0 }
    }
}

/// What the table waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// A card, of this kind.
    Card(Kind),
    /// The peek.
    Peek,
    /// The player's choice (or the timeout rule's).
    Choice,
    /// Nothing: the round settles.
    End,
}

/// How a card is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Uniform among the positions not shown.
    Open,
    /// The law of a shoe holding one unknown card that cannot make the dealer's natural.
    Barred,
    /// The dealer's hidden card: uniform among positions not shown that cannot make the natural.
    Hole,
}

/// The events of a round: one byte for a choice or [`CLEAR`], two for a card.
pub fn events(shown: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < shown.len() {
        let n = if shown[i] & CARD != 0 { 2 } else { 1 };
        out.push(shown.get(i..i + n)?);
        i += n;
    }
    Some(out)
}

/// The table a book and what it has shown come to, every event checked by the rules.
pub fn replay(bets: &[Bet], shown: &[u8]) -> Option<Table> {
    let mut t = Table::new(bets)?;
    for e in events(shown)? {
        t.apply_event(e)?;
    }
    Some(t)
}

fn card_event(pos: u16) -> [u8; 2] {
    [CARD | (pos >> 8) as u8, (pos & 0xFF) as u8]
}

/// The positions not shown, in order, with their values.
fn unseen(t: &Table) -> Vec<(u16, u8)> {
    let seen = t.seen();
    (0..SHOE)
        .filter(|p| !seen.contains(p))
        .map(|p| (p, value_at(p)))
        .collect()
}

/// The weight of each position not shown in the law of a shoe holding one unknown card that
/// cannot have value `b`: a card of value `b` weighs `n − t`, any other `n − t − 1`, of a total
/// `(n − t)(n − 1)` (`n` positions, `t` of value `b`). It is the chance of the card when the
/// unknown one is uniform among those that are not `b`, times that total.
pub fn barred_weights(left: &[(u16, u8)], b: u8) -> Option<(Vec<u128>, u128)> {
    let n = left.len() as u128;
    let t = left.iter().filter(|(_, v)| *v == b).count() as u128;
    let w: Vec<u128> = left
        .iter()
        .map(|(_, v)| if *v == b { n - t } else { n - t - 1 })
        .collect();
    Some((w, (n - t).checked_mul(n.checked_sub(1)?)?))
}

/// The position a draw `r` below the total of [`barred_weights`] picks.
pub fn pick_barred(left: &[(u16, u8)], b: u8, mut r: u128) -> Option<u16> {
    let (w, _) = barred_weights(left, b)?;
    for ((p, _), w) in left.iter().zip(w) {
        if r < w {
            return Some(*p);
        }
        r -= w;
    }
    None
}

/// The positions not shown, in order, with their values: what every draw picks among.
pub fn left_of(t: &Table) -> Vec<(u16, u8)> {
    unseen(t)
}

/// Draws whatever the table waits for that is not a choice: cards, the peek. Stops at a choice or
/// the end.
fn run(t: &mut Table, draws: &mut Draws) -> Option<()> {
    loop {
        match t.wants() {
            Want::Choice | Want::End => return Some(()),
            Want::Peek => {
                let left = unseen(t);
                let x = draws.int(left.len() as u128) as usize;
                let (pos, v) = left[x];
                if Some(v) == t.up().and_then(bj::natural_hole) {
                    t.apply_event(&card_event(pos))?;
                } else {
                    // Not the natural: nothing of the drawn card is kept.
                    t.apply_event(&[CLEAR])?;
                }
            }
            Want::Card(kind) => {
                let left = unseen(t);
                let n = left.len() as u128;
                let pos = match (kind, t.barred()) {
                    (Kind::Open, _) | (_, None) => left[draws.int(n) as usize].0,
                    (Kind::Hole, Some(b)) => {
                        let ok: Vec<u16> = left
                            .iter()
                            .filter(|(_, v)| *v != b)
                            .map(|(p, _)| *p)
                            .collect();
                        ok[draws.int(ok.len() as u128) as usize]
                    }
                    (Kind::Barred, Some(b)) => {
                        let (_, total) = barred_weights(&left, b)?;
                        pick_barred(&left, b, draws.int(total))?
                    }
                };
                t.apply_event(&card_event(pos))?;
            }
        }
    }
}

fn step_of(t: Table, charges: Vec<Charge>) -> Option<Step> {
    if t.phase == Phase::Over {
        // A step that credits C never ends the round (the rules route it through DEALER).
        if !charges.is_empty() {
            return None;
        }
        let returns = vec![t.returns()?];
        let mut outcome = t.events;
        outcome.push(END);
        return Some(Step::Done { outcome, returns });
    }
    Some(Step::Open {
        shown: t.events,
        charges,
    })
}

/// The game.
pub struct Span;

impl Game for Span {
    fn id(&self) -> GameId {
        SPAN
    }

    fn name(&self) -> &'static str {
        "blackjack"
    }

    fn catalogue(&self) -> Vec<Entry> {
        vec![Entry {
            kind: MAIN,
            label: "Span: wins 1 to 1, a natural 3 to 2; doubles and splits to eight stakes".into(),
            mnemonic: "main".into(),
            wager: "span.main.basic_strategy_exact",
            pays: 8,
            ratio: None,
            half_on_tie: false,
            edge: COST_SHOWN,
            removable: false,
        }]
    }

    /// Four hands doubled and insurance: the stake to 8.5 times; four doubled hands won: 8 times.
    fn worst(&self, bets: &[Bet]) -> Option<Worst> {
        let t = Table::new(bets)?;
        Some(Worst {
            most_stake: t.unit.checked_mul(17)? / 2,
            max_profit: t.unit.checked_mul(8)?,
        })
    }

    /// The main bet's exact C on its stake.
    fn charges(&self, bets: &[Bet]) -> Vec<Charge> {
        Table::new(bets)
            .and_then(|t| main_charges(t.unit))
            .unwrap_or_default()
    }

    /// The player's first card, the up card, the player's second; then the peek under a ten, or
    /// a natural settled at once under 2 to 9.
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let mut t = Table::new(bets)?;
        run(&mut t, draws)?;
        step_of(t, Vec::new())
    }

    fn raise(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
    ) -> Result<u128, &'static str> {
        replay(bets, shown).ok_or("house/not-now")?.allows(choice)
    }

    fn act(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
        draws: &mut Draws,
    ) -> Option<Step> {
        let mut t = replay(bets, shown)?;
        let mut charges = match choice {
            DOUBLE | SPLIT => main_charges(t.unit)?,
            _ => Vec::new(),
        };
        if choice == INSURE {
            let (n, tens) = t.offer?;
            charges.push(Charge {
                amount: t.unit / 2,
                edge: insurance_cost(tens, n),
            });
        }
        t.apply_event(&[choice])?;
        run(&mut t, draws)?;
        step_of(t, charges)
    }

    fn decision_ms(&self) -> u64 {
        DECISION_MS
    }

    /// The step that lets the C of a last added stake be credited waits a millisecond: the
    /// dealer plays in the next block.
    fn wait_ms(&self, bets: &[Bet], shown: &[u8]) -> u64 {
        match replay(bets, shown) {
            Some(t) if t.phase == Phase::DealerNext => 1,
            _ => DECISION_MS,
        }
    }

    /// Thirty seconds, then the hand stands and insurance is declined; the dealer's step at once.
    fn timeout(&self, bets: &[Bet], shown: &[u8]) -> Timeout {
        match replay(bets, shown).map(|t| t.phase) {
            Some(Phase::Insurance) => Timeout::Choose(DECLINE),
            Some(Phase::Player) => Timeout::Choose(STAND),
            Some(Phase::DealerNext) => Timeout::Choose(DEALER),
            _ => Timeout::Wait,
        }
    }

    /// A settled round's outcome is its events then [`END`]: the book replayed on them.
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (last, shown) = outcome.split_last()?;
        if *last != END {
            return None;
        }
        Some(vec![replay(bets, shown)?.returns()?])
    }
}

// ---- What the page shows: the true odds at the moment of a choice, from the shoe as it is ----

/// How many cards of each of the 13 ranks are not shown.
pub fn ranks_left(t: &Table) -> [u128; 13] {
    let mut r = [0u128; 13];
    for (p, _) in unseen(t) {
        r[usize::from(card_at(p).rank - 1)] += 1;
    }
    r
}

/// The chance of each rank (ace to king) being the next card dealt to a hand, as numerators over
/// one denominator: from the cards not shown, under the peek's condition where it applies.
pub fn next_card(t: &Table) -> ([u128; 13], u128) {
    let counts = ranks_left(t);
    let n: u128 = counts.iter().sum();
    match t.barred() {
        None => (counts, n),
        Some(b) => {
            let tb: u128 = (1..=13u8)
                .filter(|r| bj::value(*r) == b)
                .map(|r| counts[usize::from(r - 1)])
                .sum();
            let mut out = [0u128; 13];
            for r in 1..=13u8 {
                let w = if bj::value(r) == b {
                    n - tb
                } else {
                    n - tb - 1
                };
                out[usize::from(r - 1)] = counts[usize::from(r - 1)] * w;
            }
            (out, (n - tb) * (n - 1))
        }
    }
}

/// Where the dealer ends from an up card alone, with the hidden card and every draw still to come
/// from the cards not shown (the hidden card barred from the natural where the dealer peeked
/// clear): the chances of 17, 18, 19, 20, 21 and a bust, as numerators over one denominator.
/// Exact; `None` only if the figures pass 128 bits. The denominator is the numerators' sum.
pub fn dealer_ends(counts: &[u128; 10], up: u8, barred: Option<u8>) -> Option<([u128; 6], u128)> {
    // Every order the dealer can draw in, each weighed by its falling counts over the falling
    // count of the shoe, all brought to one denominator: the shoe's falling factorial of the
    // longest order.
    const LONGEST: usize = 13;
    let n: u128 = counts.iter().sum();
    let mut den = 1u128;
    for i in 0..LONGEST as u128 {
        den = den.checked_mul(n.checked_sub(i)?)?;
    }
    let mut ends = [0u128; 6];
    struct Walk<'a> {
        c: &'a mut [u128; 10],
        n: u128,
        barred: Option<u8>,
        ends: &'a mut [u128; 6],
    }
    fn walk(k: &mut Walk, hard: u8, ace: bool, depth: usize, weight: u128) -> Option<()> {
        let n = k.n;
        let (total, _) = bj::total_of(hard, ace);
        if total >= 17 {
            // Bring this order's falling count of the shoe up to the longest.
            let mut w = weight;
            for i in depth as u128..LONGEST as u128 {
                w = w.checked_mul(n.checked_sub(i)?)?;
            }
            let e = if total > 21 {
                5
            } else {
                usize::from(total - 17)
            };
            k.ends[e] = k.ends[e].checked_add(w)?;
            return Some(());
        }
        if depth >= LONGEST {
            return None;
        }
        for v in 1..=10u8 {
            if depth == 0 && Some(v) == k.barred {
                continue;
            }
            let i = usize::from(v - 1);
            if k.c[i] == 0 {
                continue;
            }
            let w = weight.checked_mul(k.c[i])?;
            k.c[i] -= 1;
            walk(k, hard + v, ace || v == 1, depth + 1, w)?;
            k.c[i] += 1;
        }
        Some(())
    }
    let mut c = *counts;
    walk(
        &mut Walk {
            c: &mut c,
            n,
            barred,
            ends: &mut ends,
        },
        up,
        up == 1,
        0,
        1,
    )?;
    // Under a peek the hidden card is uniform among the cards that cannot make the natural, so
    // the ends sum to the chance of that, (n − t) / n, of `den`: over their own sum, each is the
    // chance given the peek.
    let sum = ends.iter().try_fold(0u128, |a, e| a.checked_add(*e))?;
    Some((ends, sum))
}

/// The cards not shown by value (ace to ten).
pub fn values_left(t: &Table) -> [u128; 10] {
    let mut v = [0u128; 10];
    for (_, val) in unseen(t) {
        v[usize::from(val - 1)] += 1;
    }
    v
}

/// Parts per billion: the scale [`stand_ppb`] gives chances at, in whole numbers (the casino's
/// arithmetic has no floating point).
pub const PPB: u128 = 1_000_000_000;

/// The chances a hand of `total` wins, pushes and loses if it stands now, against the dealer
/// played out from `counts`, in parts per billion, each rounded down from the exact figures.
pub fn stand_ppb(counts: &[u128; 10], up: u8, barred: Option<u8>, total: u8) -> Option<[u128; 3]> {
    if total > 21 {
        return Some([0, 0, PPB]);
    }
    let (ends, all) = dealer_ends(counts, up, barred)?;
    let mut win = ends[5];
    let mut push = 0u128;
    for (i, e) in ends[..5].iter().enumerate() {
        let d = 17 + i as u8;
        if d < total {
            win += e;
        } else if d == total {
            push += e;
        }
    }
    let ppb = |x: u128| -> Option<u128> {
        let (hi, lo) = mine_kernel::num::mul_wide(x, PPB);
        Some(mine_kernel::num::div_rem_wide(hi, lo, all)?.0)
    };
    let (w, p) = (ppb(win)?, ppb(push)?);
    Some([w, p, PPB.saturating_sub(w + p)])
}

/// What the declared basic strategy would do at the hand on its turn.
pub fn advice(t: &Table) -> Option<Play> {
    let h = t.hands.get(t.turn)?;
    let up = t.up()?;
    let two = h.cards.len() == 2;
    let v = h.values();
    let can_split = two && v[0] == v[1] && t.hands.len() < bj::MOST_HANDS;
    Some(bj::basic(HandView::of(&v), up, two, can_split))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exact_cost_is_the_fraction() {
        // 1 unit of 10^18: whole 0, the rest floor(10^36 · C) / 10^18.
        let (w, f) = cost_parts(SCALE).expect("fits");
        // C · 10^18 = 3820024532048359.83…: whole 3820024532048359, rest .835… · 10^18.
        assert_eq!(w, 3_820_024_532_048_359);
        assert_eq!(f, 835_921_498_762_453_358);
        assert_eq!(cost_parts(0), Some((0, 0)));
        // The largest stake the chain takes, 8.5 billion MINE, fits.
        assert!(cost_parts(8_500_000_000 * SCALE).is_some());
    }

    #[test]
    fn limbs_are_the_decimal_strings() {
        let parse = |s: &str| -> Wide {
            let mut w = [0u64; 6];
            for ch in s.bytes() {
                w = mul(10, &w).expect("fits");
                let d: Wide = [u64::from(ch - b'0'), 0, 0, 0, 0, 0];
                // add
                let mut carry = 0u128;
                for i in 0..6 {
                    let t = u128::from(w[i]) + u128::from(d[i]) + carry;
                    w[i] = t as u64;
                    carry = t >> 64;
                }
            }
            w
        };
        assert_eq!(parse(COST_NUM), NUM);
        assert_eq!(parse(COST_DEN), DEN);
    }
}
