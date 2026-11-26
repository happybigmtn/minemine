//! The casino layer's state and what it does in a block, beside the table layer's (`mine-table`)
//! and in the same order. It runs any game of its registry (`rules::Game`) the same way:
//!
//! 1. [`Houses::begin`]: rounds the kernel no longer holds are dropped; a shared round whose
//!    window has closed waits for its seed; every round whose seed has arrived draws its step from
//!    that seed alone, by its game's rules. A round that ends hands the kernel its return
//!    (`TableInput::HouseSettle`); one that goes on hands it the step (`TableInput::HouseStep`,
//!    C on what is now at risk) and waits for the player's choice; a round whose time for a
//!    choice ran out takes its game's timeout rule.
//! 2. [`Houses::prepare`] for each `HouseBet`: the book is checked and quoted (its worst case, and
//!    for a shared round what it returns on each outcome, from which the kernel works out the
//!    round's exposure over the books it accepts), and the node hands the kernel the
//!    `TxBody::HouseBet` it returns, signed as the bet was. [`Houses::act`] for a `HouseAct`: the
//!    choice is checked by the game's rules and waits for the seed of the view after its block;
//!    a choice that adds to the stake gives the node a `TableInput::HouseRaise` for the kernel.
//! 3. The node applies the block to the kernel, then calls [`Houses::after`] with what the kernel
//!    refused and the kernel's effects: an accepted book opens its round, an accepted step waits
//!    for a choice, a settlement goes into the account's leaf.
//!
//! 4. Jackpot pools: a game whose rules declare a pool has it opened in the kernel
//!    (`TableInput::HousePool`) at the first block; each settling book that fed it carries its
//!    must-hit draw (`mine_kernel::JackpotDraw`), drawn from the settling step's seed with the
//!    pool run ahead of the kernel through the block; a game that ended (its flag off, no book
//!    open) pays its pool out by its rule, a draw from the seed of a view after the end was due.
//! 5. The social layer: an account's presence (the game of its last accepted book, and when), and
//!    gifts of glow between two accounts present at the same casino game ([`Houses::glow`]).
//!
//! Money never passes through here: the kernel holds the stake, refuses a return over the stake
//! and the frozen maximum profit, pays from house cash or the queue, and issues the EDGE.
//! Nothing here holds a future outcome: a round's leaf has only what it has shown.

use crate::codec::{Reader, Writer};
use crate::draw::Draws;
use crate::games::{self, Bet, Registry};
use crate::round::{self, Quote, Settled};
use crate::rules::{self, Sharing, Step, Timeout};
use mine_core::Hash;
use mine_kernel::jackpot;
use mine_kernel::{
    AccountId, Effect, GameId, Item, JackpotDraw, JackpotPool, State as Kernel, TableInput, TxBody,
};
use mine_table::{Ctx, SeedId};
use std::collections::{BTreeMap, BTreeSet};

/// How many settled rounds an account's record keeps, newest first.
pub const RECENT: usize = 8;

/// The step number of a book's jackpot draw: apart from every step its game draws, so that the
/// draw is the settling step's seed's and no game's own.
pub const JACKPOT_STEP: u32 = u32::MAX;

/// The round number an ending pool's final draw is drawn under (with the game's number as the
/// step): no book carries it (the kernel refuses `u64::MAX` for a book).
pub const END_ROUND: u64 = u64::MAX;

/// How long after its last accepted or settled book an account is present at its game, for a
/// gift of glow and for the wisps (`docs/design/CASINO-WORLD.md` 7.2: a wisp fades over about
/// two minutes).
pub const PRESENT_MS: u64 = 120_000;

/// How many gifts of glow an account's inbox keeps, newest first.
pub const INBOX: usize = 8;

/// The tag a transfer of MINE carries to be a tip at a casino game: this bit and the game's
/// number (`docs/build/HOUSE-API.md`, "The social layer"). A heat's tip carries the heat's number,
/// which never reaches it. The kernel ignores every tag; the gateway streams a tip so tagged.
pub const TIP_TAG: u64 = 1 << 63;

/// The tag of a tip at casino game `game`.
pub fn tip_tag(game: GameId) -> u64 {
    TIP_TAG | u64::from(game.0)
}

/// The casino game a transfer's tag names as a tip, if any.
pub fn tip_game(tag: u64) -> Option<GameId> {
    (tag & TIP_TAG != 0 && tag >> 32 == TIP_TAG >> 32).then_some(GameId(tag as u32))
}

/// A gift of glow (`docs/build/HOUSE-API.md`, "The social layer"): free, moving no MINE, from one
/// account to another both present at the same casino game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HouseGlow {
    /// The receiver.
    pub to: AccountId,
    /// The casino game both are present at.
    pub game: GameId,
    /// A number the sender chooses, above that of its last gift to the same receiver (the page
    /// sends the time in milliseconds): a gift carries nonce 0, and a `seq` not above the pair's
    /// last is refused `house/glow-again`, so the same signed gift never counts twice.
    pub seq: u64,
}

/// Where an account is in the casino: the game of its last accepted book, and when.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    /// The game of its last accepted book.
    pub game: GameId,
    /// The block time that book was accepted at.
    pub accepted_ms: u64,
    /// The height it was accepted at.
    pub accepted_height: u64,
    /// The height a book of it at that game last settled at; zero for none.
    pub settled_height: u64,
    /// The block time of its last book accepted or settled at that game.
    pub seen_ms: u64,
}

/// A gift of glow received, as an account's inbox keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glow {
    /// The giver.
    pub from: AccountId,
    /// The game both were present at.
    pub game: GameId,
    /// The height it landed at.
    pub height: u64,
}

/// The gifts of glow from one account to another, in all: what a bond is derived from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gifts {
    /// How many.
    pub count: u64,
    /// The height of the last.
    pub height: u64,
    /// The last one's `seq`: the next gift from the same giver to the same receiver must carry a
    /// larger one, so that a signed gift (nonce 0) counts once (CASINO-GRILL, `HouseGlow` replay).
    pub seq: u64,
}

/// A player's book: the call (`docs/build/HOUSE-API.md`, "Calls").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HouseBet {
    /// The game.
    pub game: GameId,
    /// The bets, 1 to `games::MOST_BETS`, no id twice.
    pub bets: Vec<Bet>,
    /// The hand it joins, at a game whose rounds are hands (Ridge): an open hand of the same
    /// account, by its number (its first book's round). `None` opens a hand of its own.
    pub hand: Option<u64>,
}

/// A player's choice in an open round: what its game's rules take at a step (a hit, a roll, a
/// cash-out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HouseAct {
    /// The round.
    pub round: u64,
    /// The round's step the choice is for; a shared ladder uses its step-off sequence.
    pub step: u32,
    /// The choice.
    pub action: u8,
}

/// Where an open round stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// It waits for the seed of `target` to draw its next step.
    Seed {
        /// The view whose seed draws the step.
        target: SeedId,
    },
    /// It waits for the player's choice until `deadline_ms`, then takes its game's timeout rule.
    Choose {
        /// The block time from which its timeout rule applies; `u64::MAX` for none.
        deadline_ms: u64,
    },
    /// A book of a shared round: it waits for its round's draw.
    Joining,
    /// Its step was handed to the kernel in this block.
    Stepping,
    /// Its return was handed to the kernel in this block.
    Settling,
    /// The kernel refused its first step or its return: it is returned whole in the next block.
    Broken,
}

/// An open round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    /// Its number, the kernel's too.
    pub id: u64,
    /// Who bet.
    pub account: AccountId,
    /// The game.
    pub game: GameId,
    /// The bets.
    pub bets: Vec<Bet>,
    /// Its quote, as the kernel froze it.
    pub quote: Quote,
    /// Its stake now: the quote's, and every raise the kernel took.
    pub stake: u128,
    /// Where it stands.
    pub stage: Stage,
    /// The height of its bet's block.
    pub height: u64,
    /// The steps drawn so far, or a shared ladder's next step-off sequence.
    pub step: u32,
    /// Everything it has shown (`rules::Step::Open`).
    pub shown: Vec<u8>,
    /// The choice waiting for its step's seed.
    pub choice: Option<u8>,
    /// The shared round it is a book of.
    pub shared: Option<u64>,
    /// The id of the transaction that sent its book: what links a settled record to the book a
    /// device sent (CASINO-GRILL finding 5).
    pub tx: [u8; 32],
    /// What it drew and returns, once decided and until the kernel has paid it.
    pub settled: Option<Settled>,
    /// The session key that sent its book, if one did: only that key, or the account's own
    /// signature, may make a choice that adds to its stake (the money path review, finding 5).
    pub key: Option<AccountId>,
    /// Its strikes, once its first step is drawn: one multiple per table of its game's tempers
    /// (`draw::strikes`), 1 for a table that did not strike; empty for a book with no lightning.
    pub strike: Vec<u32>,
    /// The hand it is a round of, at a game whose rounds are hands: its own number for the book
    /// that opened the hand, the hand's for a book that joined it.
    pub hand: Option<u64>,
}

/// How long a hand with no open round stays: to be joined, if it has not ended, and to be seen.
/// Then it finishes and emits [`HouseEvent::HandFinished`].
pub const HAND_IDLE_MS: u64 = 30_000;

/// Maximum time a Ridge hand may sit idle with open working bets before untouched bets are
/// auto-returned and decided hands are auto-settled (`A20`: 24 hours).
pub const RIDGE_MAX_IDLE_MS: u64 = 86_400_000;

/// A hand (Ridge: a shooter's hand): the rounds of one account that watch the same rolls. Its
/// first book opens it; later books of the account join it; each of its choices that moves the
/// hand (a roll) is drawn once, under the hand's number, for every open round of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hand {
    /// Its number: its first book's round.
    pub id: u64,
    /// Whose hand it is.
    pub account: AccountId,
    /// The game.
    pub game: GameId,
    /// When it began: the block time and height its first book was accepted at. Its first roll
    /// is drawn from the seed of the view after that block; a bonus bet is taken only before it.
    pub began_ms: u64,
    /// The height its first book was accepted at.
    pub began_height: u64,
    /// The block time of the last player activity on this hand (opening, joining a book, or
    /// acting on it). Enforces [`RIDGE_MAX_IDLE_MS`].
    pub last_active_ms: u64,
    /// Its events, in order: every roll of the hand.
    pub events: Vec<u8>,
    /// Its open rounds, in the order they joined.
    pub rounds: Vec<u64>,
    /// The hand's choice waiting for its seed, and the view whose seed draws it.
    pub pending: Option<(SeedId, u8)>,
    /// Whether it is over (a seven-out): no book joins it.
    pub over: bool,
    /// With no open round: the block time it is dropped at.
    pub until_ms: Option<u64>,
}

/// The last sequence a ladder book's step-offs can use; `act` spends it only for a step-off
/// that can be recorded.
const LAST_LADDER_STEP: u32 = u32::MAX - 1;

fn spend_ladder_step(round: &mut Round, step: u32) -> Option<bool> {
    if round.step == u32::MAX || step >= LAST_LADDER_STEP || step < round.step {
        return None;
    }
    let current = step == round.step;
    round.step = step.saturating_add(1);
    Some(current)
}

/// Where a shared round stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joining {
    /// It takes books until a block at or after `until_ms`.
    Open {
        /// The block time its window closes at.
        until_ms: u64,
    },
    /// It takes no more books, and waits for the seed of `target`.
    Seed {
        /// The view whose seed draws it.
        target: SeedId,
    },
    /// A ladder climbing: it waits for the seed of `target` to draw its next rung.
    Climb {
        /// The view whose seed draws the next rung.
        target: SeedId,
    },
    /// A ladder that ended (it fell, or reached its top), kept to be seen until `until_ms`.
    Ended {
        /// The block time from which it is dropped.
        until_ms: u64,
    },
}

/// The current window or climb of a shared ladder, including an empty window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LadderCycle {
    /// The window is empty and waits for its first book.
    Waiting,
    /// The window closes at `until_ms`; its shared round is numbered by its first accepted book.
    Open {
        /// The verified block time at which the window closes.
        until_ms: u64,
        /// The shared round, once a book has been accepted.
        shared: Option<u64>,
    },
    /// This shared round is climbing and takes no further books.
    Climb {
        /// The shared round's number.
        shared: u64,
    },
}

/// How long an ended ladder stays to be seen: every book of it that stepped off can see where
/// the stair ended.
pub const LADDER_SEEN_MS: u64 = 60_000;

/// A round that many books join, everyone watching one outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shared {
    /// Its number: its first book's.
    pub id: u64,
    /// The game.
    pub game: GameId,
    /// Its books, by number.
    pub books: Vec<u64>,
    /// Its exposure as the kernel holds it, worked out from the books the kernel accepted: it
    /// never shrinks while books join.
    pub exposure: u128,
    /// A ladder's rungs held so far (zero for a round of one draw).
    pub rung: u32,
    /// Where it stands.
    pub stage: Joining,
}

/// A settled round, as an account's record keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The round.
    pub id: u64,
    /// The id of the transaction that sent its book.
    pub tx: [u8; 32],
    /// The game.
    pub game: GameId,
    /// The bets.
    pub bets: Vec<Bet>,
    /// What each bet returned, the stake included.
    pub returns: Vec<u128>,
    /// What was drawn (`round::Settled::outcome`).
    pub outcome: Vec<u8>,
    /// The EDGE it earned, whole units.
    pub edge: u128,
    /// Of its profit, what was paid at once.
    pub paid: u128,
    /// Of its profit, what waits in the queue.
    pub queued: u128,
    /// The height it settled at.
    pub height: u64,
    /// What it fed its game's jackpot pool, on top of its stake.
    pub feed: u128,
    /// What it won from that pool: no part of `returns`, and not the house's.
    pub jackpot: u128,
    /// Its round's strikes (`Round::strike`): what the page stages before the outcome and anyone
    /// holding the seed works out again; `returns` already carry them.
    pub strike: Vec<u32>,
}

