//! Ring Hold'em: one hand for 2 to [`MAX_SEATS`] seats on the same cards as heads-up (D-420).
//!
//! It is the multiway sibling of [`crate::hand::PokerHu`], which it leaves untouched. The deck,
//! the shuffle chain and the tokens are the same; the card key is the sum of every seat's share,
//! so a position opens only with a token from every seat, folded seats included.
//!
//! - **Positions.** Seat `i`'s holes are `i` and `i + n`; the board is `2n` to `2n + 4` (flop
//!   `2n..2n+3`, turn `2n+3`, river `2n+4`). Heads-up this is the same layout as `poker-hu`.
//! - **Button and blinds.** The button is `h0` read as a number, modulo the seats: replayable and
//!   nobody's choice. A table is one hand (POKER-HEADSUP §1), so the button moves from hand to
//!   hand with the hand's binding, not round a fixed group. Heads-up the button posts the small
//!   blind; from three seats on the two seats after it post the blinds.
//! - **Betting.** [`crate::ring_rules::Round`]: clockwise, folded and all-in seats skipped, and a
//!   short all-in does not reopen the betting to a seat that already acted.
//! - **Pots.** [`crate::ring_rules::settle`]: main and side pots by layer, an uncalled top back.
//! - **A withheld token (D-475).** A seat that fails to post a token it owes when its phase closes
//!   concedes. Before the deal (`Keys`, `Shuffle`) that aborts the hand and returns every buy-in.
//!   After the deal a missing token means a card can never open, so the hand ends there and each
//!   pot layer goes in equal parts to the remaining seats still in:
//!   - A seat **still in the hand** that withholds forfeits its stake in that hand to the remaining
//!     seats (keeping its uncommitted stack) and is marked sat out (`sat_out`).
//!   - A **folded** seat that withholds pays a fixed penalty of 10 big blinds (or its whole
//!     remaining stack if smaller) to the pot and is marked unseated (`unseated`), never losing its
//!     whole stack when it holds more than 10 big blinds. Clients auto-post tokens on fold.
//!
//!   At showdown a missing token only hides the withholder's own holes, so it is a muck (`sat_out`)
//!   and the hand goes on.
//! - **Timeouts and sitting out.** Each betting turn is a phase with one turn's clock: a seat
//!   silent when it runs out folds, alone, and the next seat's turn begins. A seat silent through
//!   a token phase withholds. Leaving a seated hand is the same as sitting out.
#![forbid(unsafe_code)]

use crate::hand::{hex32, hex_encode, point_hex, unhex};
use crate::rules::{Chips, Play};
use crate::ring_rules::{
    blind_seats, penalize, settle, Round, Settlement, FOLDED_WITHHOLD_PENALTY_BB, MAX_SEATS,
};
use crate::state::{Cause, Context, Limits};
use mine_core::api::{CashOut, SeatRange};
use mine_core::{
    Action, ActionSpec, Cue, GameModule, Hash, HeatConfig, Json, ParamKind, ParamSpec, PhaseKind,
    PhaseSpec, Refusal, Rng, Seat,
};
use mine_poker_crypto::deck::{Cipher, CARDS};
use mine_poker_crypto::{deck, group, key, reveal, shuffle};
use mine_poker_crypto::group::G1;
use std::collections::BTreeMap;

/// A six-seat ring's id.
pub const ID_6: &str = "poker-6max";
/// A ten-seat ring's id.
pub const ID_10: &str = "poker-10max";
/// One line for a person.
pub const PITCH: &str = "Up to ten seats, one hand: cards under a key every seat holds a share of.";

/// The ring game, at most `MAX` seats.
#[derive(Clone, Copy, Debug, Default)]
pub struct PokerRing<const MAX: usize>;

/// The six-seat ring.
pub type PokerSix = PokerRing<6>;
/// The ten-seat ring.
pub type PokerTen = PokerRing<10>;

/// How a ring hand ended, beyond heads-up's causes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// One of heads-up's causes.
    Hu(Cause),
    /// A token was withheld after the deal with two or more seats still in: each pot layer was
    /// shared equally among them.
    Withheld,
}

impl End {
    /// The tag `state_json` writes.
    pub fn tag(self) -> &'static str {
        match self {
            End::Hu(c) => c.tag(),
            End::Withheld => "withheld",
        }
    }

    /// `tag` read back.
    pub fn from_tag(tag: &str) -> Option<End> {
        if tag == "withheld" {
            Some(End::Withheld)
        } else {
            Cause::from_tag(tag).map(End::Hu)
        }
    }
}

/// A ring hand's terminal settlement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    /// How it ended.
    pub end: End,
    /// What `SettlePot` carries.
    pub settlement: Settlement,
}

/// The ring's phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Each seat posts `key{pub,pop}`.
    Keys,
    /// Seat `i` posts `shuffle{deck,proof}`, in seat order.
    Shuffle(usize),
    /// Each seat posts the tokens for every other seat's holes.
    Holes,
    /// A betting street: 0 preflop to 3 river.
    Street(usize),
    /// A board reveal, every seat's tokens: 1 flop, 2 turn, 3 river.
    Board(usize),
    /// Every board position still closed, after the betting can go no further.
    Runout,
    /// Each seat still in posts its own holes' tokens or mucks.
    Showdown,
    /// Terminal.
    Done,
}

impl Phase {
    fn tag(self) -> String {
        match self {
            Phase::Keys => "key".into(),
            Phase::Shuffle(i) => format!("shuffle{i}"),
            Phase::Holes => "holes".into(),
            Phase::Street(0) => "preflop".into(),
            Phase::Street(1) => "flop".into(),
            Phase::Street(2) => "turn".into(),
            Phase::Street(3) => "river".into(),
            Phase::Street(_) => "street?".into(),
            Phase::Board(1) => "board:flop".into(),
            Phase::Board(2) => "board:turn".into(),
            Phase::Board(3) => "board:river".into(),
            Phase::Board(_) => "board:?".into(),
            Phase::Runout => "runout".into(),
            Phase::Showdown => "showdown".into(),
            Phase::Done => "done".into(),
        }
    }

    fn from_tag(tag: &str, n: usize) -> Option<Phase> {
        if let Some(i) = tag.strip_prefix("shuffle") {
            let i: usize = i.parse().ok()?;
            return (i < n && i.to_string() == tag["shuffle".len()..]).then_some(Phase::Shuffle(i));
        }
        Some(match tag {
            "key" => Phase::Keys,
            "holes" => Phase::Holes,
            "preflop" => Phase::Street(0),
            "flop" => Phase::Street(1),
            "turn" => Phase::Street(2),
            "river" => Phase::Street(3),
            "board:flop" => Phase::Board(1),
            "board:turn" => Phase::Board(2),
            "board:river" => Phase::Board(3),
            "runout" => Phase::Runout,
            "showdown" => Phase::Showdown,
            "done" => Phase::Done,
            _ => return None,
        })
    }
}

