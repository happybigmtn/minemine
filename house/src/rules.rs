//! The game-definition interface (`docs/build/HOUSE-API.md`, "Adding a game"): what a casino game
//! is to the kernel. A new game is a catalogue and a pure rules module implementing [`Game`],
//! added to the registry (`games::REGISTRY`) and switched on by its kernel flag. Nothing in the
//! kernel, the house layer, the gateway or the light client changes for it.
//!
//! A game's rules are pure functions. They hold no randomness: every outcome is drawn by the
//! step that reveals it, through the [`Draws`] the house layer hands them, from that step's seed.
//! They hold no money: they say what each bet returns, what the book may at worst win, and the
//! exact expected cost of what is at risk, and the kernel does the rest.
//!
//! - **The catalogue** ([`Game::catalogue`]): each bet's id, its top return and its exact C per
//!   unit staked. No bet may return more than 1,000 times its stake (`TOP_RETURN`); a bet above
//!   100 times holds its book to A1 at 0.5%.
//! - **A round of one draw** gives [`Game::outcomes`] (one of each class an outcome can be),
//!   [`Game::draw`] and [`Game::settle`]; the worst case, the charges and the round itself follow
//!   from them by default.
//! - **A round of many steps** also gives [`Game::worst`] (every path's most stake and profit,
//!   reserved at acceptance), [`Game::open`] and [`Game::act`] for its steps, [`Game::raise`] for
//!   a choice that adds to the stake, and its timeout rule ([`Game::decision_ms`],
//!   [`Game::timeout`]).
//! - **A shared round** ([`Game::sharing`]): any number of books join one round in a window and
//!   watch one outcome; they are one exposure.
//! - **A shared ladder** (`Sharing::Ladder`, Crash): books join one round in a window, then it
//!   climbs one rung a block ([`Game::rung`], [`Game::top`]); each book leaves at its automatic
//!   rung ([`Game::leaves_at`]) or by a step-off, and settles on [`ladder_outcome`] by
//!   [`Game::settle`]. [`Game::outcomes`] are the ladder's ends; the game also supplies its
//!   intermediate shared-exposure cases when books can settle before the end.
//! - **A jackpot pool** ([`Game::jackpot`]): the game declares its pool's terms (the feed on top
//!   of each stake, the reserve's share, the must-hit ceiling, the most a new pool starts at, the
//!   end rule) and, if it has one, which outcomes light it ([`Game::lights`]). The kernel holds the
//!   pool apart from the house; the house layer draws the must-hit chance at the step that settles
//!   each book (`mine_kernel::jackpot`).
//! - **Lightning** ([`Game::tempers`], [`Game::temper`]; `docs/design/LIGHTNING.md`): the game
//!   publishes one or more tables of multiples ([`Lightning`]: a chance that a round is struck and
//!   the multiples a strike carries, with their weights) and says which table each bet kind plays
//!   under, if any. A bet kind is a temper (CALM, STRUCK, STORM), so a book may hold bets of
//!   several tempers, and a per-book choice is a book of one temper. Each table's strike is drawn
//!   from the round's first seed, apart from every draw of the outcome, by the house layer
//!   (`draw::strike`); a struck round multiplies the return of every bet of that table that wins
//!   (returns more than its stake). The quote reserves the struck worst case, and the 1,000x cap
//!   on a bet's top return applies after the largest multiple (`round::check`, `lightning_ok`).
//!   The game's catalogue states each bet's C with the strike; `tests/support/lightning.rs` works
//!   it out exactly for a par sheet.

use crate::draw::Draws;
use crate::games::Bet;
use mine_edge_rules::law::Frac;
use mine_kernel::{GameId, PoolTerms};