/// An account's totals at one game: its casino leaf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Rounds settled.
    pub rounds: u64,
    /// All staked.
    pub staked: u128,
    /// All returned, the stake included, paid or queued.
    pub returned: u128,
    /// All the EDGE earned, whole units.
    pub edge: u128,
}

/// A bet prepared in this block, waiting for the kernel's word.
#[derive(Clone, Debug)]
struct Prepared {
    item: usize,
    round: Round,
    until_ms: u64,
}

/// A raise sent in this block, waiting for the kernel's word.
#[derive(Clone, Copy, Debug)]
struct Raising {
    item: usize,
    round: u64,
    amount: u128,
    deadline_ms: u64,
}

/// What the casino layer did in a block, for the gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HouseEvent {
    /// A book was accepted and its round opened.
    Opened {
        /// The round.
        round: u64,
        /// Its account.
        account: AccountId,
        /// Its game.
        game: GameId,
    },
    /// A step of a round was drawn, and it waits for a choice.
    Stepped {
        /// The round.
        round: u64,
        /// Its account.
        account: AccountId,
    },
    /// A round settled.
    Settled {
        /// The round.
        round: u64,
        /// Its account.
        account: AccountId,
        /// Its game.
        game: GameId,
        /// What it won from its game's jackpot pool.
        jackpot: u128,
        /// What it returned, the stake included.
        returned: u128,
        /// The EDGE it earned.
        edge: u128,
        /// Of its profit, what waits in the queue.
        queued: u128,
    },
    /// A round went back whole.
    Returned {
        /// The round.
        round: u64,
    },
    /// A gift of glow landed.
    Glowed {
        /// The giver.
        from: AccountId,
        /// The receiver.
        to: AccountId,
        /// The game both were present at.
        game: GameId,
    },
    /// A Ridge shooter's hand finished (idle after its last round settled, or auto-expired after
    /// [`RIDGE_MAX_IDLE_MS`]).
    HandFinished {
        /// The hand's number.
        hand: u64,
        /// Whose hand it was.
        account: AccountId,
        /// The game.
        game: GameId,
        /// Every roll of the hand, in order.
        events: Vec<u8>,
        /// Whether the hand ended on a seven-out.
        over: bool,
    },
}

/// The casino layer's whole state.
#[derive(Clone, Debug)]
pub struct Houses {
    registry: Registry,
    rounds: BTreeMap<u64, Round>,
    shared: BTreeMap<u64, Shared>,
    cycles: BTreeMap<GameId, LadderCycle>,
    /// Pools whose game ended, each with the view whose seed draws its final draw.
    ending: BTreeMap<GameId, SeedId>,
    /// The house's ledger for its owners (`ledger.rs`).
    ledger: crate::ledger::Ledger,
    /// The open hands, by number.
    hands: BTreeMap<u64, Hand>,
    /// The hands a book of this block joins: none of their choices that move the hand lands in
    /// the same block, so every book of the hand takes the same rolls.
    joins: BTreeSet<u64>,
    /// The hands whose choice was drawn in this block, with the event count it was drawn at.
    drawn: BTreeMap<u64, u32>,
    next_round: u64,
    prepared: Vec<Prepared>,
    raising: Vec<Raising>,
    stepping: Vec<(usize, u64)>,
    settling: Vec<(usize, u64)>,
    /// A ladder book's first step this block: from it the kernel holds the book decided.
    climbing: Vec<(usize, u64)>,
    dirty: BTreeSet<Vec<u8>>,
    /// The events of the block being run.
    pub events: Vec<HouseEvent>,
    /// Non-consensus per-account settled-round buffer for local test inspection (never hashed or
    /// serialized into `encode`/`decode`, preserving D-505 zero UI consensus leaves).
    settled_log: BTreeMap<AccountId, Vec<Record>>,
}

impl Default for Houses {
    fn default() -> Houses {
        Houses::with(games::REGISTRY)
    }
}