/// A ring hand's whole public state: like heads-up's, nothing in it is secret.
#[derive(Clone, Debug)]
pub struct RingState {
    /// The bound context; its roster's length is the seat count.
    pub ctx: Context,
    /// The transcript hash.
    pub h: Hash,
    /// The phase.
    pub phase: Phase,
    /// The button's seat.
    pub button: usize,
    /// Each seat's key share.
    pub pubs: Vec<Option<G1>>,
    /// The sum of every share, once all are posted.
    pub joint: Option<G1>,
    /// The deck as it stands.
    pub deck: Option<Box<[Cipher; CARDS]>>,
    /// Shuffles posted, by seat.
    pub shuffled: Vec<bool>,
    /// `(seat, position)` → the seat's token.
    pub tokens: BTreeMap<(usize, u8), G1>,
    /// Position → card, once every seat's token for it landed.
    pub revealed: BTreeMap<u8, u8>,
    /// The street in play.
    pub bets: Option<Round>,
    /// Whose turn the current betting phase is: each turn is a phase of its own, with its own
    /// clock, so a silent seat folds alone and nobody behind it waits past one turn.
    pub turn: Option<usize>,
    /// Stacks a closed street left, while no street is open.
    pub stacks_after_street: Option<Vec<Chips>>,
    /// Chips committed on closed streets, by seat.
    pub committed: Vec<Chips>,
    /// Seats out of the hand: folded, or conceded by a withheld token.
    pub folded: Vec<bool>,
    /// Seats that mucked at showdown.
    pub mucked: Vec<bool>,
    /// Seats that withheld a token they owed.
    pub withheld: Vec<bool>,
    /// Seats marked sat out after withholding a token while still in the hand (D-475).
    pub sat_out: Vec<bool>,
    /// Seats marked unseated after withholding a token while already folded (D-475).
    pub unseated: Vec<bool>,
    /// This phase's accepted calls.
    pub calls: Vec<Hash>,
    /// The settlement, once terminal.
    pub terminal: Option<Terminal>,
    /// Each seat's stack at the start.
    pub buy_in: Chips,
    /// The small blind, `buy_in / 200`.
    pub sb: Chips,
    /// The big blind, `buy_in / 100`.
    pub bb: Chips,
    /// The clocks and the call bound.
    pub limits: Limits,
}

impl RingState {
    /// The seats.
    pub fn seats(&self) -> usize {
        self.ctx.roster.len()
    }

    /// Seat `i`'s hole positions.
    pub fn holes(&self, seat: usize) -> [u8; 2] {
        let n = self.seats();
        [seat as u8, (seat + n) as u8]
    }

    /// The board positions: flop, turn, river.
    pub fn board(&self) -> [u8; 5] {
        let b = 2 * self.seats() as u8;
        [b, b + 1, b + 2, b + 3, b + 4]
    }

    /// The positions `seat` owes a token for in this phase.
    pub fn required(&self, seat: usize) -> Vec<u8> {
        let board = self.board();
        match self.phase {
            Phase::Holes => (0..self.seats())
                .filter(|&j| j != seat)
                .flat_map(|j| self.holes(j))
                .collect(),
            Phase::Board(1) => board[..3].to_vec(),
            Phase::Board(2) => vec![board[3]],
            Phase::Board(3) => vec![board[4]],
            Phase::Runout => board
                .into_iter()
                .filter(|p| !self.revealed.contains_key(p))
                .collect(),
            Phase::Showdown if !self.folded[seat] => self.holes(seat).to_vec(),
            _ => Vec::new(),
        }
    }

    /// Whether `seat` posted every token this phase asks of it.
    pub fn tokens_in(&self, seat: usize) -> bool {
        self.required(seat)
            .iter()
            .all(|p| self.tokens.contains_key(&(seat, *p)))
    }

    /// The seats still in: not folded, not mucked.
    pub fn live(&self) -> Vec<usize> {
        (0..self.seats())
            .filter(|&i| !self.folded[i] && !self.mucked[i])
            .collect()
    }

    /// Whether the flop was dealt.
    pub fn flop_seen(&self) -> bool {
        self.board()[..3].iter().all(|p| self.revealed.contains_key(p))
    }

    fn tag(&self) -> String {
        self.phase.tag()
    }

    fn phase_ms(&self) -> i64 {
        let l = &self.limits;
        match self.phase {
            Phase::Keys => l.key_ms,
            Phase::Shuffle(_) => l.shuffle_ms,
            Phase::Holes | Phase::Board(_) | Phase::Runout => l.token_ms,
            // One turn: a betting phase is one seat's turn.
            Phase::Street(_) => l.act_ms,
            Phase::Showdown => l.show_ms,
            Phase::Done => 0,
        }
    }

    fn enter(&mut self, phase: Phase) {
        let tag = self.tag();
        self.h = mine_poker_crypto::ctx::extend(&self.h, &tag, &self.calls);
        self.calls.clear();
        self.phase = phase;
    }

    /// Committed so far and uncommitted, from the street in play or the stashed stacks.
    pub fn chip_state(&self) -> (Vec<Chips>, Vec<Chips>) {
        let n = self.seats();
        match (&self.bets, &self.stacks_after_street) {
            (Some(r), _) => (
                (0..n).map(|i| self.committed[i] + r.bet[i]).collect(),
                r.stack.clone(),
            ),
            (None, Some(stacks)) => (self.committed.clone(), stacks.clone()),
            (None, None) => (
                self.committed.clone(),
                self.committed.iter().map(|c| self.buy_in - c).collect(),
            ),
        }
    }

    /// Whether `seat` still owes a post this phase (betting aside).
    fn owes_post(&self, seat: usize) -> bool {
        match self.phase {
            Phase::Keys => self.pubs[seat].is_none(),
            Phase::Shuffle(i) => seat == i && !self.shuffled[i],
            Phase::Holes | Phase::Board(_) | Phase::Runout => !self.tokens_in(seat),
            Phase::Showdown => !self.folded[seat] && !self.mucked[seat] && !self.tokens_in(seat),
            _ => false,
        }
    }

    fn finish(&mut self, end: End, settlement: Settlement) {
        self.terminal = Some(Terminal { end, settlement });
        self.phase = Phase::Done;
    }

    /// Open the next betting phase: the turn of whoever is to act now.
    fn begin_turn(&mut self, street: usize) {
        self.enter(Phase::Street(street));
        self.turn = self.bets.as_ref().and_then(|r| r.to_act);
    }

    /// Whether the seat whose turn this phase is still owes its decision.
    fn turn_owed(&self) -> Option<usize> {
        let r = self.bets.as_ref()?;
        self.turn.filter(|t| r.to_act == Some(*t))
    }

    fn first_after_button(&self) -> usize {
        (self.button + 1) % self.seats()
    }

    /// Every buy-in back: a missing key or shuffle before the deal.
    fn abort(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        let n = self.seats();
        self.finish(
            End::Hu(Cause::Abort),
            Settlement {
                pot: 0,
                weights: vec![0; n],
                pot_shares: vec![0; n],
                gross: vec![self.buy_in; n],
            },
        );
    }

    /// Settle with these ranks (None: cannot win).
    fn settle_with(&mut self, end: End, rank: Vec<Option<u32>>) {
        if self.terminal.is_some() {
            return;
        }
        let (committed, stack) = self.chip_state();
        let s = settle(&committed, &stack, &rank, self.first_after_button());
        let end = if s.pot == 0 && rank.iter().all(Option::is_none) {
            End::Hu(Cause::DeadHand)
        } else {
            end
        };
        self.finish(end, s);
    }