/// One row of a game's catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The bet's id.
    pub kind: u64,
    /// Its label.
    pub label: String,
    /// Its short name.
    pub mnemonic: String,
    /// Its par-sheet row.
    pub wager: &'static str,
    /// What its best win pays to one staked, `b` of `b:1`: its top return is `b + 1`.
    pub pays: u128,
    /// Its payout exactly, `(n, d)` for `n:d`, where it is not a whole `pays:1` (Craps' 7:6);
    /// `None` where `pays` says it.
    pub ratio: Option<(u128, u128)>,
    /// Half back on a tie (Dragon Tiger's mains).
    pub half_on_tie: bool,
    /// C per unit staked, exactly: the EDGE one MINE on it earns.
    pub edge: Frac,
    /// Whether it can be taken down before it is decided.
    pub removable: bool,
}

/// C to credit: `amount` at risk at `edge` per unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charge {
    /// What is at risk.
    pub amount: u128,
    /// C per unit of it.
    pub edge: Frac,
}

/// A book's worst case, reserved at acceptance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Worst {
    /// The most its stake may grow to by the player's choices.
    pub most_stake: u128,
    /// The most profit it can win over every path.
    pub max_profit: u128,
}

/// What a step of a round came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The round is decided.
    Done {
        /// What was drawn and shown, as bytes.
        outcome: Vec<u8>,
        /// What each bet returns, the stake included, in the book's order.
        returns: Vec<u128>,
    },
    /// The round goes on: what is shown so far, and C on what is at risk at the next step.
    Open {
        /// Everything the round has shown, as bytes: its only state. No future outcome is in
        /// it; the next step draws its own.
        shown: Vec<u8>,
        /// C to credit for the next step.
        charges: Vec<Charge>,
    },
}

/// What a round waiting for a choice does when its time runs out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timeout {
    /// It waits: nothing is decided until the player moves (Craps' bets stay up).
    Wait,
    /// This choice is made for the player (Blackjack stands; a ladder cashes out). It must add
    /// nothing to the stake.
    Choose(u8),
}

/// How a game's books meet its rounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    /// Each book is its own round.
    Alone,
    /// Books join one round for `window_ms` from its first, then everyone watches one outcome.
    Shared {
        /// How long a shared round takes books.
        window_ms: u64,
    },
    /// A shared ladder: its next window opens when the preceding ladder ends. It closes after
    /// `window_ms` if it has a book, or `idle_ms` after the first book if it was empty then.
    /// At genesis it waits for the first book. The ladder climbs one rung a block, each drawn
    /// from the seed of the view after the block before ([`Game::rung`]). A book settles when its
    /// stakes are decided, by [`Game::leaves_after`], or when the ladder falls. A step-off
    /// (`houseAct` 0) counts at the rung it stands on when it lands. Every book of the round is
    /// one exposure, as for `Shared`.
    Ladder {
        /// How long a ladder takes books before it climbs.
        window_ms: u64,
        /// How long an empty window takes books after its first book.
        idle_ms: u64,
    },
}

/// A ladder book's outcome, as its record keeps it: the rung the ladder fell at, then the rung
/// the book stepped off at by hand, two bytes each, big-endian, [`LADDER_NONE`] for none (it had
/// not fallen when the book left; the book did not step off by hand).
pub fn ladder_outcome(fell: Option<u32>, off: Option<u32>) -> Vec<u8> {
    let two = |x: Option<u32>| {
        let v = x.map_or(LADDER_NONE, |v| v.min(u32::from(LADDER_NONE - 1)) as u16);
        v.to_be_bytes()
    };
    [two(fell), two(off)].concat()
}

/// A ladder outcome read back: the rung it fell at and the rung stepped off at, `None` for none.
pub fn ladder_read(outcome: &[u8]) -> Option<(Option<u32>, Option<u32>)> {
    let [a, b, c, d] = *outcome else {
        return None;
    };
    let one = |v: u16| (v != LADDER_NONE).then_some(u32::from(v));
    Some((
        one(u16::from_be_bytes([a, b])),
        one(u16::from_be_bytes([c, d])),
    ))
}

/// "None" in a ladder outcome.
pub const LADDER_NONE: u16 = 0xFFFF;