/// The key of an open round's leaf.
pub fn round_key(id: u64) -> Vec<u8> {
    let mut k = vec![b'r'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// The key of an open shared round's leaf.
pub fn shared_key(id: u64) -> Vec<u8> {
    let mut k = vec![b's'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// The key of a shared ladder's current window and climb.
pub fn cycle_key(game: GameId) -> Vec<u8> {
    let mut k = vec![b'c'];
    k.extend_from_slice(&game.0.to_be_bytes());
    k
}

/// The key of an account's totals at a game.
pub fn totals_key(account: &AccountId, game: GameId) -> Vec<u8> {
    let mut k = vec![b'a'];
    k.extend_from_slice(&account.0);
    k.extend_from_slice(&game.0.to_be_bytes());
    k
}

/// The key of an open hand's leaf.
pub fn hand_key(id: u64) -> Vec<u8> {
    let mut k = vec![b'k'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// The key of an account's last finished hand.
pub fn last_hand_key(account: &AccountId) -> Vec<u8> {
    let mut k = vec![b'f'];
    k.extend_from_slice(&account.0);
    k
}

/// The key of an account's recent settled rounds.
pub fn recent_key(account: &AccountId) -> Vec<u8> {
    let mut k = vec![b'l'];
    k.extend_from_slice(&account.0);
    k
}

/// The key of an account's presence.
pub fn presence_key(account: &AccountId) -> Vec<u8> {
    let mut k = vec![b'p'];
    k.extend_from_slice(&account.0);
    k
}

/// The key of an account's inbox of glow.
pub fn inbox_key(account: &AccountId) -> Vec<u8> {
    let mut k = vec![b'w'];
    k.extend_from_slice(&account.0);
    k
}

/// The key of the gifts of glow from one account to another.
pub fn gifts_key(from: &AccountId, to: &AccountId) -> Vec<u8> {
    let mut k = vec![b'q'];
    k.extend_from_slice(&from.0);
    k.extend_from_slice(&to.0);
    k
}

const GLOBALS: &[u8] = b"g";

impl Houses {
    /// A chain with no round, playing this build's games.
    pub fn new() -> Houses {
        Houses::default()
    }

    /// A chain with no round, playing the games of `registry`.
    pub fn with(registry: Registry) -> Houses {
        let mut dirty = BTreeSet::new();
        dirty.insert(GLOBALS.to_vec());
        dirty.insert(crate::ledger::TODAY_KEY.to_vec());
        dirty.insert(crate::ledger::CLOSES_KEY.to_vec());
        // A custom registry can replace the genesis registry, so its absent cycles are deletions.
        for game in games::REGISTRY.0 {
            if matches!(game.sharing(), Sharing::Ladder { .. }) {
                dirty.insert(cycle_key(game.id()));
            }
        }
        let cycles = registry
            .0
            .iter()
            .filter(|g| matches!(g.sharing(), Sharing::Ladder { .. }))
            .map(|g| {
                dirty.insert(cycle_key(g.id()));
                (g.id(), LadderCycle::Waiting)
            })
            .collect();
        Houses {
            registry,
            rounds: BTreeMap::new(),
            shared: BTreeMap::new(),
            cycles,
            ledger: crate::ledger::Ledger::default(),
            ending: BTreeMap::new(),
            hands: BTreeMap::new(),
            joins: BTreeSet::new(),
            drawn: BTreeMap::new(),
            next_round: 0,
            prepared: Vec::new(),
            raising: Vec::new(),
            stepping: Vec::new(),
            settling: Vec::new(),
            climbing: Vec::new(),
            dirty,
            events: Vec::new(),
            settled_log: BTreeMap::new(),
        }
    }

    /// An open round.
    pub fn round(&self, id: u64) -> Option<&Round> {
        self.rounds.get(&id)
    }

    /// Every open round.
    pub fn rounds(&self) -> impl Iterator<Item = &Round> {
        self.rounds.values()
    }

    /// An open shared round.
    pub fn shared(&self, id: u64) -> Option<&Shared> {
        self.shared.get(&id)
    }

    /// The current window or climb of a shared ladder.
    pub fn cycle(&self, game: GameId) -> Option<&LadderCycle> {
        self.cycles.get(&game)
    }

    /// An open hand.
    pub fn hand(&self, id: u64) -> Option<&Hand> {
        self.hands.get(&id)
    }

    /// An account's last finished hand. Removed from consensus state per D-505 (served via
    /// [`HouseEvent::HandFinished`] by the indexer); returns `None` for API compatibility.
    pub fn last_hand(&self, _account: &AccountId) -> Option<&Hand> {
        None
    }

    /// An account's totals at a game. Removed from consensus state per D-505 (served via
    /// [`HouseEvent::Settled`] by the indexer); returns zero totals for API compatibility.
    pub fn totals(&self, _account: &AccountId, _game: GameId) -> Totals {
        Totals::default()
    }

    /// An account's recent settled rounds. Removed from consensus state per D-505 (served via
    /// [`HouseEvent::Settled`] by the indexer); returns an empty slice for API compatibility.
    pub fn recent(&self, _account: &AccountId) -> &[Record] {
        &[]
    }

    /// Non-consensus local observer of settled rounds for integration tests (`RECENT` entries per
    /// account). Never stored in consensus state or serialized snapshots.
    pub fn settled_records(&self, account: &AccountId) -> &[Record] {
        self.settled_log
            .get(account)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// An account's presence. Removed from consensus state per D-505 (served via
    /// [`HouseEvent::Opened`]/[`HouseEvent::Settled`] by the indexer); returns `None` for API
    /// compatibility.
    pub fn presence(&self, _account: &AccountId) -> Option<Presence> {
        None
    }

    /// Every account present at `game` at block time `now_ms`. Removed from consensus state per
    /// D-505 (served by the indexer from block events); returns empty for API compatibility.
    pub fn present_at(&self, _game: GameId, _now_ms: u64) -> Vec<(AccountId, Presence)> {
        Vec::new()
    }

    /// The gifts of glow an account received. Removed from consensus state per D-505 (served via
    /// [`HouseEvent::Glowed`] by the indexer); returns an empty slice for API compatibility.
    pub fn inbox(&self, _account: &AccountId) -> &[Glow] {
        &[]
    }

    /// The gifts of glow from one account to another. Removed from consensus state per D-505
    /// (eliminates unbounded O(N²) state-spam DoS; served via [`HouseEvent::Glowed`] by the
    /// indexer); returns default for API compatibility.
    pub fn gifts(&self, _from: &AccountId, _to: &AccountId) -> Gifts {
        Gifts::default()
    }

    /// The pools whose game ended and whose final draw waits for a seed.
    pub fn ending(&self) -> impl Iterator<Item = (&GameId, &SeedId)> {
        self.ending.iter()
    }

    /// The keys of the leaves that changed since the last call.
    pub fn take_dirty(&mut self) -> BTreeSet<Vec<u8>> {
        std::mem::take(&mut self.dirty)
    }

    /// Every leaf's key.
    pub fn leaf_keys(&self) -> Vec<Vec<u8>> {
        let mut keys = vec![GLOBALS.to_vec()];
        keys.extend(self.rounds.keys().map(|id| round_key(*id)));
        keys.extend(self.shared.keys().map(|id| shared_key(*id)));
        keys.extend(self.cycles.keys().map(|game| cycle_key(*game)));
        keys.extend(self.hands.keys().map(|id| hand_key(*id)));
        keys.extend(self.ledger.leaf_keys());
        keys
    }

    /// A leaf's bytes, or none.
    pub fn leaf(&self, key: &[u8]) -> Option<Vec<u8>> {
        if let Some(leaf) = self.ledger.leaf(key) {
            return leaf;
        }
        match key.split_first()? {
            (b'g', []) => Some(self.encode_globals()),
            (b'r', rest) => {
                let id = u64::from_be_bytes(rest.try_into().ok()?);
                self.rounds.get(&id).map(encode_round)
            }
            (b's', rest) => {
                let id = u64::from_be_bytes(rest.try_into().ok()?);
                self.shared.get(&id).map(encode_shared)
            }
            (b'c', rest) => {
                let game = GameId(u32::from_be_bytes(rest.try_into().ok()?));
                self.cycles.get(&game).map(encode_cycle)
            }
            (b'k', rest) => {
                let id = u64::from_be_bytes(rest.try_into().ok()?);
                self.hands.get(&id).map(encode_hand)
            }
            _ => None,
        }
    }

    /// A round of a hand is gone (settled or returned): the hand no longer waits for it, and a
    /// hand left with no open round stays [`HAND_IDLE_MS`], then is the account's last hand.
    fn leave_hand(&mut self, hand: Option<u64>, id: u64, time_ms: u64) {
        let Some(h) = hand.and_then(|h| self.hands.get_mut(&h)) else {
            return;
        };
        h.rounds.retain(|r| *r != id);
        if h.rounds.is_empty() && h.until_ms.is_none() {
            h.until_ms = Some(time_ms.saturating_add(HAND_IDLE_MS));
        }
        self.dirty.insert(hand_key(h.id));
    }

    /// Step 1 of a block, for hands: a hand whose time with no round ran out finishes and emits
    /// [`HouseEvent::HandFinished`]; a hand's choice whose seed has arrived is drawn once, under
    /// the hand's number at its event count, and every round of the hand draws the same in its
    /// step.
    fn begin_hands(&mut self, ctx: &Ctx) {
        let registry = self.registry;
        let done: Vec<u64> = self
            .hands
            .values()
            .filter(|h| {
                h.rounds.is_empty()
                    && h.pending.is_none()
                    && h.until_ms.is_some_and(|t| ctx.time_ms >= t)
            })
            .map(|h| h.id)
            .collect();
        for id in done {
            if let Some(h) = self.hands.remove(&id) {
                self.dirty.insert(hand_key(id));
                self.events.push(HouseEvent::HandFinished {
                    hand: h.id,
                    account: h.account,
                    game: h.game,
                    events: h.events,
                    over: h.over,
                });
            }
        }
        for h in self.hands.values_mut() {
            let Some((target, choice)) = h.pending else {
                continue;
            };
            let Some(seed) = ctx.seeds.get(&target).copied() else {
                continue;
            };
            let Some(g) = registry.get(h.game) else {
                continue;
            };
            let n = h.events.len() as u32;
            h.pending = None;
            if let Some(e) = g.hand_event(choice, &mut Draws::new(seed, h.id, n)) {
                h.events.push(e);
                h.over = g.hand_over(&h.events);
                self.drawn.insert(h.id, n);
            }
            self.dirty.insert(hand_key(h.id));
        }
    }

    /// Enforces [`RIDGE_MAX_IDLE_MS`] (24h, `A20`) on Ridge hands: untouched open books are
    /// returned whole (`HouseReturn`), removable working bets (`YES`, `NO`, `Hard`, `YES PRESSING`,
    /// waiting `Come`/`Don't Come`) are taken down whole and settled (`HouseSettle`), and any
    /// remaining non-removable working line/bonus bets auto-roll using future chain seeds until
    /// decided without resetting `last_active_ms`.
    fn expire_idle_hands(&mut self, kernel: &Kernel, ctx: &Ctx, items: &mut Vec<Item>) {
        use crate::games::craps::{self, Fate, ROLL, SETTLE, TAKE};

        let expired: Vec<u64> = self
            .hands
            .values()
            .filter(|h| {
                h.game == crate::games::CRAPS
                    && h.pending.is_none()
                    && ctx.time_ms.saturating_sub(h.last_active_ms) >= RIDGE_MAX_IDLE_MS
            })
            .map(|h| h.id)
            .collect();

        for hid in expired {
            let Some((rounds, over)) = self.hands.get(&hid).map(|h| (h.rounds.clone(), h.over))
            else {
                continue;
            };
            if rounds.is_empty() {
                if let Some(h) = self.hands.remove(&hid) {
                    self.dirty.insert(hand_key(hid));
                    self.events.push(HouseEvent::HandFinished {
                        hand: h.id,
                        account: h.account,
                        game: h.game,
                        events: h.events,
                        over: h.over,
                    });
                }
                continue;
            }

            let mut needs_roll = Vec::new();
            let mut blocked = false;
            for rid in &rounds {
                let Some(k) = kernel.house_rounds.get(rid) else {
                    continue;
                };
                let Some(r) = self.rounds.get_mut(rid) else {
                    continue;
                };
                match r.stage {
                    Stage::Choose { .. } => {}
                    Stage::Settling => continue,
                    _ => {
                        blocked = true;
                        continue;
                    }
                }
                if !k.decided {
                    // Untouched book (e.g., joined a hand in progress and never rolled): return whole.
                    items.push(Item::Table(TableInput::HouseReturn { round: *rid }));
                    self.settling.push((items.len() - 1, *rid));
                    r.stage = Stage::Settling;
                    self.dirty.insert(round_key(*rid));
                    continue;
                }
                let Some(mut table) = craps::replay(&r.bets, &r.shown) else {
                    continue;
                };
                // Take down every removable working/waiting bet whole (zero house-edge exploit:
                // standing bets pay per-roll C and waiting bets have paid nothing).
                let removable: Vec<usize> = table
                    .lamps
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| {
                        l.fate == Fate::Waiting || (l.fate == Fate::Up && l.bet.standing())
                    })
                    .map(|(i, _)| i)
                    .collect();
                for i in removable {
                    if let Ok(idx) = u8::try_from(i) {
                        let _ = table.apply(TAKE.saturating_add(idx));
                    }
                }
                if table.done() {
                    let Some(returns) = table.returns() else {
                        continue;
                    };
                    let mut outcome = table.events;
                    outcome.push(SETTLE);
                    let settled = Settled { outcome, returns };
                    items.push(Item::Table(TableInput::HouseSettle {
                        round: *rid,
                        returned: settled.returned(),
                        jackpot: None,
                    }));
                    self.settling.push((items.len() - 1, *rid));
                    r.settled = Some(settled);
                    r.stage = Stage::Settling;
                    self.dirty.insert(round_key(*rid));
                } else {
                    // Non-removable working line/bonus bets remain: persist any take-downs applied
                    // above and schedule an automatic roll to resolve them fairly.
                    r.shown = table.events;
                    self.dirty.insert(round_key(*rid));
                    needs_roll.push(*rid);
                }
            }

            if !needs_roll.is_empty() && !blocked && !over {
                for rid in needs_roll {
                    if let Some(r) = self.rounds.get_mut(&rid) {
                        r.choice = Some(ROLL);
                        r.stage = Stage::Seed { target: ctx.next };
                        self.dirty.insert(round_key(rid));
                    }
                }
                if let Some(h) = self.hands.get_mut(&hid) {
                    h.pending = Some((ctx.next, ROLL));
                    self.dirty.insert(hand_key(hid));
                }
            }
        }
    }

    fn drop_from_shared(&mut self, sid: u64, id: u64) {
        let empty = if let Some(sh) = self.shared.get_mut(&sid) {
            sh.books.retain(|b| *b != id);
            self.dirty.insert(shared_key(sid));
            sh.books.is_empty().then_some(sh.game)
        } else {
            None
        };
        if let Some(game) = empty {
            self.shared.remove(&sid);
            if let Some(cycle) = self.cycles.get_mut(&game) {
                match *cycle {
                    LadderCycle::Open {
                        until_ms,
                        shared: Some(round),
                    } if round == sid => {
                        *cycle = LadderCycle::Open {
                            until_ms,
                            shared: None,
                        };
                    }
                    LadderCycle::Climb { shared } if shared == sid => *cycle = LadderCycle::Waiting,
                    _ => return,
                }
                self.dirty.insert(cycle_key(game));
            }
        }
    }

    /// A round the kernel no longer holds (returned, a gap, or open past its limit with no
    /// outcome): gone from its shared round and its hand, its leaf deleted, and said once.
    fn forget(&mut self, id: u64, time_ms: u64) {
        if let Some(r) = self.rounds.remove(&id) {
            if let Some(sid) = r.shared {
                self.drop_from_shared(sid, id);
            }
            self.leave_hand(r.hand, id, time_ms);
        }
        self.dirty.insert(round_key(id));
        self.events.push(HouseEvent::Returned { round: id });
    }

    /// Step 1 of a block.
    pub fn begin(&mut self, kernel: &Kernel, ctx: &Ctx, items: &mut Vec<Item>) {
        self.events.clear();
        self.prepared.clear();
        self.raising.clear();
        self.stepping.clear();
        self.settling.clear();
        self.climbing.clear();
        self.joins.clear();
        self.drawn.clear();
        self.next_round = self.next_round.max(kernel.house.next_round);
        self.dirty.insert(GLOBALS.to_vec());
        // The kernel returned it (a gap, or open past its limit with no outcome).
        let gone: Vec<u64> = self
            .rounds
            .keys()
            .copied()
            .filter(|id| !kernel.house_rounds.contains_key(id))
            .collect();
        for id in gone {
            self.forget(id, ctx.time_ms);
        }
        for (game, cycle) in &mut self.cycles {
            if matches!(*cycle, LadderCycle::Open { until_ms, shared: None } if ctx.time_ms >= until_ms)
            {
                *cycle = LadderCycle::Waiting;
                self.dirty.insert(cycle_key(*game));
            }
        }
        // A game whose rules declare a pool has it opened in the kernel, with its terms, before
        // any book of this block can feed it.
        for g in self.registry.0 {
            if let Some(terms) = g.jackpot() {
                if !kernel.house_pools.contains_key(&g.id()) {
                    items.push(Item::Table(TableInput::HousePool {
                        game: g.id(),
                        terms,
                    }));
                }
            }
        }
        // The pools as the kernel will hold them through this block's settlements, in order.
        let mut pools: BTreeMap<GameId, JackpotPool> = BTreeMap::new();
        self.begin_hands(ctx);
        self.expire_idle_hands(kernel, ctx, items);
        self.begin_shared(kernel, &mut pools, ctx, items);
        let ids: Vec<u64> = self.rounds.keys().copied().collect();
        for id in ids {
            self.begin_round(id, kernel, &mut pools, ctx, items);
        }
        self.begin_ends(kernel, ctx, items);
    }

    /// Pools whose game ended (its flag off, no book of it open, something in it): one that rolls
    /// on goes at once; one that ends by draw waits for the seed of the view after the block that
    /// found it due, then draws its last player in proportion to what each fed.
    fn begin_ends(&mut self, kernel: &Kernel, ctx: &Ctx, items: &mut Vec<Item>) {
        let due: Vec<(GameId, JackpotPool)> = kernel
            .house_pools
            .iter()
            .filter(|(g, _)| jackpot::may_end(kernel, **g))
            .map(|(g, p)| (*g, p.clone()))
            .collect();
        let before = self.ending.len();
        self.ending.retain(|g, _| due.iter().any(|(d, _)| d == g));
        let mut changed = before != self.ending.len();
        for (game, pool) in due {
            match jackpot::end_route(kernel, game) {
                None => {}
                Some(jackpot::EndRoute::Roll(_)) => {
                    items.push(Item::Table(TableInput::HousePoolEnd {
                        game,
                        pick: jackpot::ROLL_PICK,
                    }))
                }
                Some(jackpot::EndRoute::Draw) => {
                    let weight = jackpot::end_weight(&pool);
                    if weight == 0 {
                        continue;
                    }
                    match self.ending.get(&game).copied() {
                        None => {
                            self.ending.insert(game, ctx.next);
                            changed = true;
                        }
                        Some(target) => {
                            let Some(seed) = ctx.seeds.get(&target) else {
                                continue;
                            };
                            let pick = Draws::new(*seed, END_ROUND, game.0).int(weight);
                            items.push(Item::Table(TableInput::HousePoolEnd { game, pick }));
                            self.ending.remove(&game);
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.dirty.insert(GLOBALS.to_vec());
        }
    }

    /// Shared rounds: a window that has closed waits for the seed of the view after this block;
    /// a round whose seed has come draws its one outcome, and every book settles on it, the
    /// books that lose first.
    fn begin_shared(
        &mut self,
        kernel: &Kernel,
        pools: &mut BTreeMap<GameId, JackpotPool>,
        ctx: &Ctx,
        items: &mut Vec<Item>,
    ) {
        let ids: Vec<u64> = self.shared.keys().copied().collect();
        for sid in ids {
            let ladder = self
                .shared
                .get(&sid)
                .and_then(|sh| self.registry.get(sh.game))
                .filter(|g| matches!(g.sharing(), Sharing::Ladder { .. }));
            if let Some(g) = ladder {
                self.begin_ladder(sid, g, kernel, ctx, items);
                continue;
            }
            let Some(sh) = self.shared.get_mut(&sid) else {
                continue;
            };
            match sh.stage {
                Joining::Open { until_ms } if ctx.time_ms >= until_ms => {
                    sh.stage = Joining::Seed { target: ctx.next };
                    self.dirty.insert(shared_key(sid));
                }
                Joining::Seed { target } => {
                    let Some(seed) = ctx.seeds.get(&target).copied() else {
                        continue;
                    };
                    let sh = self.shared.remove(&sid).expect("just seen");
                    self.dirty.insert(shared_key(sid));
                    let Some(g) = self.registry.get(sh.game) else {
                        continue;
                    };
                    let outcome = g.draw(&mut Draws::new(seed, sid, 0));
                    // One strike for every book of the round, under the round's number.
                    let strikes = crate::draw::strikes(&seed, sid, g.tempers());
                    let mut order: Vec<(i128, u64, Option<Settled>)> = sh
                        .books
                        .iter()
                        .filter_map(|id| {
                            let r = self.rounds.get(id)?;
                            let settled = round::settle_struck(g, &r.bets, &outcome, &strikes);
                            let net = settled
                                .as_ref()
                                .map_or(i128::MIN, |s| s.returned() as i128 - r.stake as i128);
                            Some((net, *id, settled))
                        })
                        .collect();
                    order.sort_by_key(|(net, id, _)| (*net, *id));
                    for (_, id, settled) in order {
                        let Some(r) = self.rounds.get_mut(&id) else {
                            continue;
                        };
                        self.dirty.insert(round_key(id));
                        r.shared = Some(sid);
                        if round::has_lightning(g, &r.bets) {
                            r.strike = strikes.clone();
                        }
                        match settled {
                            Some(s) => {
                                let lit = g.lights(&r.bets, &s.outcome);
                                let jackpot = draw_jackpot(pools, kernel, id, sh.game, &seed, lit);
                                hold_decided(kernel, id, items);
                                items.push(Item::Table(TableInput::HouseSettle {
                                    round: id,
                                    returned: s.returned(),
                                    jackpot,
                                }));
                                self.settling.push((items.len() - 1, id));
                                r.settled = Some(s);
                                r.stage = Stage::Settling;
                            }
                            // Unreachable for a book this layer took; returned whole if it is.
                            None => r.stage = Stage::Broken,
                        }
                    }
                }
                Joining::Open { .. } | Joining::Climb { .. } | Joining::Ended { .. } => {}
            }
        }
    }

    /// A shared ladder (`Sharing::Ladder`): its window closes and it climbs, one rung a block,
    /// each rung drawn from the seed of the view of the block before (CASINO-SPEC: "each rung's
    /// survival drawn from that block's seed"), which nobody knew while that block, and the
    /// step-offs it carries, was being built; it is revealed here, before this block's own
    /// step-offs, which count at it. A rung that holds settles each book whose stakes are all
    /// decided (or every book, at the top); a rung that falls settles every remaining book. A
    /// riding book's first rung is a step for the kernel: from then on the book is decided, and
    /// neither the sweep nor a gap ever returns it. An ended ladder stays to be seen for
    /// [`LADDER_SEEN_MS`].
    fn begin_ladder(
        &mut self,
        sid: u64,
        g: &'static dyn crate::rules::Game,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
    ) {
        let Some(sh) = self.shared.get_mut(&sid) else {
            return;
        };
        let target = match sh.stage {
            Joining::Open { until_ms } => {
                if ctx.time_ms >= until_ms {
                    sh.stage = Joining::Climb {
                        target: own_view(ctx),
                    };
                    self.cycles
                        .insert(sh.game, LadderCycle::Climb { shared: sid });
                    self.dirty.insert(cycle_key(sh.game));
                    self.dirty.insert(shared_key(sid));
                }
                return;
            }
            Joining::Ended { until_ms } => {
                if ctx.time_ms >= until_ms {
                    self.shared.remove(&sid);
                    self.dirty.insert(shared_key(sid));
                }
                return;
            }
            Joining::Seed { target } | Joining::Climb { target } => target,
        };
        let Some(seed) = ctx.seeds.get(&target).copied() else {
            return;
        };
        let n = sh.rung + 1;
        let Some(held) = g.rung(n, &mut Draws::new(seed, sid, n)) else {
            return;
        };
        let top = g.top();
        if held {
            sh.rung = n;
        }
        let ended = !held || n >= top;
        sh.stage = if ended {
            if let Sharing::Ladder { window_ms, .. } = g.sharing() {
                self.cycles.insert(
                    sh.game,
                    LadderCycle::Open {
                        until_ms: ctx.time_ms.saturating_add(window_ms),
                        shared: None,
                    },
                );
                self.dirty.insert(cycle_key(sh.game));
            }
            Joining::Ended {
                until_ms: ctx.time_ms.saturating_add(LADDER_SEEN_MS),
            }
        } else {
            Joining::Climb {
                target: own_view(ctx),
            }
        };
        self.dirty.insert(shared_key(sid));
        let books = sh.books.clone();
        let mut leaving: Vec<(i128, u64, Settled)> = Vec::new();
        for id in books {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            if r.stage != Stage::Joining {
                continue;
            }
            let off = rules::ladder_read(&r.shown).and_then(|(_, off)| off);
            let leaves = g.leaves_after(&r.bets, off);
            let outcome = if !held {
                Some(rules::ladder_outcome(Some(n), off))
            } else if n >= top || leaves <= n {
                Some(rules::ladder_outcome(None, off))
            } else {
                None
            };
            match outcome.and_then(|o| round::settle_by(g, &r.bets, &o)) {
                Some(settled) => {
                    let net = settled.returned() as i128 - r.stake as i128;
                    leaving.push((net, id, settled));
                }
                None if outcome_is_none(held, n, top, leaves) => {
                    // Still on the stair: from its first rung the kernel holds it decided.
                    if kernel
                        .house_rounds
                        .get(&id)
                        .is_some_and(|round| !round.decided)
                    {
                        items.push(Item::Table(TableInput::HouseStep {
                            round: id,
                            cost: 0,
                            cost_frac: 0,
                        }));
                        self.climbing.push((items.len() - 1, id));
                    }
                }
                // Unreachable for a book this layer took; returned whole if it is.
                None => {
                    r.stage = Stage::Broken;
                    self.dirty.insert(round_key(id));
                }
            }
        }
        // The books that lose first, as every shared round settles.
        leaving.sort_by_key(|(net, id, _)| (*net, *id));
        for (_, id, settled) in leaving {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            items.push(Item::Table(TableInput::HouseSettle {
                round: id,
                returned: settled.returned(),
                jackpot: None,
            }));
            self.settling.push((items.len() - 1, id));
            r.settled = Some(settled);
            r.stage = Stage::Settling;
            self.dirty.insert(round_key(id));
        }
    }

    fn begin_round(
        &mut self,
        id: u64,
        kernel: &Kernel,
        pools: &mut BTreeMap<GameId, JackpotPool>,
        ctx: &Ctx,
        items: &mut Vec<Item>,
    ) {
        let registry = self.registry;
        let Some(r) = self.rounds.get_mut(&id) else {
            return;
        };
        let Some(g) = registry.get(r.game) else {
            return;
        };
        match r.stage {
            Stage::Broken => {
                // Unreachable: `begin` forgets every round the kernel no longer holds before any
                // round begins, against this same kernel. Were it reached, the round is forgotten
                // as `begin` would forget it, never kept and rewritten (wide review, M3).
                let Some(k) = kernel.house_rounds.get(&id) else {
                    self.forget(id, ctx.time_ms);
                    return;
                };
                self.dirty.insert(round_key(id));
                let most = k.stake.saturating_add(k.max_profit);
                match r.settled.take() {
                    // Its outcome exists: it settles on it, at most what the book may return
                    // (CASINO-GRILL review), however the kernel refused it and whether or not
                    // the kernel holds it decided. An outcome drawn is public, so a round never
                    // goes back whole once it has one (the money path review, finding 6).
                    Some(s) => {
                        let s = s.held_to(most);
                        if k.feed > 0 {
                            // Never draw a jackpot from a past seed (`ctx.seeds.last_key_value()`),
                            // which is already known to the proposer! Wait for a future target
                            // `SeedId` (`ctx.next`) and draw once it arrives.
                            r.settled = Some(s);
                            r.stage = Stage::Seed { target: ctx.next };
                        } else {
                            items.push(Item::Table(TableInput::HouseSettle {
                                round: id,
                                returned: s.returned(),
                                jackpot: None,
                            }));
                            self.settling.push((items.len() - 1, id));
                            r.settled = Some(s);
                            r.stage = Stage::Settling;
                        }
                    }
                    // A decided round whose step the kernel refused goes on from what it has
                    // shown: the player chooses, or its game's timeout rule does.
                    None if k.decided => {
                        r.stage = Stage::Choose {
                            deadline_ms: deadline(ctx.time_ms, g.wait_ms(&r.bets, &r.shown)),
                        };
                    }
                    // Nothing of it is decided in the kernel: it goes back whole.
                    _ => {
                        items.push(Item::Table(TableInput::HouseReturn { round: id }));
                        self.settling.push((items.len() - 1, id));
                        r.stage = Stage::Settling;
                    }
                }
            }
            Stage::Seed { target } => {
                let Some(seed) = ctx.seeds.get(&target).copied() else {
                    return;
                };
                self.dirty.insert(round_key(id));
                if let Some(s) = r.settled.take() {
                    // A previously `Broken` round whose outcome was already fixed: draw its
                    // jackpot now from the future target seed `target`, never a past seed.
                    let most = kernel
                        .house_rounds
                        .get(&id)
                        .map_or(u128::MAX, |k| k.stake.saturating_add(k.max_profit));
                    let s = s.held_to(most);
                    let lit = g.lights(&r.bets, &s.outcome);
                    let jackpot = draw_jackpot(pools, kernel, id, r.game, &seed, lit);
                    items.push(Item::Table(TableInput::HouseSettle {
                        round: id,
                        returned: s.returned(),
                        jackpot,
                    }));
                    self.settling.push((items.len() - 1, id));
                    r.settled = Some(s);
                    r.stage = Stage::Settling;
                    return;
                }
                let stake = kernel.house_rounds.get(&id).map_or(r.stake, |k| k.stake);
                // Lightning: every table's strike, drawn from the round's first seed, apart from
                // the outcome, whatever the book; kept for the round's later steps and its record.
                if r.step == 0 && r.choice.is_none() && round::has_lightning(g, &r.bets) {
                    r.strike = crate::draw::strikes(&seed, id, g.tempers());
                }
                // A choice that moves a hand is drawn under the hand, as the hand drew it, so that
                // every round of the hand shows the same event.
                let hand_draw = match (r.hand, r.choice) {
                    (Some(h), Some(c)) if g.hand_choice(c) => {
                        Some(self.drawn.get(&h).map(|n| (h, *n)))
                    }
                    _ => None,
                };
                let mut draws = match hand_draw {
                    Some(Some((h, n))) => Draws::new(seed, h, n),
                    _ => Draws::new(seed, id, r.step).with_strikes(&r.strike),
                };
                let step = match r.choice {
                    // A hand's choice the hand did not draw (it cannot happen: they wait for one
                    // seed) is dropped, never drawn apart from the hand.
                    Some(_) if hand_draw == Some(None) => None,
                    None if r.step == 0 => round::open_struck(g, id, &r.bets, &seed, &r.strike),
                    Some(choice) => g.act(&r.bets, stake, &r.shown, choice, &mut draws),
                    None => None,
                };
                r.choice = None;
                // A struck round multiplies every winning bet of its table's return.
                let step = match step {
                    Some(Step::Done { outcome, returns }) if !r.strike.is_empty() => {
                        let m = round::multiples(g, &r.bets, &r.strike);
                        round::strike_returns(&r.bets, &m, returns)
                            .map(|returns| Step::Done { outcome, returns })
                    }
                    other => other,
                };
                match step {
                    Some(Step::Done { outcome, returns }) => {
                        let lit = g.lights(&r.bets, &outcome);
                        let jackpot = draw_jackpot(pools, kernel, id, r.game, &seed, lit);
                        hold_decided(kernel, id, items);
                        let settled = Settled { outcome, returns };
                        items.push(Item::Table(TableInput::HouseSettle {
                            round: id,
                            returned: settled.returned(),
                            jackpot,
                        }));
                        self.settling.push((items.len() - 1, id));
                        r.settled = Some(settled);
                        r.stage = Stage::Settling;
                    }
                    Some(Step::Open { shown, charges }) => {
                        let (cost, cost_frac) = round::cost_of(&charges).unwrap_or((0, 0));
                        items.push(Item::Table(TableInput::HouseStep {
                            round: id,
                            cost,
                            cost_frac,
                        }));
                        self.stepping.push((items.len() - 1, id));
                        r.shown = shown;
                        r.step += 1;
                        r.stage = Stage::Stepping;
                    }
                    // A first step that cannot be drawn goes back whole; a later choice that
                    // cannot be carried out is dropped, and the round waits for another.
                    None if r.step == 0 => r.stage = Stage::Broken,
                    // The dropped choice's step is spent, so the same signed choice can never be
                    // landed again later (CASINO-GRILL, the money path review, finding 4).
                    None => {
                        r.step += 1;
                        r.stage = Stage::Choose {
                            deadline_ms: deadline(ctx.time_ms, g.wait_ms(&r.bets, &r.shown)),
                        }
                    }
                }
            }
            Stage::Choose { deadline_ms } if ctx.time_ms >= deadline_ms => {
                // The game's timeout rule: a choice made for the player, drawn like any other.
                self.dirty.insert(round_key(id));
                match g.timeout(&r.bets, &r.shown) {
                    Timeout::Choose(c) if g.raise(&r.bets, r.stake, &r.shown, c) == Ok(0) => {
                        r.choice = Some(c);
                        r.stage = Stage::Seed { target: ctx.next };
                    }
                    // A round whose rule is to wait (or whose timeout choice is not one it takes
                    // now) waits for the player with no deadline, so it is not replayed in every
                    // block (CASINO-GRILL, the money path review, finding 1).
                    _ => {
                        r.stage = Stage::Choose {
                            deadline_ms: u64::MAX,
                        }
                    }
                }
            }
            Stage::Choose { .. } | Stage::Joining | Stage::Stepping | Stage::Settling => {}
        }
    }

    /// A player's book: checked and quoted, its worst case and, at a shared game, what it
    /// returns on each outcome of the draw. The node hands the kernel the body, signed as the bet was, and says
    /// which item it is with [`Houses::placed`].
    pub fn prepare(&mut self, signer: &AccountId, call: &HouseBet) -> Result<TxBody, &'static str> {
        let g = round::rules(&self.registry, call.game)?;
        if matches!(g.sharing(), Sharing::Ladder { .. })
            && !matches!(
                self.cycles.get(&call.game),
                Some(LadderCycle::Waiting | LadderCycle::Open { .. })
            )
        {
            return Err("house/not-now");
        }
        let q = round::quote_by(g, &call.bets)?;
        // A book that joins a hand: the account's own open hand at this game, not over, with no
        // choice of the hand waiting for its seed, and a book the hand may take now.
        if let Some(id) = call.hand {
            let h = self
                .hands
                .get(&id)
                .filter(|h| h.game == call.game)
                .ok_or("house/no-such-hand")?;
            if h.account != *signer {
                return Err("house/not-your-hand");
            }
            if h.over {
                return Err("house/hand-over");
            }
            if h.pending.is_some() {
                return Err("house/not-now");
            }
            g.join(&call.bets, &h.events)?;
            self.joins.insert(id);
        }
        // A book of a shared round brings what it returns on each outcome; the kernel works the
        // round's exposure out from the books it accepts, so a book this block prepares that
        // the kernel then refuses never counts (CASINO-GRILL finding 6).
        let (shared, returns) = match g.sharing() {
            Sharing::Alone => (None, Vec::new()),
            Sharing::Shared { .. } | Sharing::Ladder { .. } => (
                Some(self.joining(call.game)),
                round::returns_on(g, &call.bets).ok_or("house/stake")?,
            ),
        };
        Ok(TxBody::HouseBet {
            round: self.next_round,
            game: call.game,
            stake: q.stake,
            most_stake: q.most_stake,
            max_profit: q.max_profit,
            cost: q.cost,
            cost_frac: q.cost_frac,
            long: q.long,
            shared,
            returns,
            feed: q.feed,
            hand: call.hand,
        })
    }

    /// The shared round of a game that takes books now: one still in its window, one a book of
    /// this block opened, or a new one under the next book's number.
    fn joining(&self, game: GameId) -> u64 {
        self.shared
            .values()
            .find(|s| s.game == game && matches!(s.stage, Joining::Open { .. }))
            .map(|s| s.id)
            .or_else(|| {
                self.prepared.iter().find_map(|p| {
                    p.round
                        .shared
                        .filter(|sid| p.round.game == game && !self.shared.contains_key(sid))
                })
            })
            .unwrap_or(self.next_round)
    }

    /// The book [`Houses::prepare`] made is item `item` of the block, by `account`, sent by the
    /// transaction whose id is `tx`.
    #[allow(clippy::too_many_arguments)]
    pub fn placed(
        &mut self,
        item: usize,
        account: AccountId,
        key: Option<AccountId>,
        tx: [u8; 32],
        call: &HouseBet,
        body: &TxBody,
        ctx: &Ctx,
    ) {
        let TxBody::HouseBet {
            round,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            long,
            shared,
            feed,
            ..
        } = *body
        else {
            return;
        };
        self.next_round = round + 1;
        let until_ms = match self.registry.get(call.game).map(|g| g.sharing()) {
            Some(Sharing::Shared { window_ms }) => ctx.time_ms.saturating_add(window_ms),
            Some(Sharing::Ladder { idle_ms, .. }) => match self.cycles.get(&call.game) {
                Some(LadderCycle::Open { until_ms, .. }) => *until_ms,
                _ => ctx.time_ms.saturating_add(idle_ms),
            },
            _ => ctx.time_ms,
        };
        let registry = self.registry;
        let g = registry.get(call.game);
        let hand = match call.hand {
            Some(h) => Some(h),
            None => g.filter(|g| g.hands()).map(|_| round),
        };
        // A book that joins a hand shows the hand's rolls so far and waits for its next roll; a
        // book that opens one, or any other book, waits for its first step's seed.
        let joined = call
            .hand
            .and_then(|h| self.hands.get(&h))
            .zip(g)
            .and_then(|(h, g)| g.join(&call.bets, &h.events).ok());
        let (stage, shown) = match (&joined, shared) {
            (Some(shown), _) => (
                Stage::Choose {
                    deadline_ms: deadline(
                        ctx.time_ms,
                        g.map_or(0, |g| g.wait_ms(&call.bets, shown)),
                    ),
                },
                shown.clone(),
            ),
            (None, None) => (Stage::Seed { target: ctx.next }, Vec::new()),
            (None, Some(_)) => (Stage::Joining, Vec::new()),
        };
        self.prepared.push(Prepared {
            item,
            until_ms,
            round: Round {
                id: round,
                account,
                game: call.game,
                bets: call.bets.clone(),
                quote: Quote {
                    stake,
                    most_stake,
                    max_profit,
                    cost,
                    cost_frac,
                    long,
                    feed,
                },
                stake,
                stage,
                height: ctx.height,
                step: 0,
                shown,
                choice: None,
                shared,
                tx,
                settled: None,
                key,
                strike: Vec::new(),
                hand,
            },
        });
    }

    /// A player's choice in its open round, for the step the round waits at: checked by the
    /// game's rules now, drawn from the seed of the view after this block. A choice that adds to
    /// the stake returns the `TableInput::HouseRaise` the node hands the kernel and names with
    /// [`Houses::raised`].
    pub fn act(
        &mut self,
        signer: &AccountId,
        session: Option<AccountId>,
        call: &HouseAct,
        ctx: &Ctx,
    ) -> Result<Option<TableInput>, &'static str> {
        let registry = self.registry;
        let r = self
            .rounds
            .get_mut(&call.round)
            .ok_or("house/no-such-round")?;
        if r.account != *signer {
            return Err("house/not-your-round");
        }
        let g = round::rules(&registry, r.game)?;
        if let (Some(sid), Sharing::Ladder { .. }) = (r.shared, g.sharing()) {
            // A step-off counts at the rung the book stands on now: this block's rung was drawn
            // in step 1, before any choice of the block, and the next rung's seed is this block's
            // own, which nobody knew while it was built. A book with unresolved stakes remains
            // open with its manual return fixed in `shown`.
            let sh = self.shared.get(&sid).ok_or("house/not-now")?;
            if call.step == u32::MAX {
                return Err("house/not-now");
            }
            // Even a refused choice spends its sequence: a signed early or future step-off
            // cannot become valid later. Replays of an older sequence change nothing. The last
            // sequence is the exception: it is spent only by a step-off that can be recorded,
            // or the manual stake would have no way left to cash out.
            let current = if call.step == LAST_LADDER_STEP {
                let ready = call.action == crate::games::evermore::STEP_OFF
                    && r.stage == Stage::Joining
                    && sh.rung != 0
                    && matches!(sh.stage, Joining::Climb { .. })
                    && g.can_step_off(&r.bets)
                    && !rules::ladder_read(&r.shown).is_some_and(|(_, off)| off.is_some());
                if !ready || r.step != call.step {
                    return Err("house/not-now");
                }
                r.step = u32::MAX;
                true
            } else {
                spend_ladder_step(r, call.step).ok_or("house/not-now")?
            };
            self.dirty.insert(round_key(call.round));
            if !current
                || call.action != crate::games::evermore::STEP_OFF
                || r.stage != Stage::Joining
                || sh.rung == 0
                || !matches!(sh.stage, Joining::Climb { .. })
                || !g.can_step_off(&r.bets)
                || rules::ladder_read(&r.shown).is_some_and(|(_, off)| off.is_some())
            {
                return Err("house/not-now");
            }
            r.shown = rules::ladder_outcome(None, Some(sh.rung));
            self.dirty.insert(round_key(call.round));
            if g.leaves_after(&r.bets, Some(sh.rung)) > sh.rung {
                return Ok(None);
            }
            let settled = round::settle_by(g, &r.bets, &rules::ladder_outcome(None, Some(sh.rung)))
                .ok_or("house/not-now")?;
            let returned = settled.returned();
            r.settled = Some(settled);
            r.stage = Stage::Settling;
            self.settling.push((usize::MAX, call.round));
            self.dirty.insert(round_key(call.round));
            return Ok(Some(TableInput::HouseSettle {
                round: call.round,
                returned,
                jackpot: None,
            }));
        }
        let Stage::Choose { deadline_ms } = r.stage else {
            return Err("house/not-now");
        };
        if call.step != r.step {
            return Err("house/not-now");
        }
        let amount = g.raise(&r.bets, r.stake, &r.shown, call.action)?;
        if let (Some(h), true) = (r.hand, g.hand_choice(call.action)) {
            return self.act_hand(h, call, ctx).map(|()| None);
        }
        // A choice that adds to the stake (or presses) is counted, when the kernel locks it,
        // against the day and terms of the key that sends it (the chain digest's finding 1). Only
        // the key that sent the book may make one: no other session key may, or a key limited to
        // a little could put its owner's MINE at risk behind a book its owner opened (the money
        // path review, finding 5). The account's own signature always may.
        if (amount > 0 || g.presses(call.action)) && session.is_some() && session != r.key {
            return Err("house/not-your-key");
        }
        r.choice = Some(call.action);
        r.stage = Stage::Seed { target: ctx.next };
        let hand_id = r.hand;
        self.dirty.insert(round_key(call.round));
        if let Some(hid) = hand_id {
            if let Some(h) = self.hands.get_mut(&hid) {
                h.last_active_ms = ctx.time_ms;
                self.dirty.insert(hand_key(hid));
            }
        }
        if amount == 0 {
            return Ok(None);
        }
        self.raising.push(Raising {
            item: usize::MAX,
            round: call.round,
            amount,
            deadline_ms,
        });
        Ok(Some(TableInput::HouseRaise {
            round: call.round,
            amount,
            key: session,
        }))
    }

    /// Spend an authenticated ladder action rejected by the node before it could be executed.
    pub fn refuse_ladder_act(&mut self, signer: &AccountId, call: &HouseAct) {
        let Some(r) = self.rounds.get_mut(&call.round) else {
            return;
        };
        let Some(sid) = r.shared else {
            return;
        };
        if r.account != *signer
            || !self.shared.contains_key(&sid)
            || !self
                .registry
                .get(r.game)
                .is_some_and(|g| matches!(g.sharing(), Sharing::Ladder { .. }))
        {
            return;
        }
        if spend_ladder_step(r, call.step).is_some() {
            self.dirty.insert(round_key(call.round));
        }
    }

    /// A choice that moves a hand (Ridge's ROLL), sent at one of its rounds: every open round of
    /// the hand takes it, drawn from one seed, under the hand. Refused while a book joins the hand
    /// in this block, while the hand's last choice waits for its seed, and while any of its rounds
    /// waits for a choice of its own; a round of it that is all decided settles with it instead
    /// (its chance to press, if any, ends with the roll).
    fn act_hand(&mut self, hand: u64, call: &HouseAct, ctx: &Ctx) -> Result<(), &'static str> {
        let registry = self.registry;
        let h = self.hands.get(&hand).ok_or("house/not-now")?;
        if h.pending.is_some() || h.over || self.joins.contains(&hand) {
            return Err("house/not-now");
        }
        let g = round::rules(&registry, h.game)?;
        let mut moves = Vec::new();
        for id in &h.rounds {
            let r = self.rounds.get(id).ok_or("house/not-now")?;
            let takes = g.raise(&r.bets, r.stake, &r.shown, call.action) == Ok(0);
            let rule = match g.timeout(&r.bets, &r.shown) {
                Timeout::Choose(c) if g.raise(&r.bets, r.stake, &r.shown, c) == Ok(0) => Some(c),
                _ => None,
            };
            match r.stage {
                Stage::Choose { .. } if takes => moves.push((*id, call.action)),
                // A round of the hand that cannot take it (all its bets decided) takes its own
                // timeout rule with it: it settles, and a chance to press ends with the roll.
                Stage::Choose { .. } => moves.push((*id, rule.ok_or("house/not-now")?)),
                // On its way out already.
                Stage::Seed { .. } if !takes && rule.is_some() && r.choice == rule => {}
                Stage::Settling => {}
                _ => return Err("house/not-now"),
            }
        }
        for (id, c) in moves {
            if let Some(r) = self.rounds.get_mut(&id) {
                r.choice = Some(c);
                r.stage = Stage::Seed { target: ctx.next };
                self.dirty.insert(round_key(id));
            }
        }
        if let Some(h) = self.hands.get_mut(&hand) {
            h.pending = Some((ctx.next, call.action));
            h.last_active_ms = ctx.time_ms;
            self.dirty.insert(hand_key(hand));
        }
        Ok(())
    }

    /// A gift of glow: free, moving no MINE, from `signer` to another account at a valid casino
    /// game. Emits [`HouseEvent::Glowed`] for `BlockHeader.events_root` and the indexer without
    /// inserting into any unbounded consensus map (eliminates the O(N²) state-spam DoS per D-505).
    pub fn glow(
        &mut self,
        signer: &AccountId,
        call: &HouseGlow,
        _ctx: &Ctx,
    ) -> Result<(), &'static str> {
        if call.to == *signer {
            return Err("house/glow-self");
        }
        round::rules(&self.registry, call.game)?;
        self.events.push(HouseEvent::Glowed {
            from: *signer,
            to: call.to,
            game: call.game,
        });
        Ok(())
    }

    /// The raise [`Houses::act`] made is item `item` of the block.
    pub fn raised(&mut self, item: usize, round: u64) {
        if let Some(r) = self
            .raising
            .iter_mut()
            .rev()
            .find(|r| r.round == round && r.item == usize::MAX)
        {
            r.item = item;
        }
        // A ladder's step-off settles in its own block.
        if let Some(s) = self
            .settling
            .iter_mut()
            .rev()
            .find(|(i, r)| *r == round && *i == usize::MAX)
        {
            s.0 = item;
        }
    }

    /// Step 3 of a block: the kernel's word, and the kernel itself after the block.
    pub fn after(
        &mut self,
        kernel: &Kernel,
        refused: &BTreeSet<usize>,
        effects: &[Effect],
        height: u64,
        time_ms: u64,
    ) {
        let registry = self.registry;
        for p in std::mem::take(&mut self.prepared) {
            if refused.contains(&p.item) {
                continue;
            }
            let id = p.round.id;
            self.dirty.insert(round_key(id));
            self.events.push(HouseEvent::Opened {
                round: id,
                account: p.round.account,
                game: p.round.game,
            });
            if let Some(hid) = p.round.hand {
                if hid == id {
                    // A book that opens a hand: its first roll is the round's first step, drawn
                    // from the same seed under the same number.
                    let target = match p.round.stage {
                        Stage::Seed { target } => Some(target),
                        _ => None,
                    };
                    self.hands.insert(
                        id,
                        Hand {
                            id,
                            account: p.round.account,
                            game: p.round.game,
                            began_ms: time_ms,
                            began_height: height,
                            last_active_ms: time_ms,
                            events: Vec::new(),
                            rounds: vec![id],
                            // The first step is the hand's first event, drawn as its game's hand
                            // choice would draw it (Ridge: the come-out roll).
                            pending: target.map(|t| (t, crate::games::craps::ROLL)),
                            over: false,
                            until_ms: None,
                        },
                    );
                } else if let Some(h) = self.hands.get_mut(&hid) {
                    h.rounds.push(id);
                    h.last_active_ms = time_ms;
                    h.until_ms = None;
                }
                self.dirty.insert(hand_key(hid));
            }
            if let Some(sid) = p.round.shared {
                let sh = self.shared.entry(sid).or_insert_with(|| Shared {
                    id: sid,
                    game: p.round.game,
                    books: Vec::new(),
                    exposure: 0,
                    rung: 0,
                    stage: Joining::Open {
                        until_ms: p.until_ms,
                    },
                });
                sh.books.push(id);
                self.dirty.insert(shared_key(sid));
                if let Some(cycle) = self.cycles.get_mut(&p.round.game) {
                    *cycle = LadderCycle::Open {
                        until_ms: p.until_ms,
                        shared: Some(sid),
                    };
                    self.dirty.insert(cycle_key(p.round.game));
                }
            }
            self.rounds.insert(id, p.round);
        }
        // A shared round's exposure is the kernel's, which counts only the books it accepted;
        // it is the exposure of this layer's books as they joined, or the two layers drifted.
        for sh in self.shared.values_mut() {
            let Some(k) = kernel.house_shared.get(&sh.id) else {
                continue;
            };
            debug_assert!(
                k.books as usize != sh.books.len()
                    || registry.get(sh.game).and_then(|g| {
                        let books: Vec<&[Bet]> = sh
                            .books
                            .iter()
                            .filter_map(|id| self.rounds.get(id).map(|r| r.bets.as_slice()))
                            .collect();
                        round::exposure(g, &books)
                    }) == Some(k.exposure),
                "shared round {}: the house layer's books are not the kernel's",
                sh.id
            );
            if sh.exposure != k.exposure {
                sh.exposure = k.exposure;
                self.dirty.insert(shared_key(sh.id));
            }
        }
        for x in std::mem::take(&mut self.raising) {
            let Some(r) = self.rounds.get_mut(&x.round) else {
                continue;
            };
            self.dirty.insert(round_key(x.round));
            if x.item == usize::MAX || refused.contains(&x.item) {
                // The kernel would not lock it: the choice is dropped, and the round waits at the
                // next step, so the same signed choice (nonce 0) is never valid again: whoever saw
                // it cannot land it later, once the account could cover it (CASINO-GRILL, the
                // money path review, finding 4).
                r.choice = None;
                r.step += 1;
                r.stage = Stage::Choose {
                    deadline_ms: x.deadline_ms,
                };
            } else {
                r.stake += x.amount;
            }
        }
        for (item, id) in std::mem::take(&mut self.stepping) {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            self.dirty.insert(round_key(id));
            if refused.contains(&item) {
                r.stage = Stage::Broken;
                continue;
            }
            let wait = registry
                .get(r.game)
                .map_or(0, |g| g.wait_ms(&r.bets, &r.shown));
            r.stage = Stage::Choose {
                deadline_ms: deadline(time_ms, wait),
            };
            self.events.push(HouseEvent::Stepped {
                round: id,
                account: r.account,
            });
        }
        for (item, id) in std::mem::take(&mut self.climbing) {
            // A ladder book the kernel would not hold decided goes back whole: nothing of it was
            // decided in the kernel.
            if refused.contains(&item) {
                if let Some(r) = self.rounds.get_mut(&id) {
                    r.stage = Stage::Broken;
                    self.dirty.insert(round_key(id));
                }
            }
        }
        for (item, id) in std::mem::take(&mut self.settling) {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            if item == usize::MAX || refused.contains(&item) {
                r.stage = Stage::Broken;
                self.dirty.insert(round_key(id));
                continue;
            }
            let r = self.rounds.remove(&id).expect("just seen");
            self.dirty.insert(round_key(id));
            self.leave_hand(r.hand, id, time_ms);
            let Some(settled) = r.settled else {
                self.events.push(HouseEvent::Returned { round: id });
                continue;
            };
            let (edge, paid, queued, jackpot) = effects
                .iter()
                .find_map(|e| match e {
                    Effect::HouseSettled {
                        round,
                        edge,
                        paid,
                        queued,
                        jackpot,
                        ..
                    } if *round == id => Some((*edge, *paid, *queued, *jackpot)),
                    _ => None,
                })
                .unwrap_or_default();
            let returned = settled.returned();
            let entry = self.settled_log.entry(r.account).or_default();
            entry.insert(
                0,
                Record {
                    id,
                    tx: r.tx,
                    game: r.game,
                    bets: r.bets,
                    returns: settled.returns,
                    outcome: settled.outcome,
                    edge,
                    paid,
                    queued,
                    height,
                    feed: r.quote.feed,
                    jackpot,
                    strike: r.strike,
                },
            );
            entry.truncate(RECENT);
            self.events.push(HouseEvent::Settled {
                round: id,
                account: r.account,
                game: r.game,
                jackpot,
                returned,
                edge,
                queued,
            });
        }
        let changed = self.ledger.count(kernel, effects);
        self.dirty.extend(changed);
    }

    /// The house's ledger for its owners.
    pub fn ledger(&self) -> &crate::ledger::Ledger {
        &self.ledger
    }

    /// The globals' leaf: the next round, then each pool waiting for its final draw (game, and
    /// the view whose seed draws it).
    fn encode_globals(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.next_round);
        w.u32(self.ending.len() as u32);
        for (g, t) in &self.ending {
            w.u32(g.0);
            w.u64(t.term);
            w.u64(t.view);
        }
        w.0
    }

    /// The whole state as bytes, for a snapshot.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(&self.encode_globals());
        w.u32(self.rounds.len() as u32);
        for r in self.rounds.values() {
            w.bytes(&encode_round(r));
        }
        w.u32(self.shared.len() as u32);
        for s in self.shared.values() {
            w.bytes(&encode_shared(s));
        }
        w.u32(self.cycles.len() as u32);
        for (game, cycle) in &self.cycles {
            w.u32(game.0);
            w.bytes(&encode_cycle(cycle));
        }
        self.ledger.encode(&mut w);
        w.u32(self.hands.len() as u32);
        for h in self.hands.values() {
            w.bytes(&encode_hand(h));
        }
        w.0
    }

    /// The state [`Houses::encode`] wrote, playing this build's games.
    pub fn decode(bytes: &[u8]) -> Option<Houses> {
        let mut r = Reader::new(bytes);
        let mut h = Houses::new();
        let mut g = Reader::new(r.bytes()?);
        h.next_round = g.u64()?;
        for _ in 0..g.count(20)? {
            let game = GameId(g.u32()?);
            let target = SeedId {
                term: g.u64()?,
                view: g.u64()?,
            };
            h.ending.insert(game, target);
        }
        g.done().then_some(())?;
        for _ in 0..r.count(4)? {
            let round = decode_round(r.bytes()?)?;
            h.rounds.insert(round.id, round);
        }
        for _ in 0..r.count(4)? {
            let s = decode_shared(r.bytes()?)?;
            h.shared.insert(s.id, s);
        }
        h.cycles.clear();
        for _ in 0..r.count(8)? {
            let game = GameId(r.u32()?);
            h.cycles.insert(game, decode_cycle(r.bytes()?)?);
        }
        h.ledger = crate::ledger::Ledger::decode(&mut r)?;
        for _ in 0..r.count(4)? {
            let x = decode_hand(r.bytes()?)?;
            h.hands.insert(x.id, x);
        }
        r.done().then_some(h)
    }
}

/// The draw for a settling book's jackpot pool, from the settling step's seed through the chain's
/// draw interface, against the pool as the kernel will hold it at that point of the block (the
/// block's earlier settlements of the same game run ahead in `pools`). `None` for a book that fed
/// nothing.
fn draw_jackpot(
    pools: &mut BTreeMap<GameId, JackpotPool>,
    kernel: &Kernel,
    id: u64,
    game: GameId,
    seed: &Hash,
    lit: bool,
) -> Option<JackpotDraw> {
    let k = kernel.house_rounds.get(&id)?;
    if k.feed == 0 {
        return None;
    }
    if let std::collections::btree_map::Entry::Vacant(entry) = pools.entry(game) {
        entry.insert(kernel.house_pools.get(&game)?.clone());
    }
    let pool = pools.get_mut(&game)?;
    let (delta, reserve) = jackpot::parts(&pool.terms, k.feed);
    let draw =
        jackpot::draw_range(pool, delta).map_or(0, |n| Draws::new(*seed, id, JACKPOT_STEP).int(n));
    let at = pool.balance;
    let win = jackpot::wins(pool, delta, draw, lit);
    jackpot::next(pool, k.account, k.feed, (delta, reserve, win));
    Some(JackpotDraw { at, draw, lit })
}

/// Before a round with no step yet settles on an outcome it just drew, the kernel is told it is
/// decided (a zero-cost `TableInput::HouseStep`) wherever its settlement could be refused: a book
/// that fed a jackpot pool, whose draw the kernel judges. A refused settlement then leaves a
/// decided round, which neither the hour sweep nor a gap returns whole once its outcome is public
/// (the money path review, finding 6); the round settles again in the next block.
fn hold_decided(kernel: &Kernel, id: u64, items: &mut Vec<Item>) {
    if kernel
        .house_rounds
        .get(&id)
        .is_some_and(|k| !k.decided && k.feed > 0)
    {
        items.push(Item::Table(TableInput::HouseStep {
            round: id,
            cost: 0,
            cost_frac: 0,
        }));
    }
}

/// The view of the block being run: its seed is made by the votes on this very block, so nobody
/// knows it while the block is built. At a term's last block that view is not in `ctx`; the next
/// view's seed, later still, stands in for it.
fn own_view(ctx: &Ctx) -> SeedId {
    if ctx.next.view > 1 {
        SeedId {
            term: ctx.next.term,
            view: ctx.next.view - 1,
        }
    } else {
        ctx.next
    }
}

/// Whether a ladder book stays on the stair at rung `n`: the rung held, it is below the top, and
/// it is below the book's own rung.
fn outcome_is_none(held: bool, n: u32, top: u32, leaves: u32) -> bool {
    held && n < top && leaves > n
}

/// The block time a choice's time runs out at: `wait` after `now`, or never.
fn deadline(now: u64, wait: u64) -> u64 {
    if wait == 0 {
        u64::MAX
    } else {
        now.saturating_add(wait)
    }
}

fn write_bets(w: &mut Writer, bets: &[Bet]) {
    w.u32(bets.len() as u32);
    for b in bets {
        w.u64(b.kind);
        w.u128(b.amount);
    }
}

fn read_bets(r: &mut Reader) -> Option<Vec<Bet>> {
    let mut out = Vec::new();
    for _ in 0..r.count(24)? {
        out.push(Bet {
            kind: r.u64()?,
            amount: r.u128()?,
        });
    }
    Some(out)
}

fn write_amounts(w: &mut Writer, list: &[u128]) {
    w.u32(list.len() as u32);
    for x in list {
        w.u128(*x);
    }
}

fn read_amounts(r: &mut Reader) -> Option<Vec<u128>> {
    let mut out = Vec::new();
    for _ in 0..r.count(16)? {
        out.push(r.u128()?);
    }
    Some(out)
}

/// An open round's leaf (`docs/build/HOUSE-API.md`, "Leaves"): id, account, game, bets, the
/// quote (stake, most stake, max profit, C whole and its remainder, long), the stake now, the
/// bet's height, the step or ladder action sequence, what it has shown, the choice waiting, its
/// shared round, the stage, and what it drew once decided.
pub fn encode_round(r: &Round) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(r.id);
    w.fixed(&r.account.0);
    w.u32(r.game.0);
    write_bets(&mut w, &r.bets);
    w.u128(r.quote.stake);
    w.u128(r.quote.most_stake);
    w.u128(r.quote.max_profit);
    w.u128(r.quote.cost);
    w.u128(r.quote.cost_frac);
    w.u8(u8::from(r.quote.long));
    w.u128(r.quote.feed);
    w.u128(r.stake);
    w.u64(r.height);
    w.u32(r.step);
    w.bytes(&r.shown);
    match r.choice {
        None => w.u8(0),
        Some(c) => {
            w.u8(1);
            w.u8(c);
        }
    }
    match r.shared {
        None => w.u8(0),
        Some(id) => {
            w.u8(1);
            w.u64(id);
        }
    }
    w.fixed(&r.tx);
    match r.stage {
        Stage::Seed { target } => {
            w.u8(0);
            w.u64(target.term);
            w.u64(target.view);
        }
        Stage::Settling => w.u8(1),
        Stage::Broken => w.u8(2),
        Stage::Choose { deadline_ms } => {
            w.u8(3);
            w.u64(deadline_ms);
        }
        Stage::Joining => w.u8(4),
        Stage::Stepping => w.u8(5),
    }
    match &r.settled {
        None => w.u8(0),
        Some(s) => {
            w.u8(1);
            w.bytes(&s.outcome);
            write_amounts(&mut w, &s.returns);
        }
    }
    match &r.key {
        None => w.u8(0),
        Some(k) => {
            w.u8(1);
            w.fixed(&k.0);
        }
    }
    write_strike(&mut w, &r.strike);
    write_option(&mut w, r.hand);
    w.0
}

fn write_option(w: &mut Writer, x: Option<u64>) {
    match x {
        None => w.u8(0),
        Some(v) => {
            w.u8(1);
            w.u64(v);
        }
    }
}

fn read_option(r: &mut Reader) -> Option<Option<u64>> {
    match r.u8()? {
        0 => Some(None),
        1 => Some(Some(r.u64()?)),
        _ => None,
    }
}

/// A hand's leaf (`docs/build/HOUSE-API.md`, "Hands"): id (8), account (32), game (4), began at
/// (8, block time), its height (8), last active at (8, block time), its events (length and bytes:
/// every roll, in order), its open rounds (count, then 8 each), its waiting choice (0, or 1, the
/// view (8, 8) and the choice), whether it is over (1), and when it is dropped with no round open
/// (0, or 1 and 8).
pub fn encode_hand(h: &Hand) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(h.id);
    w.fixed(&h.account.0);
    w.u32(h.game.0);
    w.u64(h.began_ms);
    w.u64(h.began_height);
    w.u64(h.last_active_ms);
    w.bytes(&h.events);
    w.u32(h.rounds.len() as u32);
    for r in &h.rounds {
        w.u64(*r);
    }
    match h.pending {
        None => w.u8(0),
        Some((t, c)) => {
            w.u8(1);
            w.u64(t.term);
            w.u64(t.view);
            w.u8(c);
        }
    }
    w.u8(u8::from(h.over));
    write_option(&mut w, h.until_ms);
    w.0
}

/// A hand from its leaf.
pub fn decode_hand(bytes: &[u8]) -> Option<Hand> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let account = AccountId(r.arr()?);
    let game = GameId(r.u32()?);
    let began_ms = r.u64()?;
    let began_height = r.u64()?;
    let last_active_ms = r.u64()?;
    let events = r.bytes()?.to_vec();
    let mut rounds = Vec::new();
    for _ in 0..r.count(8)? {
        rounds.push(r.u64()?);
    }
    let pending = match r.u8()? {
        0 => None,
        1 => Some((
            SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
            r.u8()?,
        )),
        _ => return None,
    };
    let over = read_flag(&mut r)?;
    let until_ms = read_option(&mut r)?;
    r.done().then_some(Hand {
        id,
        account,
        game,
        began_ms,
        began_height,
        last_active_ms,
        events,
        rounds,
        pending,
        over,
        until_ms,
    })
}

fn write_strike(w: &mut Writer, strike: &[u32]) {
    w.u8(strike.len() as u8);
    for m in strike {
        w.u32(*m);
    }
}

fn read_strike(r: &mut Reader) -> Option<Vec<u32>> {
    let n = r.u8()?;
    (0..n).map(|_| r.u32()).collect()
}

fn read_flag(r: &mut Reader) -> Option<bool> {
    match r.u8()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// A round from its leaf.
pub fn decode_round(bytes: &[u8]) -> Option<Round> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let account = AccountId(r.arr()?);
    let game = GameId(r.u32()?);
    let bets = read_bets(&mut r)?;
    let quote = Quote {
        stake: r.u128()?,
        most_stake: r.u128()?,
        max_profit: r.u128()?,
        cost: r.u128()?,
        cost_frac: r.u128()?,
        long: read_flag(&mut r)?,
        feed: r.u128()?,
    };
    let stake = r.u128()?;
    let height = r.u64()?;
    let step = r.u32()?;
    let shown = r.bytes()?.to_vec();
    let choice = match r.u8()? {
        0 => None,
        1 => Some(r.u8()?),
        _ => return None,
    };
    let shared = match r.u8()? {
        0 => None,
        1 => Some(r.u64()?),
        _ => return None,
    };
    let tx = r.arr()?;
    let stage = match r.u8()? {
        0 => Stage::Seed {
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
        },
        1 => Stage::Settling,
        2 => Stage::Broken,
        3 => Stage::Choose {
            deadline_ms: r.u64()?,
        },
        4 => Stage::Joining,
        5 => Stage::Stepping,
        _ => return None,
    };
    let settled = match r.u8()? {
        0 => None,
        1 => Some(Settled {
            outcome: r.bytes()?.to_vec(),
            returns: read_amounts(&mut r)?,
        }),
        _ => return None,
    };
    let key = match r.u8()? {
        0 => None,
        1 => Some(AccountId(r.arr()?)),
        _ => return None,
    };
    let strike = read_strike(&mut r)?;
    // A leaf written before hands has none.
    let hand = if r.done() { None } else { read_option(&mut r)? };
    r.done().then_some(Round {
        id,
        account,
        game,
        bets,
        quote,
        stake,
        stage,
        height,
        step,
        shown,
        choice,
        shared,
        tx,
        settled,
        key,
        strike,
        hand,
    })
}

/// An open shared round's leaf: id, game, its books' numbers, its exposure, a ladder's rungs held,
/// and its stage (0 and the block time its window closes at; 1 and the view whose seed draws it;
/// a ladder's 2 and the view whose seed draws its next rung, or 3 and the block time it is
/// dropped at, once ended).
pub fn encode_shared(s: &Shared) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(s.id);
    w.u32(s.game.0);
    w.u32(s.books.len() as u32);
    for b in &s.books {
        w.u64(*b);
    }
    w.u128(s.exposure);
    w.u32(s.rung);
    match s.stage {
        Joining::Open { until_ms } => {
            w.u8(0);
            w.u64(until_ms);
        }
        Joining::Seed { target } => {
            w.u8(1);
            w.u64(target.term);
            w.u64(target.view);
        }
        Joining::Climb { target } => {
            w.u8(2);
            w.u64(target.term);
            w.u64(target.view);
        }
        Joining::Ended { until_ms } => {
            w.u8(3);
            w.u64(until_ms);
        }
    }
    w.0
}