    /// The one seat left takes the pot.
    fn win(&mut self, winner: usize) {
        let mut rank = vec![None; self.seats()];
        rank[winner] = Some(0);
        self.settle_with(End::Hu(Cause::Fold), rank);
    }

    /// Resolve the hand if a fold, a muck or a concession left one seat or none.
    fn resolve_if_over(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        let live = self.live();
        match live.len() {
            0 => self.settle_with(End::Hu(Cause::DeadHand), vec![None; self.seats()]),
            1 if self.phase != Phase::Showdown || self.tokens_in(live[0]) => self.win(live[0]),
            _ => {}
        }
    }

    /// Seats that withheld a post at a phase's close concede (D-475). Before the deal that aborts
    /// the hand. At showdown a missing token mucks only that seat and marks it sat out. After the
    /// deal a missing token means a card can never open, so the hand ends among the remaining live
    /// seats: each in-hand withholder forfeits its stake in this hand (keeping its uncommitted
    /// stack) and is marked sat out; each folded withholder pays a fixed penalty of 10 big blinds
    /// (or its whole remaining stack if smaller) to the pot and is marked unseated.
    fn concede(&mut self, seats: &[usize]) {
        if seats.is_empty() || self.terminal.is_some() {
            return;
        }
        match self.phase {
            Phase::Keys | Phase::Shuffle(_) => return self.abort(),
            Phase::Showdown => {
                for &s in seats {
                    self.mucked[s] = true;
                    self.withheld[s] = true;
                    self.sat_out[s] = true;
                }
                return self.resolve_if_over();
            }
            _ => {}
        }
        let (committed, stack) = self.chip_state();
        let mut in_hand = Vec::new();
        let mut already_folded = Vec::new();
        for &s in seats {
            self.withheld[s] = true;
            if self.folded[s] {
                self.unseated[s] = true;
                already_folded.push(s);
            } else {
                self.folded[s] = true;
                self.sat_out[s] = true;
                in_hand.push(s);
            }
        }
        let live = self.live();
        if live.is_empty() {
            // Every seat still in withheld at once: a dead hand, every chip back, no penalty.
            return self.settle_with(End::Hu(Cause::DeadHand), vec![None; self.seats()]);
        }
        // A card that can no longer open: each pot layer goes in equal parts to the remaining
        // seats still in that are in it (one seat left takes them all).
        let mut rank = vec![None; self.seats()];
        for &s in &live {
            rank[s] = Some(0);
        }
        let first = self.first_after_button();
        let mut settlement = settle(&committed, &stack, &rank, first);
        let mut penalties = Vec::new();
        // An in-hand withholder forfeits its full stake in this hand (including any unmatched
        // blind layer such as the big blind during `Holes`), keeping its uncommitted stack.
        for &w in &in_hand {
            let unmatched = committed[w].saturating_sub(settlement.weights[w]);
            if unmatched > 0 {
                penalties.push((w, unmatched));
            }
        }
        // A folded withholder pays a fixed 10 BB penalty (or its whole remaining stack if smaller)
        // to the pot; never its whole stack when it holds more than 10 BB.
        let folded_cap = FOLDED_WITHHOLD_PENALTY_BB.saturating_mul(self.bb);
        for &w in &already_folded {
            penalties.push((w, folded_cap));
        }
        penalize(&mut settlement, &penalties, &live, first);
        let end = if live.len() == 1 {
            End::Hu(Cause::Fold)
        } else {
            End::Withheld
        };
        self.finish(end, settlement);
    }

    /// Showdown: the best five of seven among the seats that showed.
    fn showdown(&mut self) {
        let board: Vec<u8> = self
            .board()
            .iter()
            .filter_map(|p| self.revealed.get(p).copied())
            .collect();
        let mut rank = vec![None; self.seats()];
        for seat in self.live() {
            let holes: Vec<u8> = self
                .holes(seat)
                .iter()
                .filter_map(|p| self.revealed.get(p).copied())
                .collect();
            if holes.len() == 2 && board.len() == 5 {
                let mut cards = [0u8; 7];
                cards[..2].copy_from_slice(&holes);
                cards[2..].copy_from_slice(&board);
                rank[seat] = Some(crate::rules::eval7(cards));
            }
        }
        if rank.iter().filter(|r| r.is_some()).count() == 1 {
            let winner = rank.iter().position(Option::is_some).expect("one");
            return self.win(winner);
        }
        self.settle_with(End::Hu(Cause::Showdown), rank);
    }
}

fn bad(why: impl Into<String>) -> Refusal {
    Refusal::new(why.into())
}

fn dec(s: &str) -> Result<Chips, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{s} is not a decimal"));
    }
    s.parse::<Chips>().map_err(|_| format!("{s} is too big"))
}

fn int_opt(options: &Json, key: &str) -> Result<i64, String> {
    options
        .get(key)
        .and_then(Json::as_int)
        .ok_or_else(|| format!("options needs {key}"))
}

fn spec(kind: &str, params: &[&str]) -> ActionSpec {
    ActionSpec {
        kind: kind.to_string(),
        label: kind.to_string(),
        keys: String::new(),
        group: String::new(),
        params: params
            .iter()
            .map(|p| ParamSpec::new(p, ParamKind::Target))
            .collect(),
        targets: None,
        target_labels: None,
        blocked: None,
    }
}

fn chips_arr(v: &[Chips]) -> Json {
    Json::arr(v.iter().map(|c| Json::from(c.to_string())))
}

fn str32(s: &Json) -> Result<Hash, String> {
    hex32(s.as_str().ok_or("a roster key is hex")?)
}

impl<const MAX: usize> PokerRing<MAX> {
    fn apply_key(&self, s: &mut RingState, seat: Seat, a: &Action) -> Result<(), Refusal> {
        match s.pubs.get(seat) {
            None => return Err(bad("invalid seat")),
            Some(Some(_)) => return Err(bad("the share is already posted")),
            Some(None) => {}
        }
        let pub_ = group::point_decode(
            &unhex(a.str("pub").ok_or_else(|| bad("needs pub"))?).map_err(bad)?,
        )
        .map_err(bad)?;
        let pop =
            key::pop_decode(&unhex(a.str("pop").ok_or_else(|| bad("needs pop"))?).map_err(bad)?)
                .map_err(bad)?;
        key::verify_pop(&s.ctx.h0(), seat as u8, &pub_, &pop).map_err(bad)?;
        s.pubs[seat] = Some(pub_);
        if s.pubs.iter().all(Option::is_some) {
            let joint = s
                .pubs
                .iter()
                .flatten()
                .skip(1)
                .fold(s.pubs[0].expect("all posted"), |acc, p| group::add(&acc, p));
            if group::is_zero(&joint) {
                s.pubs[seat] = None;
                return Err(bad("the joint key cannot be the point at infinity"));
            }
            s.joint = Some(joint);
        }
        Ok(())
    }