/// A table of multiples for lightning (`docs/design/LIGHTNING.md`): with chance
/// `chance.0 / chance.1` a round is struck, and a struck round carries one of `multiples`, each
/// `(multiple, weight)` drawn with chance `weight / (sum of the weights)`. A round that is not
/// struck is the 1x; every multiple a strike carries is a whole number from 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lightning {
    /// The chance a round is struck: numerator, then denominator (0 < num < den).
    pub chance: (u32, u32),
    /// Each multiple a strike may carry, from 2, and its weight, above zero.
    pub multiples: &'static [(u32, u32)],
}

impl Lightning {
    /// The largest multiple a strike may carry: what the struck worst case is reserved at.
    pub fn largest(&self) -> u32 {
        self.multiples.iter().map(|m| m.0).max().unwrap_or(1)
    }

    /// The sum of the weights.
    pub fn weight(&self) -> u64 {
        self.multiples.iter().map(|m| u64::from(m.1)).sum()
    }

    /// The table's mean multiple over every round, struck or not, exactly:
    /// `E = 1 - q + q x (the multiples' mean)`, as a fraction. A game that keeps a bet's expected
    /// return divides its pay by this.
    pub fn mean(&self) -> Frac {
        let (q, d) = (u128::from(self.chance.0), u128::from(self.chance.1));
        let w = u128::from(self.weight());
        let sum: u128 = self
            .multiples
            .iter()
            .map(|(m, x)| u128::from(*m) * u128::from(*x))
            .sum();
        // (d - q) / d + (q / d) x (sum / w) = ((d - q) w + q sum) / (d w)
        Frac {
            num: (d - q) * w + q * sum,
            den: d * w,
        }
    }

    /// Whether the table is one a game may publish: a chance strictly between 0 and 1, at least
    /// one multiple, each from 2 and each weight above zero.
    pub fn well_formed(&self) -> bool {
        let (q, d) = self.chance;
        0 < q
            && q < d
            && !self.multiples.is_empty()
            && self.multiples.len() <= 64
            && self.multiples.iter().all(|(m, w)| *m >= 2 && *w > 0)
    }
}

/// The most lightning tables a game may publish: a round's leaf writes its strikes, one per
/// table, behind a count of one byte (`state::write_strike`), so a game with more could open
/// rounds whose leaves do not decode.
pub const MAX_TEMPERS: usize = u8::MAX as usize;

/// Whether a bet that returns `back` on an amount of `amount` wins, for lightning: it returns more
/// than its amount as booked. A push, a half back or a loss is not helped by a strike. The one
/// rule settlement, the worst case and the par sheets' expected cost share.
pub fn wins(amount: u128, back: u128) -> bool {
    back > amount
}

/// A casino game: its catalogue and its pure rules.
pub trait Game: Sync {
    /// Its number: `mine_kernel::house::CASINO_FIRST` and up, one kernel flag each.
    fn id(&self) -> GameId;

    /// Its name.
    fn name(&self) -> &'static str;

    /// Its catalogue, in id order.
    fn catalogue(&self) -> Vec<Entry>;

    /// Whether its books share rounds.
    fn sharing(&self) -> Sharing {
        Sharing::Alone
    }