/// The bytes of a shared ladder's current window or climb.
pub fn encode_cycle(cycle: &LadderCycle) -> Vec<u8> {
    let mut w = Writer::default();
    match cycle {
        LadderCycle::Waiting => w.u8(0),
        LadderCycle::Open { until_ms, shared } => {
            w.u8(1);
            w.u64(*until_ms);
            match shared {
                Some(id) => {
                    w.u8(1);
                    w.u64(*id);
                }
                None => w.u8(0),
            }
        }
        LadderCycle::Climb { shared } => {
            w.u8(2);
            w.u64(*shared);
        }
    }
    w.0
}

/// A shared ladder's current window or climb from its leaf.
pub fn decode_cycle(bytes: &[u8]) -> Option<LadderCycle> {
    let mut r = Reader::new(bytes);
    let cycle = match r.u8()? {
        0 => LadderCycle::Waiting,
        1 => {
            let until_ms = r.u64()?;
            let shared = match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                _ => return None,
            };
            LadderCycle::Open { until_ms, shared }
        }
        2 => LadderCycle::Climb { shared: r.u64()? },
        _ => return None,
    };
    r.done().then_some(cycle)
}

/// A shared round from its leaf.
pub fn decode_shared(bytes: &[u8]) -> Option<Shared> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let game = GameId(r.u32()?);
    let mut books = Vec::new();
    for _ in 0..r.count(8)? {
        books.push(r.u64()?);
    }
    let exposure = r.u128()?;
    let rung = r.u32()?;
    let stage = match r.u8()? {
        0 => Joining::Open { until_ms: r.u64()? },
        1 => Joining::Seed {
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
        },
        2 => Joining::Climb {
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
        },
        3 => Joining::Ended { until_ms: r.u64()? },
        _ => return None,
    };
    r.done().then_some(Shared {
        id,
        game,
        books,
        exposure,
        rung,
        stage,
    })
}

