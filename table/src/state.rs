//! The table layer's state and what it does in a block.
//!
//! A block is run in four steps, and the node calls them in this order:
//!
//! 1. [`Tables::begin`]: the clock moves, heats move with it, rounds whose seed has arrived are
//!    resolved, lobbies seat, and buy-ins that waited too long are released.
//! 2. [`Tables::play`] and [`Tables::delay_result`], once for each such item of the block.
//! 3. [`Tables::end`]: opening windows that are over close, and each names the seed it waits for.
//! 4. The node applies the block to the money kernel, then calls [`Tables::after`] with what the
//!    kernel refused and [`Tables::entered`] for each buy-in the kernel held.
//!
//! Money never passes through here. The table layer hands the kernel a [`TableInput`]: seat these
//! held buy-ins, release this one, divide this table's pool so. The kernel checks every division
//! against the pool less the rake (GDD 10.2).
use crate::entropy::{mix, round_seed, Commit, Delay, DelayOutput, Links};
use crate::games::{game, Game, Play};
use crate::rules::{Event, FaultKind, Refusal, Rules};
use crate::seating::{seat, Entrant as TickEntrant};
use crate::snapshot::Fed;
use mine_core::{
    hash_log, hex, keccak256, payouts, rank, Action, Hash, HeatEvent, HeatStatus, Json,
};
use mine_kernel::{
    rules::rake_of, AccountId, GameId, Item, Lobby, Payee, State as Kernel, TableId, TableInput,
    TableKind,
};
use std::collections::{BTreeMap, BTreeSet};

/// One consensus view, named by its term and its number in the term. A seed belongs to one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SeedId {
    /// The term (the consensus library's epoch).
    pub term: u64,
    /// The view within the term.
    pub view: u64,
}

/// What the table layer is told about the block it runs in.
pub struct Ctx<'a> {
    /// The block's height.
    pub height: u64,
    /// The block's time.
    pub time_ms: u64,
    /// The consensus view that follows this block's: the next view of the term, or the first view
    /// of the next term if this block is the term's last. Its seed is fixed, exists whatever
    /// happens in that view, and is unknown to anyone short of a quorum while this block is
    /// being built.
    pub next: SeedId,
    /// Every seed the chain has carried so far, by view.
    pub seeds: &'a BTreeMap<SeedId, Hash>,
}

/// What a seat sends during a heat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayCall {
    /// An action of the game, as canonical JSON.
    Act {
        /// The table.
        table: u64,
        /// A number above the seat's last one, so that an action cannot be played twice.
        seq: u64,
        /// The action.
        action: String,
    },
    /// The link that opens a round (GDD 10.5, step 3).
    Open {
        /// The table.
        table: u64,
        /// The round.
        round: u32,
        /// The link of the seat's chain for that round.
        link: Hash,
    },
}

impl PlayCall {
    /// The table the call is for.
    pub fn table(&self) -> u64 {
        match self {
            PlayCall::Act { table, .. } | PlayCall::Open { table, .. } => *table,
        }
    }
}

/// Where a table's round stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The engine is running a phase.
    Play,
    /// Betting closed at the table's time `until - window`, in the block at height `closed`.
    /// Seats send their links until the first block that is both at or past `until` on the
    /// table's clock and at least the rules' `window_blocks` blocks after `closed`.
    Opening {
        /// The round.
        round: u32,
        /// When the window ends on the table's clock, at the earliest.
        until: i64,
        /// The height of the close block: the block in which betting closed.
        closed: u64,
    },
    /// The window is over. The round waits for the seed of the view after the opening block's.
    Seed {
        /// The round.
        round: u32,
        /// The view whose seed it waits for.
        target: SeedId,
        /// When the window ended: the show phase starts from here, so the wait hides inside it.
        window_end: i64,
    },
    /// The round's value is known and is being put through the delay.
    Delay {
        /// The round.
        round: u32,
        /// The value.
        input: Hash,
        /// When the window ended.
        window_end: i64,
    },
    /// The heat is over and its division has been handed to the kernel in this block.
    Done,
    /// The kernel refused the division. Every buy-in goes back in the next block.
    Broken,
}

/// One seat of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeatState {
    /// The key that sits there.
    pub key: AccountId,
    /// Its chain of links, as far as it has opened it.
    pub links: Links,
    /// The root of its chain for cards.
    pub cards: Hash,
    /// The sequence number of its last action.
    pub last_seq: u64,
    /// Openings it has missed in this heat.
    pub misses: u32,
}

/// A seated table and its heat.
pub struct Table {
    /// Its number, the kernel's.
    pub id: u64,
    /// The game.
    pub game: GameId,
    /// Where its seats came from.
    pub lobby: Lobby,
    /// The pool the kernel holds for it.
    pub pool: u128,
    /// Its seats.
    pub seats: Vec<SeatState>,
    /// Where its round stands.
    pub stage: Stage,
    /// Whether its rounds take the delay.
    pub delay: bool,
    pub(crate) heat: Box<dyn Play>,
    /// The engine's scores when the round in play began.
    pub(crate) base: Vec<i64>,
    /// What missed openings have taken from each seat's score.
    pub(crate) penalties: Vec<i64>,
    /// Which seats missed the opening of the round in play.
    pub(crate) missed_now: Vec<bool>,
    /// The links opened for the round in play.
    pub(crate) opened_now: Vec<Option<Hash>>,
    /// The scores, less penalties, at the last completed round.
    pub(crate) standings: Option<Vec<i64>>,
    /// The round in play.
    pub(crate) round: u32,
    /// A running hash of every action taken, in order: the actions as they stand.
    pub(crate) actions_root: Hash,
    /// The heat's own seed: with `started_at` and `fed`, what the engine is built again from.
    pub(crate) init: Hash,
    /// The table's time when the heat started.
    pub(crate) started_at: i64,
    /// Everything the engine has been given since it started, in order. The engine has no byte
    /// form, so a snapshot carries this and a node that loads one feeds a fresh engine the same
    /// (`snapshot.rs`). It is not in the table's leaf: the leaf commits to what the engine holds
    /// after it.
    pub(crate) fed: Vec<Fed>,
}