    /// One outcome of each class a round of one draw can come to: what a book's return can
    /// depend on. Its worst case is the most over these.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        Vec::new()
    }

    /// The one draw of a round of one draw.
    fn draw(&self, _draws: &mut Draws) -> Vec<u8> {
        Vec::new()
    }

    /// What each bet returns, the stake included, on a drawn outcome: the rule, with the outcome
    /// as its input. `None` if the outcome is not one this game draws.
    fn settle(&self, _bets: &[Bet], _outcome: &[u8]) -> Option<Vec<u128>> {
        None
    }

    /// The book's worst case. By default, a round of one draw: its stake, and the most it wins
    /// over [`Game::outcomes`] (correlated bets netted).
    fn worst(&self, bets: &[Bet]) -> Option<Worst> {
        let stake = bets
            .iter()
            .try_fold(0u128, |a, b| a.checked_add(b.amount))?;
        let mut max_profit = 0;
        for outcome in self.outcomes() {
            let returns = self.settle(bets, &outcome)?;
            let gross = returns.iter().try_fold(0u128, |a, r| a.checked_add(*r))?;
            max_profit = max_profit.max(gross.saturating_sub(stake));
        }
        Some(Worst {
            most_stake: stake,
            max_profit,
        })
    }

    /// C credited at acceptance. By default each bet's stake at its catalogue edge: the whole
    /// expected cost of a round of one draw, or the first step's on the amount at risk.
    fn charges(&self, bets: &[Bet]) -> Vec<Charge> {
        let cat = self.catalogue();
        bets.iter()
            .filter_map(|b| {
                cat.iter().find(|e| e.kind == b.kind).map(|e| Charge {
                    amount: b.amount,
                    edge: e.edge,
                })
            })
            .collect()
    }

    /// The round's first step, from its draws. By default a round of one draw.
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let outcome = self.draw(draws);
        let returns = self.settle(bets, &outcome)?;
        Some(Step::Done { outcome, returns })
    }

    /// What a choice adds to the stake, or why it is refused now. Every choice a round takes is
    /// checked here when it lands, before its step is drawn.
    fn raise(
        &self,
        _bets: &[Bet],
        _stake: u128,
        _shown: &[u8],
        _choice: u8,
    ) -> Result<u128, &'static str> {
        Err("house/not-now")
    }

    /// Whether a choice puts more of the player's winnings at risk without adding to the stake
    /// (Ridge's PRESS): like a raise, it is taken only from the session key that sent the book or
    /// the account's own key.
    fn presses(&self, _choice: u8) -> bool {
        false
    }

    /// A later step: the choice applied to what is shown, with that step's draws.
    fn act(
        &self,
        _bets: &[Bet],
        _stake: u128,
        _shown: &[u8],
        _choice: u8,
        _draws: &mut Draws,
    ) -> Option<Step> {
        None
    }

    /// How long a round waits for a choice, from the block its step was drawn in; zero for no
    /// limit.
    fn decision_ms(&self) -> u64 {
        0
    }

    /// How long a round that has shown `shown` waits for its next choice: by default
    /// [`Game::decision_ms`]. A game whose next step must come at once (a step that only lets the
    /// C of a choice be credited before the round ends) says so here.
    fn wait_ms(&self, _bets: &[Bet], _shown: &[u8]) -> u64 {
        self.decision_ms()
    }

    /// The timeout rule: what a round does when its time for a choice runs out.
    fn timeout(&self, _bets: &[Bet], _shown: &[u8]) -> Timeout {
        Timeout::Wait
    }

    /// Its jackpot pool's terms, if it has one: fixed for the pool's life, and given to the
    /// kernel once. Every book of the game then pays the feed on top of its stake; the feed earns
    /// no EDGE and the catalogue's C is on the stake alone.
    fn jackpot(&self) -> Option<PoolTerms> {
        None
    }

    /// A ladder's rung `n` (1 and up): whether it holds, drawn from the draws of the block that
    /// reveals it, conditional on rung `n - 1` having held. `None` above the top.
    fn rung(&self, _n: u32, _draws: &mut Draws) -> Option<bool> {
        None
    }

    /// A ladder's top rung: a book still on it there steps off there.
    fn top(&self) -> u32 {
        0
    }

    /// The rung at which a ladder book has left by itself: its highest automatic step-off.
    fn leaves_at(&self, _bets: &[Bet]) -> u32 {
        0
    }

    /// Whether a ladder book has a stake that can be stepped off by hand.
    fn can_step_off(&self, _bets: &[Bet]) -> bool {
        true
    }

    /// The rung at which the whole book can settle after its optional manual step-off.
    fn leaves_after(&self, bets: &[Bet], off: Option<u32>) -> u32 {
        if off.is_some() {
            0
        } else {
            self.leaves_at(bets)
        }
    }

    /// Additional shared-exposure cases for payments made before the final outcome. The entries
    /// are ordered consistently across books, and each includes the book's unresolved stake.
    fn shared_prefix_returns(&self, _bets: &[Bet]) -> Option<Vec<u128>> {
        Some(Vec::new())
    }

    /// Whether a decided outcome lights the game's pool by its rules: the book that shows it wins
    /// the pool outright, whatever the must-hit draw. Its chance is part of the game's law and of
    /// its par sheet.
    fn lights(&self, _bets: &[Bet], _outcome: &[u8]) -> bool {
        false
    }

    /// Its lightning tables, if it has any (`docs/design/LIGHTNING.md`): the tempers its bets may
    /// play under, by place. Each is drawn for every round of the game, apart from the outcome,
    /// whatever the book holds.
    fn tempers(&self) -> &'static [Lightning] {
        &[]
    }

    /// The table a bet kind plays under: its place in [`Game::tempers`], or `None` for a calm bet
    /// that a strike never touches.
    fn temper(&self, _kind: u64) -> Option<usize> {
        None
    }

    /// Whether its rounds are **hands** (Ridge, a shooter's hand): a later book of the same
    /// account may join a hand in progress, and from then every roll of the hand is drawn once,
    /// under the hand, for every open round of it at once (`docs/build/HOUSE-API.md`, "Hands").
    fn hands(&self) -> bool {
        false
    }

    /// Whether `choice` moves the whole hand: every open round of it takes it in the same block,
    /// each from the same draws, those of the hand's number and the hand's event count.
    fn hand_choice(&self, _choice: u8) -> bool {
        false
    }

    /// The event a hand's choice comes to, from the hand's draws: what every round of the hand
    /// shows for it (Ridge's ROLL: the dice). It is the same draw each round's own step makes.
    fn hand_event(&self, _choice: u8, _draws: &mut Draws) -> Option<u8> {
        None
    }

    /// Whether a hand whose events so far are `events` is over: it takes no more books, and its
    /// rounds are all decided (Ridge: a seven-out).
    fn hand_over(&self, _events: &[u8]) -> bool {
        true
    }

    /// A book joining a hand whose events so far are `events`: the joined round's first `shown`,
    /// or why the book may not join it now. The round draws nothing at acceptance; it waits for
    /// the hand's next choice.
    fn join(&self, _bets: &[Bet], _events: &[u8]) -> Result<Vec<u8>, &'static str> {
        Err("house/not-now")
    }
}