/// An account's totals at a game: rounds (8), staked, returned, EDGE (16 each).
pub fn encode_totals(t: &Totals) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(t.rounds);
    w.u128(t.staked);
    w.u128(t.returned);
    w.u128(t.edge);
    w.0
}

fn read_totals(r: &mut Reader) -> Option<Totals> {
    Some(Totals {
        rounds: r.u64()?,
        staked: r.u128()?,
        returned: r.u128()?,
        edge: r.u128()?,
    })
}

/// Totals from their leaf.
pub fn decode_totals(bytes: &[u8]) -> Option<Totals> {
    let mut r = Reader::new(bytes);
    let t = read_totals(&mut r)?;
    r.done().then_some(t)
}

/// An account's recent settled rounds' leaf.
pub fn encode_records(list: &[Record]) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(list.len() as u32);
    for x in list {
        w.u64(x.id);
        w.fixed(&x.tx);
        w.u32(x.game.0);
        write_bets(&mut w, &x.bets);
        write_amounts(&mut w, &x.returns);
        w.bytes(&x.outcome);
        w.u128(x.edge);
        w.u128(x.paid);
        w.u128(x.queued);
        w.u64(x.height);
        w.u128(x.feed);
        w.u128(x.jackpot);
        write_strike(&mut w, &x.strike);
    }
    w.0
}