impl Clone for Table {
    fn clone(&self) -> Table {
        Table {
            id: self.id,
            game: self.game,
            lobby: self.lobby,
            pool: self.pool,
            seats: self.seats.clone(),
            stage: self.stage.clone(),
            delay: self.delay,
            heat: self.heat.boxed(),
            base: self.base.clone(),
            penalties: self.penalties.clone(),
            missed_now: self.missed_now.clone(),
            opened_now: self.opened_now.clone(),
            standings: self.standings.clone(),
            round: self.round,
            actions_root: self.actions_root,
            init: self.init,
            started_at: self.started_at,
            fed: self.fed.clone(),
        }
    }
}

fn stage_json(stage: &Stage) -> Json {
    match stage {
        Stage::Play => Json::obj([("t", Json::from("play"))]),
        Stage::Opening {
            round,
            until,
            closed,
        } => Json::obj([
            ("t", Json::from("opening")),
            ("round", Json::from(*round)),
            ("until", Json::Int(*until)),
            ("closed", Json::from(closed.to_string())),
        ]),
        Stage::Seed {
            round,
            target,
            window_end,
        } => Json::obj([
            ("t", Json::from("seed")),
            ("round", Json::from(*round)),
            ("term", Json::from(target.term.to_string())),
            ("view", Json::from(target.view.to_string())),
            ("windowEnd", Json::Int(*window_end)),
        ]),
        Stage::Delay {
            round,
            input,
            window_end,
        } => Json::obj([
            ("t", Json::from("delay")),
            ("round", Json::from(*round)),
            ("input", Json::from(hex(input))),
            ("windowEnd", Json::Int(*window_end)),
        ]),
        Stage::Done => Json::obj([("t", Json::from("done"))]),
        Stage::Broken => Json::obj([("t", Json::from("broken"))]),
    }
}

impl Table {
    /// Move the engine with the clock, and remember that it was.
    fn tick(&mut self, now: i64) -> Vec<HeatEvent> {
        self.fed.push(Fed::Tick(now));
        self.heat.tick(now)
    }

    /// Give the engine a seat's action, and remember that it was.
    fn act(
        &mut self,
        seat: usize,
        action: &Action,
        now: i64,
    ) -> (Option<mine_core::Refusal>, Vec<HeatEvent>) {
        self.fed.push(Fed::Act {
            seat: seat as u32,
            action: action.to_json().canonical(),
            now,
        });
        self.heat.act(seat, action, now)
    }

    /// Give the engine a round's seed, and remember that it was.
    fn give_seed(&mut self, round: u32, seed: Hash) {
        self.fed.push(Fed::Seed { round, seed });
        self.heat.set_round_seed(round, seed);
    }

    /// The seat a key sits in.
    pub fn seat_of(&self, key: &AccountId) -> Option<usize> {
        self.seats.iter().position(|s| s.key == *key)
    }

    /// Each seat's score less what missed openings took.
    pub fn adjusted(&self) -> Vec<i64> {
        let scores = self.heat.scores();
        scores
            .iter()
            .zip(&self.penalties)
            .map(|(s, p)| s - p)
            .collect()
    }

    /// The table as public facts: who sits, where the round stands, who has missed what.
    pub fn summary(&self) -> Json {
        Json::obj([
            ("table", Json::from(self.id.to_string())),
            ("game", Json::from(self.game.0)),
            ("tier", Json::from(self.lobby.tier as u32)),
            ("room", Json::from(self.lobby.room.to_string())),
            ("pool", Json::from(self.pool.to_string())),
            ("delay", Json::Bool(self.delay)),
            ("round", Json::from(self.round)),
            ("stage", stage_json(&self.stage)),
            (
                "acting",
                Json::Bool(self.stage == Stage::Play && self.heat.acting()),
            ),
            (
                "seats",
                Json::Arr(
                    self.seats
                        .iter()
                        .map(|s| Json::from(hex(&s.key.0)))
                        .collect(),
                ),
            ),
            ("misses", Json::arr(self.seats.iter().map(|s| s.misses))),
            ("penalties", Json::arr(self.penalties.iter().copied())),
        ])
    }

    /// What one seat, or a spectator, is shown: the public facts and the engine's view.
    pub fn view(&self, seat: Option<usize>, clock: i64) -> Json {
        Json::obj([
            ("summary", self.summary()),
            ("clock", Json::Int(clock)),
            ("view", self.heat.view(seat, clock).unwrap_or(Json::Null)),
        ])
    }

    /// A running hash of every action the heat has taken, in order: the actions as they stand.
    /// It is fixed when betting closes and is one part of the round's value.
    pub fn actions_root(&self) -> Hash {
        self.actions_root
    }

    /// The heat's log so far.
    pub fn log(&self) -> Option<String> {
        self.heat.log()
    }