    fn apply_shuffle(&self, s: &mut RingState, a: &Action) -> Result<(), Refusal> {
        let Phase::Shuffle(i) = s.phase else {
            return Err(bad("not in a shuffle phase"));
        };
        if s.shuffled[i] {
            return Err(bad("the shuffle is already posted"));
        }
        let bytes = unhex(a.str("deck").ok_or_else(|| bad("needs deck"))?).map_err(bad)?;
        let out = deck::deck_decode(&bytes).map_err(bad)?;
        let proof = unhex(a.str("proof").ok_or_else(|| bad("needs proof"))?).map_err(bad)?;
        let joint = s.joint.ok_or_else(|| bad("no joint key"))?;
        let inn = s.deck.as_deref().copied().ok_or_else(|| bad("no deck"))?;
        shuffle::verify_shuffle(&s.h, &inn, &out, &proof, &joint).map_err(bad)?;
        s.shuffled[i] = true;
        s.deck = Some(Box::new(out));
        Ok(())
    }

    fn apply_token(&self, s: &mut RingState, seat: Seat, a: &Action) -> Result<(), Refusal> {
        let of: Vec<u8> = a
            .str("of")
            .ok_or_else(|| bad("needs of"))?
            .split(',')
            .map(|p| p.parse::<u8>())
            .collect::<Result<_, _>>()
            .map_err(|_| bad("bad of"))?;
        let mut want: Vec<u8> = s
            .required(seat)
            .into_iter()
            .filter(|p| !s.tokens.contains_key(&(seat, *p)))
            .collect();
        let mut of_sorted = of.clone();
        of_sorted.sort_unstable();
        want.sort_unstable();
        if of_sorted.is_empty() || of_sorted != want {
            return Err(bad(format!(
                "of {of:?} is not exactly this seat's required posts {want:?}"
            )));
        }
        let tokens_b = unhex(a.str("tokens").ok_or_else(|| bad("needs tokens"))?).map_err(bad)?;
        let proofs_b = unhex(a.str("proofs").ok_or_else(|| bad("needs proofs"))?).map_err(bad)?;
        if tokens_b.len() != of.len() * group::POINT_BYTES
            || proofs_b.len() != of.len() * reveal::DLEQ_BYTES
        {
            return Err(bad("tokens/proofs do not match of"));
        }
        let pub_ = s.pubs[seat].ok_or_else(|| bad("no key share"))?;
        let deck_ = *s.deck.as_deref().ok_or_else(|| bad("no deck"))?;
        let n = s.seats();
        for (i, &pos) in of.iter().enumerate() {
            let t = group::point_decode(
                &tokens_b[i * group::POINT_BYTES..(i + 1) * group::POINT_BYTES],
            )
            .map_err(bad)?;
            let d = reveal::dleq_decode(
                &proofs_b[i * reveal::DLEQ_BYTES..(i + 1) * reveal::DLEQ_BYTES],
            )
            .map_err(bad)?;
            reveal::verify_dleq(&s.h, seat as u8, pos, &pub_, &deck_[pos as usize].u, &t, &d)
                .map_err(bad)?;
            s.tokens.insert((seat, pos), t);
            let all: Option<Vec<&G1>> = (0..n).map(|j| s.tokens.get(&(j, pos))).collect();
            if let Some(all) = all {
                if let std::collections::btree_map::Entry::Vacant(e) = s.revealed.entry(pos) {
                    let sum = all
                        .iter()
                        .skip(1)
                        .fold(*all[0], |acc, t| group::add(&acc, t));
                    let m = group::sub(&deck_[pos as usize].v, &sum);
                    let card =
                        deck::card_index(&m).ok_or_else(|| bad("the decoded point is no card"))?;
                    e.insert(card);
                }
            }
        }
        if s.phase == Phase::Showdown {
            s.resolve_if_over();
        }
        Ok(())
    }

    fn apply_act(&self, s: &mut RingState, seat: Seat, a: &Action) -> Result<(), Refusal> {
        let play = match a.kind.as_str() {
            "fold" => Play::Fold,
            "check" => Play::Check,
            "call" => Play::Call,
            "allin" => Play::AllIn,
            "bet" | "raise" => {
                let amount =
                    dec(a.str("amount").ok_or_else(|| bad("needs amount"))?).map_err(bad)?;
                Play::To(amount)
            }
            _ => return Err(bad("bad act")),
        };
        if s.turn_owed() != Some(seat) {
            return Err(bad("not your turn"));
        }
        let r = s.bets.as_mut().ok_or_else(|| bad("no round"))?;
        r.act(seat, play).map_err(bad)?;
        s.folded = r.folded.clone();
        s.resolve_if_over();
        Ok(())
    }
}

impl<const MAX: usize> GameModule for PokerRing<MAX> {
    type State = RingState;