/// Recent settled rounds from their leaf.
pub fn decode_records(bytes: &[u8]) -> Option<Vec<Record>> {
    let mut r = Reader::new(bytes);
    let mut out = Vec::new();
    for _ in 0..r.count(8)? {
        out.push(Record {
            id: r.u64()?,
            tx: r.arr()?,
            game: GameId(r.u32()?),
            bets: read_bets(&mut r)?,
            returns: read_amounts(&mut r)?,
            outcome: r.bytes()?.to_vec(),
            edge: r.u128()?,
            paid: r.u128()?,
            queued: r.u128()?,
            height: r.u64()?,
            feed: r.u128()?,
            jackpot: r.u128()?,
            strike: read_strike(&mut r)?,
        });
    }
    r.done().then_some(out)
}

/// An account's presence leaf: game (4), accepted at (8, block time), its height (8), the height
/// a book of it last settled at (8), last seen at (8, block time).
pub fn encode_presence(p: &Presence) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(p.game.0);
    w.u64(p.accepted_ms);
    w.u64(p.accepted_height);
    w.u64(p.settled_height);
    w.u64(p.seen_ms);
    w.0
}

/// A presence from its leaf.
pub fn decode_presence(bytes: &[u8]) -> Option<Presence> {
    let mut r = Reader::new(bytes);
    let p = Presence {
        game: GameId(r.u32()?),
        accepted_ms: r.u64()?,
        accepted_height: r.u64()?,
        settled_height: r.u64()?,
        seen_ms: r.u64()?,
    };
    r.done().then_some(p)
}