/// Whether a game's lightning is one the house takes (`docs/design/LIGHTNING.md`, "The limits"):
/// every table well formed, every bet's temper one of the game's tables, no lightning on a shared
/// ladder, and no bet whose top return passes `TOP_RETURN` once multiplied by its table's largest
/// multiple. A game that breaks it has its books refused (`round::check`); the registry's test
/// holds every game of the build to it.
pub fn lightning_ok(g: &dyn Game) -> Result<(), &'static str> {
    let tempers = g.tempers();
    if tempers.len() > MAX_TEMPERS || !tempers.iter().all(Lightning::well_formed) {
        return Err("house/lightning");
    }
    for e in g.catalogue() {
        let Some(t) = g.temper(e.kind) else {
            continue;
        };
        let l = tempers.get(t).ok_or("house/lightning")?;
        if matches!(g.sharing(), Sharing::Ladder { .. }) {
            return Err("house/lightning");
        }
        if top_struck(e.pays, l) > mine_kernel::house::TOP_RETURN {
            return Err("house/top-return");
        }
    }
    Ok(())
}

/// A bet's top return as a multiple of its stake once struck at its table's largest multiple:
/// `(pays + 1) x largest`, saturating.
pub fn top_struck(pays: u128, l: &Lightning) -> u128 {
    pays.saturating_add(1)
        .saturating_mul(u128::from(l.largest()))
}