    /// The bytes the state root commits to for this table.
    pub fn leaf(&self) -> Vec<u8> {
        let seats = self.seats.iter().map(|s| {
            Json::obj([
                ("key", Json::from(hex(&s.key.0))),
                ("links", Json::from(hex(&s.links.bytes()))),
                ("cards", Json::from(hex(&s.cards))),
                ("lastSeq", Json::from(s.last_seq.to_string())),
                ("misses", Json::from(s.misses)),
            ])
        });
        let bools = |list: &[bool]| Json::arr(list.iter().copied());
        Json::obj([
            ("summary", self.summary()),
            ("seatState", Json::Arr(seats.collect())),
            ("base", Json::arr(self.base.iter().copied())),
            ("missedNow", bools(&self.missed_now)),
            (
                "openedNow",
                Json::Arr(
                    self.opened_now
                        .iter()
                        .map(|l| l.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null))
                        .collect(),
                ),
            ),
            (
                "standings",
                self.standings
                    .as_ref()
                    .map(|s| Json::arr(s.iter().copied()))
                    .unwrap_or(Json::Null),
            ),
            ("actionsRoot", Json::from(hex(&self.actions_root))),
            ("heat", self.heat.digest()),
        ])
        .canonical()
        .into_bytes()
    }
}

/// One buy-in waiting in a lobby.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entrant {
    /// What the seat committed at buy-in.
    pub commit: Commit,
    /// When it entered, on the table's clock.
    pub entered_at: i64,
    /// The order it entered in.
    pub order: u64,
    /// Ticks it has waited through.
    pub waited: u32,
    /// Whether the whole buy-in is bound MINE.
    pub bound: bool,
    /// Whether it is a project bot's.
    pub bot: bool,
}

/// A tick that has frozen its entrants and waits for the chain's seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTick {
    /// The tick's number.
    pub tick: u64,
    /// The view whose seed shuffles it.
    pub target: SeedId,
    /// Who had entered when it froze.
    pub frozen: Vec<AccountId>,
}

/// One lobby.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LobbyState {
    /// The buy-ins waiting, by key.
    pub entrants: BTreeMap<AccountId, Entrant>,
    /// The last tick this lobby has acted on.
    pub last_tick: u64,
    /// A tick waiting for its seed.
    pub pending: Option<PendingTick>,
}

/// Counters anyone can read (GDD 10.5: "A table's count of missed openings is on chain").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Stats {
    /// Heats that ended and were paid.
    pub settled: u64,
    /// Heats that ended in a fault.
    pub faulted: u64,
    /// Links opened in time.
    pub opened: u64,
    /// Openings missed.
    pub missed: u64,
    /// Tables seated.
    pub seated: u64,
    /// Buy-ins released without a seat.
    pub released: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Emitted {
    Open(u64),
    Close(u64),
    Other,
}

/// The whole state of the table layer.
#[derive(Clone)]
pub struct Tables {
    /// The rules.
    pub rules: Rules,
    /// The table clock in milliseconds. It follows block times and never jumps, so a stalled
    /// chain pauses every heat (Validators, section 8).
    pub clock: i64,
    pub(crate) last_time_ms: u64,
    pub(crate) lobbies: BTreeMap<Lobby, LobbyState>,
    pub(crate) tables: BTreeMap<u64, Table>,
    pub(crate) ratings: BTreeMap<AccountId, i64>,
    /// Counters.
    pub stats: Stats,
    pub(crate) next_order: u64,
    pub(crate) next_table: u64,
    /// The height of the block being run: a betting close is stamped with it.
    height: u64,
    emitted: Vec<(usize, Emitted)>,
    dirty: BTreeSet<Vec<u8>>,
}