    fn id(&self) -> &'static str {
        if MAX == 10 {
            ID_10
        } else {
            ID_6
        }
    }

    fn name(&self) -> &'static str {
        if MAX == 10 {
            "Ten-Max Hold'em"
        } else {
            "Six-Max Hold'em"
        }
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: MAX.min(MAX_SEATS),
            default: MAX.min(MAX_SEATS),
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        for k in ["keyMs", "shuffleMs", "tokenMs", "actMs", "showMs", "callMax"] {
            let v = int_opt(options, k)?;
            if v < 0 || (k == "callMax" && v < 1024) {
                return Err(format!("{k} is out of range"));
            }
        }
        let ctx = options
            .get("ctx")
            .and_then(Json::as_obj)
            .ok_or("options needs ctx")?;
        for k in ["chainId", "rulesHash"] {
            hex32(
                ctx.get(k)
                    .and_then(Json::as_str)
                    .ok_or(format!("ctx needs {k}"))?,
            )?;
        }
        for k in ["table", "hand"] {
            if ctx.get(k).and_then(Json::as_int).is_none() {
                return Err(format!("ctx needs {k}"));
            }
        }
        let roster = ctx
            .get("roster")
            .and_then(Json::as_arr)
            .ok_or("ctx needs roster")?;
        if roster.len() < 2 || roster.len() > MAX.min(MAX_SEATS) {
            return Err(format!("the roster is 2 to {} seats", MAX.min(MAX_SEATS)));
        }
        for s in roster {
            str32(s)?;
        }
        Ok(options.clone())
    }

    fn init(&self, config: &HeatConfig, _rng: &mut Rng) -> Result<RingState, String> {
        let o = &config.options;
        let c = o.get("ctx").and_then(Json::as_obj).ok_or("configured")?;
        let get32 = |k: &str| hex32(c.get(k).and_then(Json::as_str).unwrap_or(""));
        let int_of = |k: &str| c.get(k).and_then(Json::as_int).unwrap_or(0);
        let roster: Vec<Hash> = c
            .get("roster")
            .and_then(Json::as_arr)
            .ok_or("configured")?
            .iter()
            .map(str32)
            .collect::<Result<_, _>>()?;
        if roster.len() != config.seats {
            return Err("the roster does not match the seats".into());
        }
        let ctx = Context {
            chain_id: get32("chainId")?,
            rules_hash: get32("rulesHash")?,
            table: int_of("table") as u64,
            hand: int_of("hand") as u64,
            roster,
        };
        let limits = Limits {
            key_ms: int_opt(o, "keyMs")?,
            shuffle_ms: int_opt(o, "shuffleMs")?,
            token_ms: int_opt(o, "tokenMs")?,
            act_ms: int_opt(o, "actMs")?,
            show_ms: int_opt(o, "showMs")?,
            call_max: int_opt(o, "callMax")? as usize,
        };
        let buy_in = dec(&config.buy_in)?;
        let (sb, bb) = (buy_in / 200, buy_in / 100);
        if bb == 0 {
            return Err("the buy-in cannot post a big blind".into());
        }
        let n = ctx.roster.len();
        let h0 = ctx.h0();
        let mut word = [0u8; 8];
        word.copy_from_slice(&h0[..8]);
        Ok(RingState {
            button: (u64::from_be_bytes(word) % n as u64) as usize,
            h: h0,
            ctx,
            phase: Phase::Keys,
            pubs: vec![None; n],
            joint: None,
            deck: None,
            shuffled: vec![false; n],
            tokens: BTreeMap::new(),
            revealed: BTreeMap::new(),
            bets: None,
            turn: None,
            stacks_after_street: None,
            committed: vec![0; n],
            folded: vec![false; n],
            mucked: vec![false; n],
            withheld: vec![false; n],
            sat_out: vec![false; n],
            unseated: vec![false; n],
            calls: Vec::new(),
            terminal: None,
            buy_in,
            sb,
            bb,
            limits,
        })
    }

    fn phase(&self, state: &RingState) -> PhaseSpec {
        PhaseSpec {
            id: state.tag(),
            kind: if state.phase == Phase::Done {
                PhaseKind::Show
            } else {
                PhaseKind::Act
            },
            line: String::new(),
            ms: state.phase_ms(),
            sealed: false,
            round: 0,
            rounds: 1,
            multiplier: 1,
            part: None,
            grace_ms: None,
        }
    }

    fn legal(&self, state: &RingState, seat: Seat) -> Vec<ActionSpec> {
        if seat >= state.seats() || state.terminal.is_some() {
            return Vec::new();
        }
        match state.phase {
            Phase::Keys if state.pubs[seat].is_none() => vec![spec("key", &["pub", "pop"])],
            Phase::Shuffle(i) if seat == i && !state.shuffled[i] => {
                vec![spec("shuffle", &["deck", "proof"])]
            }
            Phase::Holes | Phase::Board(_) | Phase::Runout | Phase::Showdown => {
                let mut out = if state.tokens_in(seat) {
                    Vec::new()
                } else {
                    vec![spec("token", &["of", "tokens", "proofs"])]
                };
                if state.phase == Phase::Showdown && !state.folded[seat] && !state.mucked[seat] {
                    out.push(spec("muck", &[]));
                }
                out
            }
            Phase::Street(_) => match &state.bets {
                Some(r) if state.turn_owed() == Some(seat) => {
                    let mut out = vec![spec("fold", &[])];
                    if r.to_call(seat) == 0 {
                        out.push(spec("check", &[]));
                    } else {
                        out.push(spec("call", &[]));
                    }
                    if let Some((min, max)) = r.raise_bounds(seat) {
                        out.push(ActionSpec {
                            kind: "raise".into(),
                            label: format!("raise to {min}-{max}"),
                            ..spec("raise", &["amount"])
                        });
                    }
                    if r.may_all_in(seat) {
                        out.push(spec("allin", &[]));
                    }
                    out
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn apply(
        &self,
        state: &RingState,
        seat: Seat,
        action: &Action,
        _ms_in: i64,
    ) -> Result<RingState, Refusal> {
        if seat >= state.seats() {
            return Err(bad("invalid seat"));
        }
        let canonical = action.to_json().canonical();
        if canonical.len() > state.limits.call_max {
            return Err(bad("the call is over the call bound"));
        }
        let mut s = state.clone();
        match (s.phase, action.kind.as_str()) {
            (Phase::Keys, "key") => self.apply_key(&mut s, seat, action)?,
            (Phase::Shuffle(i), "shuffle") if seat == i => self.apply_shuffle(&mut s, action)?,
            (Phase::Holes | Phase::Board(_) | Phase::Runout | Phase::Showdown, "token") => {
                self.apply_token(&mut s, seat, action)?
            }
            (Phase::Showdown, "muck") if !s.folded[seat] && !s.mucked[seat] => {
                s.mucked[seat] = true;
                s.resolve_if_over();
            }
            (Phase::Street(_), "fold" | "check" | "call" | "raise" | "bet" | "allin") => {
                self.apply_act(&mut s, seat, action)?
            }
            (_, "withhold") => {
                // Idle-injected only: `legal` never lists it.
                if let Phase::Street(_) = s.phase {
                    if s.turn_owed() != Some(seat) {
                        return Err(bad("nothing is owed"));
                    }
                    let r = s.bets.as_mut().ok_or_else(|| bad("no round"))?;
                    r.act(seat, Play::Fold).map_err(bad)?;
                    s.folded = r.folded.clone();
                    s.resolve_if_over();
                } else if s.owes_post(seat) {
                    s.concede(&[seat]);
                } else {
                    return Err(bad("nothing is owed"));
                }
            }
            _ => {
                return Err(bad(format!(
                    "{} is not accepted in {}",
                    action.kind,
                    s.tag()
                )))
            }
        }
        s.calls.push(crate::tx::call_hash(canonical.as_bytes()));
        Ok(s)
    }

    fn idle(&self, state: &RingState, seat: Seat) -> Vec<Action> {
        if state.terminal.is_some() || seat >= state.seats() {
            return Vec::new();
        }
        let owed = match state.phase {
            Phase::Street(_) => state.turn_owed() == Some(seat),
            _ => state.owes_post(seat),
        };
        if !owed {
            return Vec::new();
        }
        vec![if let Phase::Street(_) = state.phase {
            Action::new("fold")
        } else {
            Action::new("withhold")
        }]
    }

    fn ready(&self, state: &RingState, seat: Seat) -> Option<bool> {
        if seat >= state.seats() {
            return Some(true);
        }
        Some(
            state.terminal.is_some()
                || match state.phase {
                    Phase::Street(_) => state.turn_owed() != Some(seat),
                    _ => !state.owes_post(seat),
                },
        )
    }

    fn advance(&self, state: &RingState, _rng: &mut Rng) -> (RingState, Vec<Cue>) {
        let mut s = state.clone();
        if s.terminal.is_some() {
            s.phase = Phase::Done;
            return (s, Vec::new());
        }
        let n = s.seats();
        // What is still owed at the close resolves first: a turn not taken folds, a post not
        // made is withheld.
        match s.phase {
            Phase::Street(_) => {
                // The turn's seat let its clock run out: it folds, and only it.
                if let Some(seat) = s.turn_owed() {
                    let r = s.bets.as_mut().expect("a street is open");
                    if r.act(seat, Play::Fold).is_ok() {
                        s.folded = r.folded.clone();
                    }
                }
                s.resolve_if_over();
            }
            _ => {
                let owing: Vec<usize> = (0..n).filter(|&i| s.owes_post(i)).collect();
                s.concede(&owing);
            }
        }
        if s.terminal.is_some() {
            s.phase = Phase::Done;
            return (s, Vec::new());
        }
        match s.phase {
            Phase::Keys => match s.joint {
                None => s.abort(),
                Some(joint) => {
                    s.enter(Phase::Shuffle(0));
                    let h = s.h;
                    s.deck = Some(Box::new(deck::initial_deck(&h, &joint)));
                }
            },
            Phase::Shuffle(i) if i + 1 < n => s.enter(Phase::Shuffle(i + 1)),
            Phase::Shuffle(_) => {
                // Blinds commit as the Holes phase opens.
                s.enter(Phase::Holes);
                let (sb_seat, bb_seat, first) = blind_seats(n, s.button);
                s.bets = Some(Round::open(
                    vec![s.buy_in; n],
                    vec![false; n],
                    first,
                    s.bb,
                    Some((sb_seat, s.sb, bb_seat, s.bb)),
                ));
            }
            Phase::Holes => s.begin_turn(0),
            // The street goes on: the next seat's turn.
            Phase::Street(street) if s.bets.as_ref().is_some_and(|r| !r.closed()) => {
                s.begin_turn(street)
            }
            Phase::Street(street) => {
                s.turn = None;
                if let Some(r) = s.bets.take() {
                    for seat in 0..n {
                        s.committed[seat] += r.bet[seat];
                    }
                    s.folded = r.folded.clone();
                    s.stacks_after_street = Some(r.stack);
                }
                let stacks = s.stacks_after_street.clone().expect("a street leaves stacks");
                let able = s.live().into_iter().filter(|&i| stacks[i] > 0).count();
                let next = if street == 3 {
                    Phase::Showdown
                } else if able <= 1 {
                    Phase::Runout
                } else {
                    Phase::Board(street + 1)
                };
                s.enter(next);
            }
            Phase::Board(street) => {
                let stacks = s
                    .stacks_after_street
                    .take()
                    .expect("a closed street leaves stacks");
                s.bets = Some(Round::open(
                    stacks,
                    s.folded.clone(),
                    s.first_after_button(),
                    s.bb,
                    None,
                ));
                s.begin_turn(street);
            }
            Phase::Runout => s.enter(Phase::Showdown),
            Phase::Showdown => s.showdown(),
            Phase::Done => {}
        }
        (s, Vec::new())
    }

    fn view(&self, state: &RingState, _seat: Option<Seat>) -> Json {
        let (committed, _) = state.chip_state();
        let mut table = vec![
            ("phase", Json::from(state.tag())),
            ("h", Json::from(mine_core::hex(&state.h))),
            ("seats", Json::from(state.seats())),
            ("button", Json::from(state.button)),
            ("turn", state.turn.map(Json::from).unwrap_or(Json::Null)),
            ("committed", chips_arr(&committed)),
            (
                "pubs",
                Json::arr(
                    state
                        .pubs
                        .iter()
                        .map(|p| p.as_ref().map_or(Json::Null, |p| Json::from(point_hex(p)))),
                ),
            ),
            (
                "tokens",
                Json::arr(state.tokens.keys().map(|(s_, p)| {
                    Json::obj([("seat", Json::from(*s_)), ("pos", Json::Int(*p as i64))])
                })),
            ),
            (
                "revealed",
                Json::arr(state.revealed.iter().map(|(p, c)| {
                    Json::obj([
                        ("pos", Json::Int(*p as i64)),
                        ("card", Json::Int(*c as i64)),
                    ])
                })),
            ),
            ("folded", Json::arr(state.folded.iter().copied())),
            ("mucked", Json::arr(state.mucked.iter().copied())),
            ("withheld", Json::arr(state.withheld.iter().copied())),
            ("satOut", Json::arr(state.sat_out.iter().copied())),
            ("unseated", Json::arr(state.unseated.iter().copied())),
            (
                "deck",
                state
                    .deck
                    .as_ref()
                    .map(|d| Json::from(hex_encode(&deck::deck_encode(d))))
                    .unwrap_or(Json::Null),
            ),
        ];
        if let Some(r) = &state.bets {
            table.push((
                "bets",
                Json::obj([
                    ("bet", chips_arr(&r.bet)),
                    ("stack", chips_arr(&r.stack)),
                    ("toAct", r.to_act.map(Json::from).unwrap_or(Json::Null)),
                    ("minRaise", Json::from(r.min_raise.to_string())),
                ]),
            ));
        }
        if let Some(t) = &state.terminal {
            table.push((
                "terminal",
                Json::obj([
                    ("cause", Json::from(t.end.tag())),
                    ("pot", Json::from(t.settlement.pot.to_string())),
                    ("gross", chips_arr(&t.settlement.gross)),
                ]),
            ));
        }
        Json::obj(table)
    }

    fn scores(&self, state: &RingState) -> Vec<i64> {
        state
            .terminal
            .as_ref()
            .map(|t| {
                t.settlement
                    .gross
                    .iter()
                    .map(|&g| {
                        ((g as i128 - state.buy_in as i128) / 1_000_000_000)
                            .clamp(i64::MIN as i128, i64::MAX as i128) as i64
                    })
                    .collect()
            })
            .unwrap_or_else(|| vec![0; state.seats()])
    }

    fn done(&self, state: &RingState) -> bool {
        state.terminal.is_some()
    }

    fn cash_out(&self, state: &RingState) -> Option<CashOut> {
        let t = state.terminal.as_ref()?;
        Some(CashOut {
            pot: t.settlement.pot,
            gross: t.settlement.gross.clone(),
            pot_shares: t.settlement.pot_shares.clone(),
            weights: t.settlement.weights.clone(),
        })
    }

    fn state_json(&self, state: &RingState) -> Json {
        let (_, stacks) = state.chip_state();
        let mut o = vec![
            ("h", Json::from(mine_core::hex(&state.h))),
            ("phase", Json::from(state.tag())),
            ("button", Json::from(state.button)),
            ("buyIn", Json::from(state.buy_in.to_string())),
            ("sb", Json::from(state.sb.to_string())),
            ("bb", Json::from(state.bb.to_string())),
            ("committed", chips_arr(&state.committed)),
            ("stacks", chips_arr(&stacks)),
            (
                "pubs",
                Json::arr(
                    state
                        .pubs
                        .iter()
                        .map(|p| p.as_ref().map_or(Json::Null, |p| Json::from(point_hex(p)))),
                ),
            ),
            (
                "joint",
                state
                    .joint
                    .as_ref()
                    .map_or(Json::Null, |j| Json::from(point_hex(j))),
            ),
            (
                "deck",
                state
                    .deck
                    .as_ref()
                    .map(|d| Json::from(hex_encode(&deck::deck_encode(d))))
                    .unwrap_or(Json::Null),
            ),
            ("shuffled", Json::arr(state.shuffled.iter().copied())),
            ("folded", Json::arr(state.folded.iter().copied())),
            ("mucked", Json::arr(state.mucked.iter().copied())),
            ("withheld", Json::arr(state.withheld.iter().copied())),
            ("satOut", Json::arr(state.sat_out.iter().copied())),
            ("unseated", Json::arr(state.unseated.iter().copied())),
            (
                "tokens",
                Json::arr(state.tokens.iter().map(|((s_, p), t)| {
                    Json::obj([
                        ("seat", Json::from(*s_)),
                        ("pos", Json::Int(*p as i64)),
                        ("token", Json::from(point_hex(t))),
                    ])
                })),
            ),
            (
                "revealed",
                Json::arr(state.revealed.iter().map(|(p, c)| {
                    Json::obj([
                        ("pos", Json::Int(*p as i64)),
                        ("card", Json::Int(*c as i64)),
                    ])
                })),
            ),
            (
                "calls",
                Json::arr(state.calls.iter().map(|c| Json::from(mine_core::hex(c)))),
            ),
        ];
        if let Some(r) = &state.bets {
            o.push((
                "bets",
                Json::obj([
                    ("bet", chips_arr(&r.bet)),
                    ("stack", chips_arr(&r.stack)),
                    ("folded", Json::arr(r.folded.iter().copied())),
                    ("toAct", r.to_act.map(Json::from).unwrap_or(Json::Null)),
                    ("minRaise", Json::from(r.min_raise.to_string())),
                    ("bigBlind", Json::from(r.big_blind.to_string())),
                    ("raises", Json::from(r.raises)),
                    (
                        "acted",
                        Json::arr(r.acted.iter().map(|a| a.map_or(Json::Null, Json::from))),
                    ),
                ]),
            ));
        }
        o.push(("turn", state.turn.map(Json::from).unwrap_or(Json::Null)));
        o.push((
            "stacksAfterStreet",
            state
                .stacks_after_street
                .as_ref()
                .map_or(Json::Null, |s| chips_arr(s)),
        ));
        let l = &state.limits;
        o.push((
            "limits",
            Json::obj([
                ("keyMs", Json::Int(l.key_ms)),
                ("shuffleMs", Json::Int(l.shuffle_ms)),
                ("tokenMs", Json::Int(l.token_ms)),
                ("actMs", Json::Int(l.act_ms)),
                ("showMs", Json::Int(l.show_ms)),
                ("callMax", Json::from(l.call_max)),
            ]),
        ));
        if let Some(t) = &state.terminal {
            o.push((
                "terminal",
                Json::obj([
                    ("cause", Json::from(t.end.tag())),
                    ("pot", Json::from(t.settlement.pot.to_string())),
                    ("weights", chips_arr(&t.settlement.weights)),
                    ("potShares", chips_arr(&t.settlement.pot_shares)),
                    ("gross", chips_arr(&t.settlement.gross)),
                ]),
            ));
        }
        let ctx = &state.ctx;
        o.push((
            "ctx",
            Json::obj([
                ("chainId", Json::from(mine_core::hex(&ctx.chain_id))),
                ("rulesHash", Json::from(mine_core::hex(&ctx.rules_hash))),
                ("table", Json::Int(ctx.table as i64)),
                ("hand", Json::Int(ctx.hand as i64)),
                (
                    "roster",
                    Json::arr(ctx.roster.iter().map(|k| Json::from(mine_core::hex(k)))),
                ),
            ]),
        ));
        Json::obj(o)
    }
}

fn chips_of(j: &Json) -> Option<Chips> {
    j.as_str()?.parse().ok()
}

fn chips_vec(j: &Json, n: usize) -> Option<Vec<Chips>> {
    let a = j.as_arr()?;
    (a.len() == n).then_some(())?;
    a.iter().map(chips_of).collect()
}

fn bools_vec(j: &Json, n: usize) -> Option<Vec<bool>> {
    let a = j.as_arr()?;
    (a.len() == n).then_some(())?;
    a.iter().map(Json::as_bool).collect()
}

/// `state_json` read back. None for a JSON this game does not write.
pub fn state_from_json(j: &Json) -> Option<RingState> {
    let ctx_j = j.get("ctx")?;
    let roster: Vec<Hash> = ctx_j
        .get("roster")?
        .as_arr()?
        .iter()
        .map(|k| hex32(k.as_str()?).ok())
        .collect::<Option<Vec<_>>>()?;
    let n = roster.len();
    if !(2..=MAX_SEATS).contains(&n) {
        return None;
    }
    let ctx = Context {
        chain_id: hex32(ctx_j.get("chainId")?.as_str()?).ok()?,
        rules_hash: hex32(ctx_j.get("rulesHash")?.as_str()?).ok()?,
        table: u64::try_from(ctx_j.get("table")?.as_int()?).ok()?,
        hand: u64::try_from(ctx_j.get("hand")?.as_int()?).ok()?,
        roster,
    };
    let h = hex32(j.get("h")?.as_str()?).ok()?;
    let phase = Phase::from_tag(j.get("phase")?.as_str()?, n)?;
    if phase == Phase::Keys && h != ctx.h0() {
        return None;
    }
    let lim = j.get("limits")?;
    let int = |k: &str| lim.get(k)?.as_int();
    let limits = Limits {
        key_ms: int("keyMs")?,
        shuffle_ms: int("shuffleMs")?,
        token_ms: int("tokenMs")?,
        act_ms: int("actMs")?,
        show_ms: int("showMs")?,
        call_max: usize::try_from(int("callMax")?).ok()?,
    };
    let point = |p: &Json| -> Option<Option<G1>> {
        match p {
            Json::Null => Some(None),
            Json::Str(s) => Some(Some(group::point_decode(&unhex(s).ok()?).ok()?)),
            _ => None,
        }
    };
    let pubs: Vec<Option<G1>> = j
        .get("pubs")?
        .as_arr()?
        .iter()
        .map(point)
        .collect::<Option<_>>()?;
    if pubs.len() != n {
        return None;
    }
    let joint = point(j.get("joint")?)?;
    let deck = match j.get("deck")? {
        Json::Null => None,
        Json::Str(s) => Some(Box::new(deck::deck_decode(&unhex(s).ok()?).ok()?)),
        _ => return None,
    };
    let mut tokens = BTreeMap::new();
    for t in j.get("tokens")?.as_arr()? {
        let seat = usize::try_from(t.get("seat")?.as_int()?).ok()?;
        let pos = u8::try_from(t.get("pos")?.as_int()?).ok()?;
        let token = group::point_decode(&unhex(t.get("token")?.as_str()?).ok()?).ok()?;
        if seat >= n || tokens.insert((seat, pos), token).is_some() {
            return None;
        }
    }
    let mut revealed = BTreeMap::new();
    for r in j.get("revealed")?.as_arr()? {
        let pos = u8::try_from(r.get("pos")?.as_int()?).ok()?;
        let card = u8::try_from(r.get("card")?.as_int()?).ok()?;
        if card as usize >= CARDS || revealed.insert(pos, card).is_some() {
            return None;
        }
    }
    let bets = match j.get("bets") {
        None | Some(Json::Null) => None,
        Some(b) => Some(Round {
            bet: chips_vec(b.get("bet")?, n)?,
            stack: chips_vec(b.get("stack")?, n)?,
            folded: bools_vec(b.get("folded")?, n)?,
            to_act: match b.get("toAct")? {
                Json::Null => None,
                v => Some(usize::try_from(v.as_int()?).ok().filter(|s| *s < n)?),
            },
            min_raise: chips_of(b.get("minRaise")?)?,
            big_blind: chips_of(b.get("bigBlind")?)?,
            raises: u32::try_from(b.get("raises")?.as_int()?).ok()?,
            acted: {
                let a = b.get("acted")?.as_arr()?;
                (a.len() == n).then_some(())?;
                a.iter()
                    .map(|v| match v {
                        Json::Null => Some(None),
                        v => Some(Some(u32::try_from(v.as_int()?).ok()?)),
                    })
                    .collect::<Option<Vec<_>>>()?
            },
        }),
    };
    let turn = match j.get("turn")? {
        Json::Null => None,
        v => Some(usize::try_from(v.as_int()?).ok().filter(|s| *s < n)?),
    };
    let stacks_after_street = match j.get("stacksAfterStreet")? {
        Json::Null => None,
        v => Some(chips_vec(v, n)?),
    };
    let calls: Vec<Hash> = j
        .get("calls")?
        .as_arr()?
        .iter()
        .map(|c| hex32(c.as_str()?).ok())
        .collect::<Option<Vec<_>>>()?;
    let terminal = match j.get("terminal") {
        None | Some(Json::Null) => None,
        Some(t) => Some(Terminal {
            end: End::from_tag(t.get("cause")?.as_str()?)?,
            settlement: Settlement {
                pot: chips_of(t.get("pot")?)?,
                weights: chips_vec(t.get("weights")?, n)?,
                pot_shares: chips_vec(t.get("potShares")?, n)?,
                gross: chips_vec(t.get("gross")?, n)?,
            },
        }),
    };
    let button = usize::try_from(j.get("button")?.as_int()?).ok()?;
    if button >= n {
        return None;
    }
    Some(RingState {
        ctx,
        h,
        phase,
        button,
        pubs,
        joint,
        deck,
        shuffled: bools_vec(j.get("shuffled")?, n)?,
        tokens,
        revealed,
        bets,
        turn,
        stacks_after_street,
        committed: chips_vec(j.get("committed")?, n)?,
        folded: bools_vec(j.get("folded")?, n)?,
        mucked: bools_vec(j.get("mucked")?, n)?,
        withheld: bools_vec(j.get("withheld")?, n)?,
        sat_out: bools_vec(j.get("satOut")?, n)?,
        unseated: bools_vec(j.get("unseated")?, n)?,
        calls,
        terminal,
        buy_in: chips_of(j.get("buyIn")?)?,
        sb: chips_of(j.get("sb")?)?,
        bb: chips_of(j.get("bb")?)?,
        limits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board_state(n: usize, committed: Vec<Chips>, folded: Vec<bool>) -> RingState {
        let buy_in = 1_000;
        let sb = 5;
        let bb = 10;
        let stacks: Vec<Chips> = committed.iter().map(|&c| buy_in - c).collect();
        let ctx = Context {
            chain_id: [1u8; 32],
            rules_hash: [2u8; 32],
            table: 7,
            hand: 1,
            roster: (0..n).map(|i| [i as u8 + 1; 32]).collect(),
        };
        let h = ctx.h0();
        RingState {
            ctx,
            h,
            phase: Phase::Board(1),
            button: 0,
            pubs: vec![None; n],
            joint: None,
            deck: None,
            shuffled: vec![true; n],
            tokens: BTreeMap::new(),
            revealed: BTreeMap::new(),
            bets: None,
            turn: None,
            stacks_after_street: Some(stacks),
            committed,
            folded,
            mucked: vec![false; n],
            withheld: vec![false; n],
            sat_out: vec![false; n],
            unseated: vec![false; n],
            calls: Vec::new(),
            terminal: None,
            buy_in,
            sb,
            bb,
            limits: Limits::default(),
        }
    }

    #[test]
    fn in_hand_withholder_forfeits_its_stake_in_the_hand_and_is_sat_out() {
        let mut s = board_state(4, vec![50, 50, 50, 0], vec![false, false, false, true]);
        s.concede(&[2]);
        let t = s.terminal.as_ref().expect("hand ends on withheld board token");
        assert_eq!(t.end, End::Withheld);
        assert!(s.withheld[2]);
        assert!(s.sat_out[2], "in-hand withholder is marked sat out");
        assert!(!s.unseated[2], "in-hand withholder is sat out, not unseated");
        // Seat 2 loses only its 50 committed stake, keeping its 950 uncommitted stack.
        assert_eq!(t.settlement.gross[2], 950);
        assert_eq!(t.settlement.gross[3], 1_000);
        assert_eq!(t.settlement.gross[0], 950 + 75);
        assert_eq!(t.settlement.gross[1], 950 + 75);
        assert_eq!(t.settlement.pot, 150);
        // State JSON round-trips `satOut` and `unseated`.
        let back = state_from_json(&PokerSix::default().state_json(&s)).expect("round trips");
        assert_eq!(back.sat_out, s.sat_out);
        assert_eq!(back.unseated, s.unseated);
    }

    #[test]
    fn folded_withholder_pays_ten_big_blinds_and_is_unseated_never_whole_stack() {
        let mut s = board_state(4, vec![50, 50, 50, 0], vec![false, false, false, true]);
        s.concede(&[3]);
        let t = s.terminal.as_ref().expect("hand ends on withheld board token");
        assert_eq!(t.end, End::Withheld);
        assert!(s.withheld[3]);
        assert!(s.unseated[3], "folded withholder is marked unseated");
        assert!(!s.sat_out[3], "folded withholder is unseated, not sat out");
        // Seat 3 pays 10 BB = 100 to the pot, keeping 900 (never forfeits its whole stack).
        assert_eq!(t.settlement.gross[3], 900);
        assert_eq!(t.settlement.pot, 150 + 100);
        assert_eq!(t.settlement.weights, vec![50, 50, 50, 100]);
        assert_eq!(t.settlement.gross.iter().sum::<Chips>(), 4_000);
        // Remaining 3 live seats share 250 = 84, 83, 83 clockwise from first_after_button (1).
        assert_eq!(t.settlement.pot_shares, vec![83, 84, 83, 0]);
        let back = state_from_json(&PokerSix::default().state_json(&s)).expect("round trips");
        assert_eq!(back.sat_out, s.sat_out);
        assert_eq!(back.unseated, s.unseated);
    }

    #[test]
    fn folded_withholder_with_less_than_ten_big_blinds_pays_its_remaining_stack() {
        let mut s = board_state(3, vec![950, 950, 950], vec![false, false, true]);
        s.concede(&[2]);
        let t = s.terminal.as_ref().expect("hand ends on withheld board token");
        assert!(s.withheld[2] && s.unseated[2] && !s.sat_out[2]);
        // Only 50 (< 10 * 10 = 100) remained behind: pays that 50 to the pot.
        assert_eq!(t.settlement.gross[2], 0);
        assert_eq!(t.settlement.pot, 2_850 + 50);
        assert_eq!(t.settlement.weights, vec![950, 950, 1_000]);
        assert_eq!(t.settlement.gross, vec![50 + 1_450, 50 + 1_450, 0]);
        assert_eq!(t.settlement.gross.iter().sum::<Chips>(), 3_000);
    }

    #[test]
    fn big_blind_withholding_holes_forfeits_its_entire_big_blind_and_is_sat_out() {
        let mut s = board_state(3, vec![0, 5, 10], vec![false, false, false]);
        s.phase = Phase::Holes;
        s.concede(&[2]);
        let t = s.terminal.as_ref().expect("hand ends on withheld hole token");
        assert!(s.withheld[2] && s.sat_out[2] && !s.unseated[2]);
        // BB forfeits its full 10 blind (not just the 5 matched against SB) and keeps 990.
        assert_eq!(t.settlement.gross[2], 990);
        assert_eq!(t.settlement.pot, 15);
        assert_eq!(t.settlement.weights, vec![0, 5, 10]);
        assert_eq!(t.settlement.gross.iter().sum::<Chips>(), 3_000);
    }
}