/// An account's inbox of glow: count (4), then each gift newest first: from (32), game (4),
/// height (8).
pub fn encode_inbox(list: &[Glow]) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(list.len() as u32);
    for g in list {
        w.fixed(&g.from.0);
        w.u32(g.game.0);
        w.u64(g.height);
    }
    w.0
}

/// An inbox from its leaf.
pub fn decode_inbox(bytes: &[u8]) -> Option<Vec<Glow>> {
    let mut r = Reader::new(bytes);
    let mut out = Vec::new();
    for _ in 0..r.count(44)? {
        out.push(Glow {
            from: AccountId(r.arr()?),
            game: GameId(r.u32()?),
            height: r.u64()?,
        });
    }
    r.done().then_some(out)
}

/// The gifts from one account to another: count (8), the last one's height (8) and `seq` (8).
pub fn encode_gifts(g: &Gifts) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(g.count);
    w.u64(g.height);
    w.u64(g.seq);
    w.0
}

/// Gifts from their leaf.
pub fn decode_gifts(bytes: &[u8]) -> Option<Gifts> {
    let mut r = Reader::new(bytes);
    let g = Gifts {
        count: r.u64()?,
        height: r.u64()?,
        seq: r.u64()?,
    };
    r.done().then_some(g)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::ROULETTE;
    use mine_kernel::MINE;

    /// The wide review's M3: `begin_round`'s `Broken` arm reached with no kernel book (which
    /// `begin`'s own sweep makes unreachable) forgets the round as that sweep does, rather than
    /// keeping it and marking its leaf every block.
    #[test]
    fn a_broken_round_begun_with_no_kernel_book_is_forgotten() {
        let keys = mine_kernel::ProjectKeys {
            treasury: AccountId([1; 32]),
            faucet_operator: AccountId([2; 32]),
            bots: Vec::new(),
            fleet: Vec::new(),
        };
        let kernel = mine_kernel::State::genesis(mine_kernel::Params::settled(keys, 0)).unwrap();
        let mut houses = Houses::default();
        let who = AccountId([7; 32]);
        let call = HouseBet {
            hand: None,
            game: ROULETTE,
            bets: vec![Bet {
                kind: 153,
                amount: MINE,
            }],
        };
        let body = houses.prepare(&who, &call).unwrap();
        let TxBody::HouseBet { round: id, .. } = body.clone() else {
            panic!()
        };
        let seeds: BTreeMap<SeedId, Hash> = BTreeMap::new();
        let ctx = Ctx {
            height: 1,
            time_ms: 200,
            next: SeedId { term: 0, view: 2 },
            seeds: &seeds,
        };
        houses.placed(0, who, None, [0; 32], &call, &body, &ctx);
        let mut p = houses.prepared.pop().expect("prepared");
        p.round.stage = Stage::Broken;
        houses.rounds.insert(id, p.round);
        houses.take_dirty();
        assert!(!kernel.house_rounds.contains_key(&id));

        let mut items = Vec::new();
        houses.begin_round(id, &kernel, &mut BTreeMap::new(), &ctx, &mut items);
        assert!(
            items.is_empty(),
            "nothing is sent for a book the kernel does not hold"
        );
        assert!(!houses.rounds.contains_key(&id), "gone from the round map");
        assert_eq!(houses.leaf(&round_key(id)), None, "its leaf is deleted");
        assert!(houses.take_dirty().contains(&round_key(id)));
        let said = |h: &Houses| {
            h.events
                .iter()
                .filter(|e| matches!(e, HouseEvent::Returned { round } if *round == id))
                .count()
        };
        assert_eq!(said(&houses), 1);

        // Begun again, there is nothing to begin: no mark, no word.
        houses.events.clear();
        houses.begin_round(id, &kernel, &mut BTreeMap::new(), &ctx, &mut items);
        assert!(houses.take_dirty().is_empty());
        assert_eq!(said(&houses), 0);
    }

    struct LitJackpotGame;

    const LIT_GAME: GameId = GameId(901);

    impl crate::rules::Game for LitJackpotGame {
        fn id(&self) -> GameId {
            LIT_GAME
        }
        fn name(&self) -> &'static str {
            "lit-jackpot-test"
        }
        fn catalogue(&self) -> Vec<crate::rules::Entry> {
            vec![crate::rules::Entry {
                kind: 0,
                label: "bet".to_string(),
                mnemonic: "B".to_string(),
                wager: "bet",
                pays: 1,
                ratio: Some((1, 1)),
                half_on_tie: false,
                edge: mine_edge_rules::law::Frac { num: 1, den: 100 },
                removable: false,
            }]
        }
        fn draw(&self, _draws: &mut Draws) -> Vec<u8> {
            vec![1]
        }
        fn settle(&self, bets: &[Bet], _outcome: &[u8]) -> Option<Vec<u128>> {
            Some(bets.iter().map(|b| b.amount).collect())
        }
        fn jackpot(&self) -> Option<mine_kernel::PoolTerms> {
            Some(mine_kernel::PoolTerms {
                feed_bps: 100,
                reserve_bps: 1_000,
                ceiling: 1_000 * MINE,
                start: 10 * MINE,
                end: mine_kernel::PoolEnd::Draw,
            })
        }
        fn lights(&self, _bets: &[Bet], _outcome: &[u8]) -> bool {
            true
        }
    }

    fn test_kernel() -> Kernel {
        let keys = mine_kernel::ProjectKeys {
            treasury: AccountId([1; 32]),
            faucet_operator: AccountId([2; 32]),
            bots: Vec::new(),
            fleet: Vec::new(),
        };
        mine_kernel::State::genesis(mine_kernel::Params::settled(keys, 0)).unwrap()
    }

    /// Regression test for D-505 (`state.rs:1225`): a `Broken` round that fed a jackpot pool
    /// (with `lit == true`) must NEVER draw its jackpot from a past seed in `ctx.seeds`
    /// (`ctx.seeds.last_key_value()`). It transitions to `Stage::Seed { target: ctx.next }` and
    /// draws only once that future target seed arrives.
    #[test]
    fn broken_round_with_lit_jackpot_never_uses_past_seed_and_waits_for_future_seed() {
        static REG: Registry = Registry(&[&LitJackpotGame]);
        let mut kernel = test_kernel();
        let terms = crate::rules::Game::jackpot(&LitJackpotGame).unwrap();
        kernel.house_pools.insert(
            LIT_GAME,
            JackpotPool {
                terms,
                balance: 100 * MINE,
                reserve: 0,
                fed: 100 * MINE,
                rolled_in: 0,
                won: 0,
                ended: 0,
                wins: 0,
                last: Vec::new(),
            },
        );
        let mut houses = Houses::with(REG);
        let who = AccountId([9; 32]);
        let call = HouseBet {
            hand: None,
            game: LIT_GAME,
            bets: vec![Bet {
                kind: 0,
                amount: MINE,
            }],
        };
        let body = houses.prepare(&who, &call).unwrap();
        let TxBody::HouseBet {
            round: id,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            feed,
            ..
        } = body.clone()
        else {
            panic!()
        };
        assert!(feed > 0);
        let past_seed = mine_core::keccak256(b"past-seed-known-to-proposer");
        let future_seed = mine_core::keccak256(b"future-unpredictable-seed");
        let past_view = SeedId { term: 0, view: 1 };
        let next_view = SeedId { term: 0, view: 3 };

        let mut seeds = BTreeMap::new();
        seeds.insert(past_view, past_seed);
        let ctx_open = Ctx {
            height: 1,
            time_ms: 200,
            next: SeedId { term: 0, view: 2 },
            seeds: &seeds,
        };
        houses.placed(0, who, None, [0; 32], &call, &body, &ctx_open);
        kernel.house_rounds.insert(
            id,
            mine_kernel::HouseRound {
                hand: None,
                account: who,
                game: LIT_GAME,
                stake,
                most_stake,
                max_profit,
                cost,
                cost_frac,
                opened_ms: 200,
                decided: true,
                shared: None,
                long: false,
                feed,
            },
        );
        houses.after(&kernel, &Default::default(), &[], 1, 200);

        // Simulate a Broken round whose outcome is already settled.
        {
            let r = houses.rounds.get_mut(&id).unwrap();
            r.settled = Some(Settled {
                outcome: vec![1],
                returns: vec![MINE],
            });
            r.stage = Stage::Broken;
        }

        // Block 2 has `past_seed` in `ctx.seeds` and `ctx.next == next_view`.
        // `Broken` MUST NOT settle using `past_seed`; it must transition to `Stage::Seed { target: next_view }`.
        let ctx_broken = Ctx {
            height: 2,
            time_ms: 400,
            next: next_view,
            seeds: &seeds,
        };
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx_broken, &mut items);
        assert!(
            items.is_empty(),
            "Broken round with jackpot feed must not settle from a past seed"
        );
        assert_eq!(
            houses.round(id).map(|r| r.stage),
            Some(Stage::Seed { target: next_view })
        );

        // Once the future target seed arrives, it settles using `future_seed` (not `past_seed`).
        seeds.insert(next_view, future_seed);
        let ctx_future = Ctx {
            height: 3,
            time_ms: 600,
            next: SeedId { term: 0, view: 4 },
            seeds: &seeds,
        };
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx_future, &mut items);
        let draw = items.iter().find_map(|i| match i {
            Item::Table(TableInput::HouseSettle {
                round,
                jackpot: Some(j),
                ..
            }) if *round == id => Some(*j),
            _ => None,
        });
        let draw = draw.expect("round settles with jackpot draw once future seed arrives");
        assert!(draw.lit);

        // Verify the draw matches `future_seed` and NOT `past_seed`.
        let mut p_future = BTreeMap::new();
        let expected_future =
            draw_jackpot(&mut p_future, &kernel, id, LIT_GAME, &future_seed, true).unwrap();
        let mut p_past = BTreeMap::new();
        let unexpected_past =
            draw_jackpot(&mut p_past, &kernel, id, LIT_GAME, &past_seed, true).unwrap();
        assert_eq!(draw, expected_future);
        assert_ne!(expected_future.draw, unexpected_past.draw);
    }

    /// Proves `A20` (`RIDGE_MAX_IDLE_MS` = 24h): an idle Ridge hand auto-returns untouched joined
    /// books (`HouseReturn`), auto-takes-down & settles decided standing working bets (`HouseSettle`),
    /// and emits `HouseEvent::HandFinished` once finished.
    #[test]
    fn idle_ridge_hand_auto_returns_and_settles_working_bets_after_24h() {
        use crate::games::{craps, CRAPS};

        assert_eq!(RIDGE_MAX_IDLE_MS, 86_400_000);
        let mut kernel = test_kernel();
        let mut houses = Houses::default();
        let who = AccountId([11; 32]);

        // Open a Ridge hand with a standing YES 6 bet (working across rolls until 6 or 7).
        let open_call = HouseBet {
            hand: None,
            game: CRAPS,
            bets: vec![Bet {
                kind: craps::k::YES + 2, // YES on 6
                amount: MINE,
            }],
        };
        let open_body = houses.prepare(&who, &open_call).unwrap();
        let TxBody::HouseBet {
            round: r0,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            long,
            feed,
            ..
        } = open_body.clone()
        else {
            panic!()
        };

        // Find a come-out seed that rolls a 4 (dice [2, 2] -> byte 7: neither 6 nor 7, so YES 6 stays Up).
        let open_target = SeedId { term: 0, view: 2 };
        let come_out_seed = (0u64..10_000)
            .map(|n| mine_core::keccak256(&n.to_be_bytes()))
            .find(|s| {
                let d = Draws::new(*s, r0, 0).int(36) as u8;
                let [a, b] = craps::dice_of(d).unwrap();
                a + b == 4
            })
            .expect("seed rolling 4");

        let mut seeds = BTreeMap::new();
        let ctx1 = Ctx {
            height: 1,
            time_ms: 1_000,
            next: open_target,
            seeds: &seeds,
        };
        houses.placed(0, who, None, [1; 32], &open_call, &open_body, &ctx1);
        kernel.house_rounds.insert(
            r0,
            mine_kernel::HouseRound {
                hand: None,
                account: who,
                game: CRAPS,
                stake,
                most_stake,
                max_profit,
                cost,
                cost_frac,
                opened_ms: 1_000,
                decided: false,
                shared: None,
                long,
                feed,
            },
        );
        houses.after(&kernel, &Default::default(), &[], 1, 1_000);
        assert_eq!(houses.hand(r0).unwrap().last_active_ms, 1_000);

        // Block 2: come-out roll (total 4) lands; round r0 is now decided with YES 6 still working.
        seeds.insert(open_target, come_out_seed);
        let ctx2 = Ctx {
            height: 2,
            time_ms: 2_000,
            next: SeedId { term: 0, view: 3 },
            seeds: &seeds,
        };
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx2, &mut items);
        assert!(items.iter().any(|i| matches!(
            i,
            Item::Table(TableInput::HouseStep { round, .. }) if *round == r0
        )));
        kernel.house_rounds.get_mut(&r0).unwrap().decided = true;
        houses.after(&kernel, &Default::default(), &[], 2, 2_000);
        assert!(matches!(
            houses.round(r0).unwrap().stage,
            Stage::Choose { .. }
        ));

        // Block 3 (t = 5_000): player joins an untouched second book r1 (YES 8) to the same hand.
        let join_call = HouseBet {
            hand: Some(r0),
            game: CRAPS,
            bets: vec![Bet {
                kind: craps::k::YES + 3, // YES on 8
                amount: MINE,
            }],
        };
        let join_body = houses.prepare(&who, &join_call).unwrap();
        let TxBody::HouseBet {
            round: r1,
            stake: s1,
            most_stake: ms1,
            max_profit: mp1,
            cost: c1,
            cost_frac: cf1,
            long: l1,
            feed: f1,
            ..
        } = join_body.clone()
        else {
            panic!()
        };
        let ctx3 = Ctx {
            height: 3,
            time_ms: 5_000,
            next: SeedId { term: 0, view: 4 },
            seeds: &seeds,
        };
        houses.placed(0, who, None, [2; 32], &join_call, &join_body, &ctx3);
        kernel.house_rounds.insert(
            r1,
            mine_kernel::HouseRound {
                hand: Some(r0),
                account: who,
                game: CRAPS,
                stake: s1,
                most_stake: ms1,
                max_profit: mp1,
                cost: c1,
                cost_frac: cf1,
                opened_ms: 5_000,
                decided: false,
                shared: None,
                long: l1,
                feed: f1,
            },
        );
        houses.after(&kernel, &Default::default(), &[], 3, 5_000);
        assert_eq!(houses.hand(r0).unwrap().last_active_ms, 5_000);

        // Just before 24h idle (`5_000 + RIDGE_MAX_IDLE_MS - 1`): nothing is expired yet.
        let ctx_before = Ctx {
            height: 4,
            time_ms: 5_000 + RIDGE_MAX_IDLE_MS - 1,
            next: SeedId { term: 0, view: 5 },
            seeds: &seeds,
        };
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx_before, &mut items);
        assert!(items.is_empty(), "hand must not expire before 24h idle");

        // At exactly 24h idle (`5_000 + RIDGE_MAX_IDLE_MS`):
        // - r0 (decided, standing YES 6) auto-takes-down and settles whole via HouseSettle!
        // - r1 (untouched joined book, !decided) auto-returns whole via HouseReturn!
        let expired_ms = 5_000 + RIDGE_MAX_IDLE_MS;
        let ctx_expire = Ctx {
            height: 5,
            time_ms: expired_ms,
            next: SeedId { term: 0, view: 6 },
            seeds: &seeds,
        };
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx_expire, &mut items);
        assert!(
            items.iter().any(|i| matches!(
                i,
                Item::Table(TableInput::HouseSettle {
                    round,
                    returned,
                    jackpot: None
                }) if *round == r0 && *returned == MINE
            )),
            "decided standing working bet must auto-settle returning stake: {items:?}"
        );
        assert!(
            items.iter().any(|i| matches!(
                i,
                Item::Table(TableInput::HouseReturn { round }) if *round == r1
            )),
            "untouched joined working bet must auto-return: {items:?}"
        );

        // Apply settlement/return to kernel and houses.
        kernel.house_rounds.remove(&r0);
        kernel.house_rounds.remove(&r1);
        houses.after(&kernel, &Default::default(), &[], 5, expired_ms);
        assert!(houses.round(r0).is_none());
        assert!(houses.round(r1).is_none());
        assert!(houses
            .events
            .iter()
            .any(|e| matches!(e, HouseEvent::Settled { round, returned, .. } if *round == r0 && *returned == MINE)));
        assert!(houses
            .events
            .iter()
            .any(|e| matches!(e, HouseEvent::Returned { round } if *round == r1)));

        // Next block: empty expired hand is dropped and emits `HouseEvent::HandFinished`.
        let ctx_done = Ctx {
            height: 6,
            time_ms: expired_ms + 200,
            next: SeedId { term: 0, view: 7 },
            seeds: &seeds,
        };
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx_done, &mut items);
        assert!(houses.hand(r0).is_none());
        assert!(houses.events.iter().any(|e| matches!(
            e,
            HouseEvent::HandFinished {
                hand,
                account,
                game,
                ..
            } if *hand == r0 && *account == who && *game == CRAPS
        )));
    }

    /// Proves D-505 UI-state removal: `Houses::glow` emits `HouseEvent::Glowed` with ZERO
    /// consensus state writes/dirty leaves, and `leaf_keys()` contains none of `Ba`, `Bl`, `Bp`,
    /// `Bw`, `Bq`, `Bf`, `Be`.
    #[test]
    fn glow_writes_no_consensus_state_and_ui_only_leaves_are_removed() {
        let mut houses = Houses::default();
        houses.take_dirty();
        let alice = AccountId([1; 32]);
        let bob = AccountId([2; 32]);
        let seeds = BTreeMap::new();
        let ctx = Ctx {
            height: 10,
            time_ms: 2_000,
            next: SeedId { term: 0, view: 11 },
            seeds: &seeds,
        };
        houses
            .glow(
                &alice,
                &HouseGlow {
                    to: bob,
                    game: ROULETTE,
                    seq: 1,
                },
                &ctx,
            )
            .unwrap();
        assert!(
            houses.take_dirty().is_empty(),
            "HouseGlow must not dirty any consensus leaf"
        );
        assert_eq!(
            houses.events,
            vec![HouseEvent::Glowed {
                from: alice,
                to: bob,
                game: ROULETTE,
            }]
        );
        assert_eq!(
            houses.glow(
                &alice,
                &HouseGlow {
                    to: alice,
                    game: ROULETTE,
                    seq: 2,
                },
                &ctx,
            ),
            Err("house/glow-self")
        );
        for key in houses.leaf_keys() {
            let tag = key[0];
            assert!(
                !matches!(tag, b'a' | b'l' | b'p' | b'w' | b'q' | b'f' | b'e'),
                "UI-only leaf tag {:?} must not exist in consensus state",
                tag as char
            );
        }
    }
}