fn table_key(id: u64) -> Vec<u8> {
    let mut k = vec![b't'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

fn lobby_key(lobby: &Lobby) -> Vec<u8> {
    let mut k = vec![b'l', lobby.tier];
    k.extend_from_slice(&lobby.room.to_be_bytes());
    k
}

fn rating_key(key: &AccountId) -> Vec<u8> {
    let mut k = vec![b'r'];
    k.extend_from_slice(&key.0);
    k
}

const GLOBALS: &[u8] = b"g";

fn name_of(key: &AccountId) -> String {
    hex(&key.0[..6])
}

impl Tables {
    /// The table layer of a chain with nothing seated.
    pub fn new(rules: Rules) -> Tables {
        let mut dirty = BTreeSet::new();
        dirty.insert(GLOBALS.to_vec());
        Tables {
            rules,
            clock: 0,
            last_time_ms: 0,
            lobbies: BTreeMap::new(),
            tables: BTreeMap::new(),
            ratings: BTreeMap::new(),
            stats: Stats::default(),
            next_order: 0,
            next_table: 0,
            height: 0,
            emitted: Vec::new(),
            dirty,
        }
    }

    /// A seated table.
    pub fn table(&self, id: u64) -> Option<&Table> {
        self.tables.get(&id)
    }

    /// Every seated table.
    pub fn tables(&self) -> impl Iterator<Item = &Table> {
        self.tables.values()
    }

    /// A lobby, if anyone waits in it.
    pub fn lobby(&self, lobby: &Lobby) -> Option<&LobbyState> {
        self.lobbies.get(lobby)
    }

    /// The table a key is seated at, if any. The lowest-numbered if it sits at several.
    pub fn table_of(&self, key: &AccountId) -> Option<u64> {
        self.tables
            .values()
            .find(|t| t.seat_of(key).is_some())
            .map(|t| t.id)
    }

    /// An account's rating: what it has won less what it bought in for at batched tiers, in
    /// lowest buy-ins.
    pub fn rating(&self, key: &AccountId) -> i64 {
        self.ratings.get(key).copied().unwrap_or(0)
    }

    /// When a tier's next tick falls, on the table's clock. None at the lowest tier.
    pub fn next_tick_at(&self, tier: u8) -> Option<i64> {
        let tick_ms = self.rules.tiers.get(tier as usize)?.tick_ms;
        (tick_ms > 0).then(|| (self.clock / tick_ms + 1) * tick_ms)
    }

    /// The keys of the leaves that changed since the last call, for the state root.
    pub fn take_dirty(&mut self) -> BTreeSet<Vec<u8>> {
        std::mem::take(&mut self.dirty)
    }

    /// Every leaf's key, for building the state root from nothing.
    pub fn leaf_keys(&self) -> Vec<Vec<u8>> {
        let mut keys = vec![GLOBALS.to_vec()];
        keys.extend(self.tables.keys().map(|id| table_key(*id)));
        keys.extend(self.lobbies.keys().map(lobby_key));
        keys.extend(self.ratings.keys().map(rating_key));
        keys
    }

    /// The bytes the state root commits to for a leaf, or none if the leaf does not exist.
    pub fn leaf(&self, key: &[u8]) -> Option<Vec<u8>> {
        match key.split_first()? {
            (b'g', []) => {
                let s = &self.stats;
                let mut out = Vec::new();
                out.extend_from_slice(&self.clock.to_be_bytes());
                out.extend_from_slice(&self.last_time_ms.to_be_bytes());
                for n in [
                    s.settled,
                    s.faulted,
                    s.opened,
                    s.missed,
                    s.seated,
                    s.released,
                    self.next_order,
                    self.next_table,
                ] {
                    out.extend_from_slice(&n.to_be_bytes());
                }
                out.extend_from_slice(&keccak256(self.rules.to_json().canonical().as_bytes()));
                Some(out)
            }
            (b't', rest) => {
                let id = u64::from_be_bytes(rest.try_into().ok()?);
                self.tables.get(&id).map(Table::leaf)
            }
            (b'l', rest) if rest.len() == 9 => {
                let lobby = Lobby {
                    tier: rest[0],
                    room: u64::from_be_bytes(rest[1..].try_into().ok()?),
                };
                let state = self.lobbies.get(&lobby)?;
                let mut out = Vec::new();
                out.extend_from_slice(&state.last_tick.to_be_bytes());
                match &state.pending {
                    None => out.push(0),
                    Some(p) => {
                        out.push(1);
                        out.extend_from_slice(&p.tick.to_be_bytes());
                        out.extend_from_slice(&p.target.term.to_be_bytes());
                        out.extend_from_slice(&p.target.view.to_be_bytes());
                        out.extend_from_slice(&(p.frozen.len() as u32).to_be_bytes());
                        for key in &p.frozen {
                            out.extend_from_slice(&key.0);
                        }
                    }
                }
                for (key, e) in &state.entrants {
                    out.extend_from_slice(&key.0);
                    out.extend_from_slice(&e.commit.rounds);
                    out.extend_from_slice(&e.commit.cards);
                    out.extend_from_slice(&e.entered_at.to_be_bytes());
                    out.extend_from_slice(&e.order.to_be_bytes());
                    out.extend_from_slice(&e.waited.to_be_bytes());
                    out.push(u8::from(e.bound) | (u8::from(e.bot) << 1));
                }
                Some(out)
            }
            (b'r', rest) => {
                let key = AccountId(rest.try_into().ok()?);
                self.ratings.get(&key).map(|r| r.to_be_bytes().to_vec())
            }
            _ => None,
        }
    }

    fn touch_table(&mut self, id: u64) {
        self.dirty.insert(table_key(id));
    }

    fn touch_lobby(&mut self, lobby: &Lobby) {
        self.dirty.insert(lobby_key(lobby));
    }

    fn push(&mut self, items: &mut Vec<Item>, input: TableInput, what: Emitted) {
        self.emitted.push((items.len(), what));
        items.push(Item::Table(input));
    }

    /// Step 1 of a block: move the clock and everything that moves with it.
    pub fn begin(
        &mut self,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        self.emitted.clear();
        self.height = ctx.height;
        self.dirty.insert(GLOBALS.to_vec());
        let step = if self.last_time_ms == 0 {
            0
        } else {
            ctx.time_ms.saturating_sub(self.last_time_ms)
        };
        self.clock += (step.min(self.rules.max_step_ms as u64)) as i64;
        self.last_time_ms = ctx.time_ms;
        self.next_table = self.next_table.max(kernel.next_table);

        // Tables the kernel refused to divide go back whole; tables the kernel no longer holds
        // (a gap of more than an hour, or a table open past its limit) are gone.
        let ids: Vec<u64> = self.tables.keys().copied().collect();
        for id in ids {
            if !kernel.tables.contains_key(&TableId(id)) {
                self.tables.remove(&id);
                self.touch_table(id);
                out.push(Event::Returned { table: id });
                continue;
            }
            if self.tables[&id].stage == Stage::Broken {
                self.stats.faulted += 1;
                out.push(Event::Faulted {
                    table: id,
                    kind: FaultKind::Division,
                    standings: None,
                });
                self.push(
                    items,
                    TableInput::Fault {
                        table: TableId(id),
                        standings: None,
                    },
                    Emitted::Close(id),
                );
                continue;
            }
            self.progress(id, kernel, ctx, items, out);
        }

        // Buy-ins the kernel no longer holds (the account left) are no longer entrants.
        let lobbies: Vec<Lobby> = self.lobbies.keys().copied().collect();
        for lobby in lobbies {
            let state = self
                .lobbies
                .get_mut(&lobby)
                .expect("the lobby was just listed");
            let before = state.entrants.len();
            state
                .entrants
                .retain(|key, _| kernel.holds.contains_key(&(lobby, *key)));
            if state.entrants.len() != before {
                self.touch_lobby(&lobby);
            }
            match lobby.kind() {
                TableKind::Lowest => self.lowest(lobby, kernel, ctx, items, out),
                TableKind::Batched => self.batched(lobby, kernel, ctx, items, out),
                TableKind::Room => self.expire(lobby, items, out),
            }
            let state = &self.lobbies[&lobby];
            if state.entrants.is_empty() && state.pending.is_none() {
                self.lobbies.remove(&lobby);
                self.touch_lobby(&lobby);
            }
        }
    }

    /// Move one table as far as the clock and the seeds allow.
    fn progress(
        &mut self,
        id: u64,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        let clock = self.clock;
        let table = self.tables.get_mut(&id).expect("the table exists");
        match table.stage.clone() {
            Stage::Play => {
                let events = table.tick(clock);
                if !events.is_empty() {
                    self.handle(id, events, kernel, items, out);
                }
            }
            Stage::Seed {
                round,
                target,
                window_end,
            } => {
                let Some(seed) = ctx.seeds.get(&target) else {
                    return;
                };
                let value = mix(id, round, seed, &table.opened_now, &table.actions_root);
                if table.delay {
                    table.stage = Stage::Delay {
                        round,
                        input: value,
                        window_end,
                    };
                    out.push(Event::DelayWanted {
                        table: id,
                        round,
                        input: value,
                    });
                    self.touch_table(id);
                } else {
                    self.deliver(
                        id,
                        round,
                        round_seed(&value),
                        window_end,
                        kernel,
                        items,
                        out,
                    );
                }
            }
            Stage::Opening { .. } | Stage::Delay { .. } | Stage::Done | Stage::Broken => {}
        }
    }

    /// Give a round its seed and let the engine run on. The show phase is started at the end of
    /// the opening window, so the time the chain took hides inside it (GDD section 5).
    #[allow(clippy::too_many_arguments)]
    fn deliver(
        &mut self,
        id: u64,
        round: u32,
        seed: Hash,
        window_end: i64,
        kernel: &Kernel,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        let clock = self.clock;
        let table = self.tables.get_mut(&id).expect("the table exists");
        out.push(Event::RoundSeed {
            table: id,
            round,
            seed,
            links: table.opened_now.clone(),
        });
        table.give_seed(round, seed);
        table.stage = Stage::Play;
        let mut events = table.tick(window_end.min(clock));
        events.extend(table.tick(clock));
        self.handle(id, events, kernel, items, out);
    }

    /// The round in play is complete: a seat that missed its opening is given the worst result
    /// the round allows (GDD 10.5, "A missed opening").
    fn complete_round(table: &mut Table, worst: i64) {
        let scores = table.heat.scores();
        if scores.len() != table.seats.len() {
            return;
        }
        for (seat, score) in scores.iter().enumerate() {
            let gain = score - table.base[seat];
            if table.missed_now[seat] && gain > worst {
                table.penalties[seat] += gain - worst;
            }
            table.missed_now[seat] = false;
        }
        table.base = scores;
        table.standings = Some(table.adjusted());
    }

    fn handle(
        &mut self,
        id: u64,
        events: Vec<HeatEvent>,
        kernel: &Kernel,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        self.touch_table(id);
        let window = self.rules.window_ms;
        let height = self.height;
        let unit = self.rules.unit.max(1);
        let rake = {
            let p = &kernel.params;
            |pool| {
                let r = rake_of(pool, p.rake_burn_bps, p.rake_places_bps, p.rake_stakers_bps);
                r.burned + r.places + r.stakers
            }
        };
        let table = self.tables.get_mut(&id).expect("the table exists");
        let worst = game(table.game).map_or(0, |g| g.worst_round);
        let payout = mine_core::default_payout(table.seats.len());
        let mut closed = None;
        for event in events {
            out.push(Event::Heat {
                table: id,
                what: event.to_json(),
            });
            match event {
                HeatEvent::Phase { phase, .. } => {
                    if phase.round != table.round {
                        Self::complete_round(table, worst);
                        table.round = phase.round;
                    }
                }
                HeatEvent::Closed { at, round } => {
                    table.round = round;
                    table.opened_now = vec![None; table.seats.len()];
                    table.stage = Stage::Opening {
                        round,
                        until: at + window,
                        closed: height,
                    };
                }
                HeatEvent::Over { result, .. } => {
                    Self::complete_round(table, worst);
                    let adjusted = table.adjusted();
                    let places = rank(&adjusted).places;
                    let split = payouts(&places, &payout, table.pool - rake(table.pool));
                    out.push(Event::Settled {
                        table: id,
                        scores: result.scores.clone(),
                        penalties: table.penalties.clone(),
                        split: split.clone(),
                        log_hash: result.log_hash,
                    });
                    if table.lobby.kind() == TableKind::Batched {
                        let buy_in = table.pool / table.seats.len() as u128;
                        for (seat, paid) in table.seats.iter().zip(&split) {
                            let change = (*paid as i128 - buy_in as i128) / unit as i128;
                            *self.ratings.entry(seat.key).or_insert(0) += change as i64;
                            self.dirty.insert(rating_key(&seat.key));
                        }
                    }
                    table.stage = Stage::Done;
                    self.stats.settled += 1;
                    closed = Some(TableInput::Settle {
                        table: TableId(id),
                        split,
                    });
                }
                HeatEvent::Fault { .. } => {
                    // Paid by the standings at the last completed round, or returned in full if
                    // no round was completed (invariant 8).
                    let standings = table
                        .standings
                        .as_ref()
                        .map(|s| payouts(&rank(s).places, &payout, table.pool - rake(table.pool)));
                    out.push(Event::Faulted {
                        table: id,
                        kind: FaultKind::Game,
                        standings: standings.clone(),
                    });
                    table.stage = Stage::Done;
                    self.stats.faulted += 1;
                    closed = Some(TableInput::Fault {
                        table: TableId(id),
                        standings,
                    });
                }
                HeatEvent::Action { .. } => {}
            }
        }
        if let Some(input) = closed {
            self.push(items, input, Emitted::Close(id));
        }
    }

    /// Seat a table: hand the kernel the held buy-ins and start the heat.
    #[allow(clippy::too_many_arguments)]
    fn open(
        &mut self,
        lobby: Lobby,
        play: &'static Game,
        keys: Vec<AccountId>,
        tick: Option<u64>,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) -> bool {
        let Some(tier) = self.rules.tiers.get(lobby.tier as usize) else {
            return false;
        };
        let Some(buy_in) = kernel.params.tiers.get(lobby.tier as usize).copied() else {
            return false;
        };
        let state = &self.lobbies[&lobby];
        let commits: Vec<Commit> = keys.iter().map(|k| state.entrants[k].commit).collect();
        let id = self.next_table;
        // The heat's own seed draws nothing of value in any launch game. It mixes the seats'
        // commitments with the newest seed the chain has carried.
        let mut data = b"draupnir/init/v1".to_vec();
        data.extend_from_slice(&id.to_be_bytes());
        for c in &commits {
            data.extend_from_slice(&c.rounds);
        }
        if let Some((_, seed)) = ctx.seeds.iter().next_back() {
            data.extend_from_slice(seed);
        }
        let init = keccak256(&data);
        let Ok(mut heat) = play.heat(id, keys.len(), buy_in, tier.timing, init) else {
            return false;
        };
        let names: Vec<String> = keys.iter().map(name_of).collect();
        let Ok(events) = heat.start(&names, self.clock) else {
            return false;
        };
        let n = keys.len();
        let table = Table {
            id,
            game: play.id,
            lobby,
            pool: buy_in * n as u128,
            seats: keys
                .iter()
                .zip(&commits)
                .map(|(key, c)| SeatState {
                    key: *key,
                    links: Links::new(c.rounds),
                    cards: c.cards,
                    last_seq: 0,
                    misses: 0,
                })
                .collect(),
            stage: Stage::Play,
            delay: tier.delay,
            base: vec![0; n],
            penalties: vec![0; n],
            missed_now: vec![false; n],
            opened_now: vec![None; n],
            standings: None,
            round: heat.round(),
            actions_root: [0; 32],
            init,
            started_at: self.clock,
            fed: Vec::new(),
            heat,
        };
        self.next_table += 1;
        self.stats.seated += 1;
        let state = self.lobbies.get_mut(&lobby).expect("the lobby exists");
        for key in &keys {
            state.entrants.remove(key);
        }
        self.touch_lobby(&lobby);
        self.tables.insert(id, table);
        out.push(Event::Seated {
            table: id,
            lobby,
            game: play.id,
            seats: keys.clone(),
            tick,
        });
        self.push(
            items,
            TableInput::Open {
                table: TableId(id),
                game: play.id,
                lobby,
                seats: keys,
            },
            Emitted::Open(id),
        );
        self.handle(id, events, kernel, items, out);
        true
    }

    /// The game a lobby plays now: the tier's rotation from `turn`, passing over suspended games.
    fn game_for(&self, tier: u8, turn: u64, kernel: &Kernel) -> Option<&'static Game> {
        let rotation = &self.rules.tiers.get(tier as usize)?.rotation;
        (0..rotation.len() as u64)
            .map(|i| rotation[((turn + i) % rotation.len() as u64) as usize])
            .find(|id| !kernel.suspended.contains(id))
            .and_then(game)
    }

    fn release(
        &mut self,
        lobby: Lobby,
        key: AccountId,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        if let Some(state) = self.lobbies.get_mut(&lobby) {
            state.entrants.remove(&key);
        }
        self.touch_lobby(&lobby);
        self.stats.released += 1;
        out.push(Event::Released { lobby, key });
        self.push(items, TableInput::Release { lobby, key }, Emitted::Other);
    }

    /// Release what has waited through three of the lobby's waits.
    fn expire(&mut self, lobby: Lobby, items: &mut Vec<Item>, out: &mut Vec<Event>) {
        let limit = self.rules.lowest_wait_ms * self.rules.release_after as i64;
        let clock = self.clock;
        let late: Vec<AccountId> = self.lobbies[&lobby]
            .entrants
            .iter()
            .filter(|(_, e)| !e.bot && clock - e.entered_at >= limit)
            .map(|(k, _)| *k)
            .collect();
        for key in late {
            self.release(lobby, key, items, out);
        }
    }

    /// The lowest tier (GDD section 11): a seat that bought in with bound MINE starts at once at
    /// a table kept waiting by the project bots; everyone else starts when eight have sat.
    fn lowest(
        &mut self,
        lobby: Lobby,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        let seats = self.rules.lowest_seats;
        let turn = self.stats.seated;
        if let Some(play) = self.game_for(lobby.tier, turn, kernel) {
            let seats = seats.clamp(play.seats.0, play.seats.1);
            loop {
                let state = &self.lobbies[&lobby];
                let mut waiting: Vec<(&AccountId, &Entrant)> = state.entrants.iter().collect();
                waiting.sort_by_key(|(_, e)| e.order);
                let bots: Vec<AccountId> = waiting
                    .iter()
                    .filter(|(_, e)| e.bot)
                    .map(|(k, _)| **k)
                    .collect();
                let bound: Vec<AccountId> = waiting
                    .iter()
                    .filter(|(_, e)| e.bound && !e.bot)
                    .map(|(k, _)| **k)
                    .collect();
                let others: Vec<AccountId> = waiting
                    .iter()
                    .filter(|(_, e)| !e.bot)
                    .map(|(k, _)| **k)
                    .collect();
                // A bot's buy-in is seated only with buy-ins of bound MINE (invariant 6).
                let keys = if !bound.is_empty() && !bots.is_empty() {
                    let mut keys: Vec<AccountId> = bound.into_iter().take(seats - 1).collect();
                    let fill = seats - keys.len();
                    keys.extend(bots.into_iter().take(fill));
                    keys
                } else if others.len() >= seats {
                    others.into_iter().take(seats).collect()
                } else {
                    break;
                };
                if keys.len() < play.seats.0
                    || !self.open(lobby, play, keys, None, kernel, ctx, items, out)
                {
                    break;
                }
            }
        }
        self.expire(lobby, items, out);
    }

    /// A batched tier (GDD section 11): on a tick the entrants are frozen; when the seed of the
    /// view after that block arrives they are split into bands and shuffled across tables.
    fn batched(
        &mut self,
        lobby: Lobby,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        let Some(tier) = self.rules.tiers.get(lobby.tier as usize) else {
            return self.expire(lobby, items, out);
        };
        if tier.tick_ms <= 0 {
            return self.expire(lobby, items, out);
        }
        let now_tick = (self.clock / tier.tick_ms) as u64;
        let state = self.lobbies.get_mut(&lobby).expect("the lobby exists");
        if let Some(pending) = state.pending.clone() {
            let Some(seed) = ctx.seeds.get(&pending.target) else {
                return;
            };
            state.pending = None;
            let frozen: Vec<TickEntrant> = pending
                .frozen
                .iter()
                .filter_map(|key| state.entrants.get(key).map(|e| (key, e)))
                .map(|(key, e)| TickEntrant {
                    key: *key,
                    rating: self.ratings.get(key).copied().unwrap_or(0),
                    waited: e.waited,
                })
                .collect();
            self.touch_lobby(&lobby);
            let play = self.game_for(lobby.tier, pending.tick, kernel);
            let mut tagged = seed.to_vec();
            tagged.extend_from_slice(b"draupnir/tick/v1");
            tagged.push(lobby.tier);
            tagged.extend_from_slice(&pending.tick.to_be_bytes());
            let seating = match play {
                Some(_) => seat(&frozen, &keccak256(&tagged), &self.rules.seating),
                None => crate::seating::Seating {
                    tables: Vec::new(),
                    rolled: frozen.iter().map(|e| e.key).collect(),
                    bands: 1,
                },
            };
            let mut rolled = seating.rolled;
            for keys in seating.tables {
                let play = play.expect("tables are only made for a game");
                if !self.open(
                    lobby,
                    play,
                    keys.clone(),
                    Some(pending.tick),
                    kernel,
                    ctx,
                    items,
                    out,
                ) {
                    rolled.extend(keys);
                }
            }
            if !rolled.is_empty() {
                out.push(Event::Rolled {
                    lobby,
                    count: rolled.len(),
                });
            }
            // After three ticks without a seat the buy-in is released (GDD section 11).
            for key in rolled {
                let state = self.lobbies.get_mut(&lobby).expect("the lobby exists");
                let Some(e) = state.entrants.get_mut(&key) else {
                    continue;
                };
                e.waited += 1;
                if e.waited >= self.rules.release_after {
                    self.release(lobby, key, items, out);
                }
            }
            return;
        }
        if now_tick > state.last_tick {
            state.last_tick = now_tick;
            if !state.entrants.is_empty() {
                let frozen: Vec<AccountId> = state.entrants.keys().copied().collect();
                out.push(Event::Tick {
                    tier: lobby.tier,
                    tick: now_tick,
                    entrants: frozen.len(),
                });
                state.pending = Some(PendingTick {
                    tick: now_tick,
                    target: ctx.next,
                    frozen,
                });
            }
            self.touch_lobby(&lobby);
        }
    }

    /// Step 2 of a block: something a seat sent.
    pub fn play(
        &mut self,
        signer: &AccountId,
        call: &PlayCall,
        kernel: &Kernel,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) -> Result<(), Refusal> {
        let clock = self.clock;
        let idle_after = self.rules.idle_after;
        let id = call.table();
        let table = self.tables.get_mut(&id).ok_or(Refusal::NoSuchTable)?;
        let seat = table.seat_of(signer).ok_or(Refusal::NotSeated)?;
        if table.seats[seat].misses >= idle_after {
            return Err(Refusal::SeatIdle);
        }
        match call {
            PlayCall::Act { seq, action, .. } => {
                if *seq <= table.seats[seat].last_seq {
                    return Err(Refusal::StaleSequence);
                }
                // The sequence number is spent whether or not the action is taken, so a refused
                // action cannot be sent again by someone else.
                table.seats[seat].last_seq = *seq;
                self.dirty.insert(table_key(id));
                if table.stage != Stage::Play || !table.heat.acting() {
                    return Err(Refusal::Closed);
                }
                let parsed = Json::parse(action)
                    .ok()
                    .and_then(|j| Action::from_json(&j).ok())
                    .ok_or(Refusal::BadAction)?;
                let (refusal, events) = table.act(seat, &parsed, clock);
                if refusal.is_none() {
                    let mut data = table.actions_root.to_vec();
                    data.extend_from_slice(&(seat as u32).to_be_bytes());
                    data.extend_from_slice(parsed.to_json().canonical().as_bytes());
                    table.actions_root = keccak256(&data);
                }
                self.handle(id, events, kernel, items, out);
                refusal.map_or(Ok(()), |r| Err(Refusal::Game(r.refused)))
            }
            PlayCall::Open { round, link, .. } => {
                let Stage::Opening { round: open, .. } = table.stage else {
                    return Err(Refusal::Closed);
                };
                if *round != open {
                    return Err(Refusal::WrongRound);
                }
                if table.opened_now[seat].is_some() {
                    return Err(Refusal::AlreadyOpened);
                }
                table.seats[seat]
                    .links
                    .open(*round, link)
                    .map_err(Refusal::Link)?;
                table.opened_now[seat] = Some(*link);
                self.stats.opened += 1;
                self.dirty.insert(table_key(id));
                out.push(Event::Opened {
                    table: id,
                    round: *round,
                    seat,
                });
                Ok(())
            }
        }
    }

    /// Step 2 of a block: the answer of the delay for a round that waits for one. The first valid
    /// one is used (GDD 10.5, step 6).
    #[allow(clippy::too_many_arguments)]
    pub fn delay_result(
        &mut self,
        id: u64,
        round: u32,
        output: &DelayOutput,
        delay: &dyn Delay,
        kernel: &Kernel,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) -> Result<(), Refusal> {
        let table = self.tables.get(&id).ok_or(Refusal::NoSuchTable)?;
        let Stage::Delay {
            round: waiting,
            input,
            window_end,
        } = table.stage
        else {
            return Err(Refusal::BadDelay);
        };
        if waiting != round || !delay.verify(&input, output) {
            return Err(Refusal::BadDelay);
        }
        self.deliver(
            id,
            round,
            round_seed(&output.value),
            window_end,
            kernel,
            items,
            out,
        );
        Ok(())
    }

    /// The rounds that wait for the delay: (table, round, input). A validator's delay job reads
    /// this.
    pub fn delays_wanted(&self) -> Vec<(u64, u32, Hash)> {
        self.tables
            .values()
            .filter_map(|t| match t.stage {
                Stage::Delay { round, input, .. } => Some((t.id, round, input)),
                _ => None,
            })
            .collect()
    }

    /// Step 3 of a block: every opening window that is over closes. This block is the opening
    /// block: the last that can hold a link for the round. The round then waits for the seed of
    /// the view after it.
    pub fn end(&mut self, ctx: &Ctx, out: &mut Vec<Event>) {
        let clock = self.clock;
        let ids: Vec<u64> = self.tables.keys().copied().collect();
        for id in ids {
            let table = self.tables.get_mut(&id).expect("the table exists");
            let Stage::Opening {
                round,
                until,
                closed,
            } = table.stage
            else {
                continue;
            };
            // The window is over at the first block that is past it on the table's clock and is
            // also far enough after the close block. The clock alone would let a view nobody led
            // eat the window: the next block comes a leader's timeout later, already past
            // `until`, and no seat had a block to open in.
            if clock < until || ctx.height < closed + self.rules.window_blocks {
                continue;
            }
            for seat in 0..table.seats.len() {
                if table.opened_now[seat].is_none() {
                    table.seats[seat].misses += 1;
                    table.missed_now[seat] = true;
                    self.stats.missed += 1;
                    out.push(Event::Missed {
                        table: id,
                        round,
                        seat,
                        misses: table.seats[seat].misses,
                    });
                }
            }
            table.stage = Stage::Seed {
                round,
                target: ctx.next,
                window_end: until,
            };
            self.dirty.insert(table_key(id));
        }
    }

    /// Step 4 of a block, after the kernel has applied it: `refused` holds the positions of the
    /// block's items the kernel refused.
    pub fn after(&mut self, kernel: &Kernel, refused: &BTreeSet<usize>) {
        for (index, what) in std::mem::take(&mut self.emitted) {
            match what {
                Emitted::Open(id) => {
                    if refused.contains(&index) || !kernel.tables.contains_key(&TableId(id)) {
                        // The kernel did not seat it: there is no pool, so there is no table.
                        self.tables.remove(&id);
                        self.touch_table(id);
                    }
                }
                Emitted::Close(id) => {
                    if refused.contains(&index) && kernel.tables.contains_key(&TableId(id)) {
                        if let Some(table) = self.tables.get_mut(&id) {
                            table.stage = Stage::Broken;
                        }
                    } else {
                        // A finished table is settled and dropped (KNOWN-GAPS).
                        self.tables.remove(&id);
                    }
                    self.touch_table(id);
                }
                Emitted::Other => {}
            }
        }
    }

    /// Step 4 of a block: the kernel held a buy-in for `key` in `lobby`, with this commitment.
    pub fn entered(&mut self, kernel: &Kernel, lobby: Lobby, key: AccountId, commit: Commit) {
        let Some(hold) = kernel.holds.get(&(lobby, key)) else {
            return;
        };
        let tick_ms = self
            .rules
            .tiers
            .get(lobby.tier as usize)
            .map_or(0, |t| t.tick_ms);
        let clock = self.clock;
        let state = self.lobbies.entry(lobby).or_insert_with(|| LobbyState {
            last_tick: if tick_ms > 0 {
                (clock / tick_ms) as u64
            } else {
                0
            },
            ..LobbyState::default()
        });
        state.entrants.insert(
            key,
            Entrant {
                commit,
                entered_at: clock,
                order: self.next_order,
                waited: 0,
                bound: hold.bound == hold.amount,
                bot: hold.payee == Payee::Bots,
            },
        );
        self.next_order += 1;
        self.touch_lobby(&lobby);
        self.dirty.insert(GLOBALS.to_vec());
    }

    /// Mark a table as closed in this block without a division, as if the table layer had handed
    /// the kernel one. Only for the test of what happens when the kernel refuses a division.
    #[cfg(feature = "testgames")]
    pub fn force_close_for_test(&mut self, id: u64, items: &mut Vec<Item>) {
        self.emitted.clear();
        self.push(
            items,
            TableInput::Settle {
                table: TableId(id),
                split: Vec::new(),
            },
            Emitted::Close(id),
        );
    }

    /// The hash of a heat's log, as its settlement reports it.
    pub fn log_hash(log: &str) -> Hash {
        hash_log(log)
    }

    /// Whether every table's heat is still running or waiting: none is in a state the next block
    /// cannot move. For tests.
    pub fn consistent(&self) -> bool {
        self.tables
            .values()
            .all(|t| t.heat.status() != HeatStatus::Lobby && t.seats.len() == t.penalties.len())
    }
}
