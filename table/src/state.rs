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
use crate::games::{catalogue, game, BindCtx, Game, Play};
use crate::rules::{Event, FaultKind, Refusal, Rules};
use crate::seating::{seat, Entrant as TickEntrant, SeatingRules};
use crate::snapshot::Fed;
use mine_core::{
    hash_log, hex, keccak256, payouts, rank_by, Action, Hash, HeatEvent, HeatStatus, Json,
};
use mine_kernel::{
    rules::rake_of, AccountId, GameId, Item, Lobby, Payee, State as Kernel, TableId, TableInput,
    TableKind, Tx, TxBody,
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
    /// An open act phase of a table with house seats ended at `end`. The engine is held there
    /// until the seed of view `target` is known, the first view after the block that closed the
    /// phase: the house seats' moves are drawn from it (`house_draw`), so nobody could know them
    /// while any seat could still choose.
    House {
        /// The round.
        round: u32,
        /// When the act phase ended.
        end: i64,
        /// The view whose seed the house seats draw from.
        target: SeedId,
    },
    /// A sealed act phase ended at `end` (GDD 10.5): no action was shown while it ran, only
    /// seals. Each seat that sealed sends what it sealed until the first block that is both at or
    /// past `until` on the table's clock and at least the rules' `window_blocks` after `closed`.
    Reveal {
        /// The round.
        round: u32,
        /// When the window ends, on the table's clock.
        until: i64,
        /// When the act phase ended.
        end: i64,
        /// The view whose seed the house seats draw from: the first after the block that closed
        /// the sealing.
        target: SeedId,
        /// The height of the block that closed the sealing: the window is open for at least the
        /// rules' `window_blocks` blocks after it, as the opening window is.
        closed: u64,
    },
    /// The reveal window is over. Once the seed of `target` is known, the next block hands the
    /// engine the house seats' actions and every revealed action, at their seal times, and closes
    /// the phase.
    Revealed {
        /// The round.
        round: u32,
        /// When the act phase ended.
        end: i64,
        /// The view whose seed the house seats draw from.
        target: SeedId,
        /// When a seat sealed and did not reveal: the view after the block that ended the reveal
        /// window. What is played for such a seat (`Play::withheld`) is drawn from its seed, which
        /// did not exist while any seat could still choose between revealing and staying silent,
        /// so a seat cannot know where its silence would put its lantern or card.
        withheld: Option<SeedId>,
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
    /// A house seat: the chain plays it by the game's published house strategy. It sends nothing,
    /// opens no link and is never counted as missing one.
    pub house: bool,
}

/// One seat's seal in a sealed act phase, and what it revealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seal {
    /// The seat.
    pub seat: usize,
    /// `seal_hash` of what it will reveal.
    pub hash: Hash,
    /// When it sealed, on the table's clock: its actions are handed to the engine at this time.
    pub at: i64,
    /// The actions, once revealed.
    pub actions: Option<Vec<Action>>,
}

/// What a seat commits to in a sealed phase: keccak256 of `draupnir/seal/v1`, the table, the
/// engine's phase index, the seat (eight bytes, eight bytes, four bytes, big-endian), the salt
/// and the actions as one canonical JSON array. The seat and the phase are in it, so a seal cannot
/// be copied to another seat or played again in another phase.
pub fn seal_hash(table: u64, phase: usize, seat: usize, salt: &Hash, actions: &str) -> Hash {
    let mut data = b"draupnir/seal/v1".to_vec();
    data.extend_from_slice(&table.to_be_bytes());
    data.extend_from_slice(&(phase as u64).to_be_bytes());
    data.extend_from_slice(&(seat as u32).to_be_bytes());
    data.extend_from_slice(salt);
    data.extend_from_slice(actions.as_bytes());
    keccak256(&data)
}

/// What the house seats of a table draw from for a phase: keccak256 of `draupnir/house-draw/v1`,
/// the table's house seed and the chain's seed of the first view after the block that closed the
/// phase. That seed is a threshold signature no one short of a quorum of validators can make or
/// know before the view; the house seed (the heat's seed, which mixes every seat's commitment,
/// and each round's seed) keeps one view's seed from serving two tables alike.
pub fn house_draw(house_seed: &Hash, chain_seed: &Hash) -> Hash {
    let mut data = b"draupnir/house-draw/v1".to_vec();
    data.extend_from_slice(house_seed);
    data.extend_from_slice(chain_seed);
    keccak256(&data)
}

/// How a heat's seats are placed when its pool is divided: by `adjusted`, the game's `scores` less
/// what missed openings took, and among seats level on that by the game's tie-break `keys`.
///
/// A skill table's tie round is played among seats level on the game's own scores
/// (`kit::tied_for_paid`), so its keys order only seats that were level there too. Where a
/// penalty brings a seat level with one it never played off, the keys of that whole group are
/// set aside and the group shares the places it spans, as seats with no tie-break do.
pub fn settle_places(adjusted: &[i64], scores: &[i64], keys: Option<&[i64]>) -> Vec<Vec<usize>> {
    let Some(keys) = keys else {
        return rank_by(adjusted, None).places;
    };
    let mut fair: Vec<i64> = (0..adjusted.len())
        .map(|s| keys.get(s).copied().unwrap_or(0))
        .collect();
    for seat in 0..adjusted.len() {
        let level = (0..adjusted.len()).filter(|&o| adjusted[o] == adjusted[seat]);
        if level.clone().any(|o| scores.get(o) != scores.get(seat)) {
            for o in level {
                fair[o] = 0;
            }
        }
    }
    rank_by(adjusted, Some(&fair)).places
}

/// Shares `total` across `weights`, floors plus the leftover to the seats of the largest
/// weights (ties to the lower seat): a whole-number split that sums exactly to `total`, in the
/// weights it was denominated in. All zeros when there is nothing or no weight to share.
/// This is the deterministic-sum rule RAKE attribution uses (`docs/build/RAKE.md` §2.2).
pub fn apportion(total: u128, weights: &[u128]) -> Vec<u128> {
    let whole: u128 = weights.iter().sum();
    if total == 0 || whole == 0 {
        return vec![0; weights.len()];
    }
    let mut shares: Vec<u128> = weights
        .iter()
        .map(|w| total.saturating_mul(*w) / whole)
        .collect();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| weights[b].cmp(&weights[a]).then(a.cmp(&b)));
    let mut left = total - shares.iter().sum::<u128>();
    for &seat in order.iter().cycle() {
        if left == 0 {
            break;
        }
        shares[seat] += 1;
        left -= 1;
    }
    shares
}

/// The most actions one seal may hold.
pub const MAX_SEALED: usize = 16;

/// The two actions a seat sends for a sealed phase: the seal now, and the reveal in the window
/// after the phase. `actions` is what the seat would have sent openly, in order.
pub fn seal_and_reveal(
    table: u64,
    phase: usize,
    seat: usize,
    salt: &Hash,
    actions: &[Action],
) -> (Action, Action) {
    let list = Json::Arr(actions.iter().map(Action::to_json).collect()).canonical();
    let hash = seal_hash(table, phase, seat, salt, &list);
    (
        Action::new("seal").with_str("hash", &hex(&hash)),
        Action::new("reveal")
            .with_str("actions", &list)
            .with_str("salt", &hex(salt)),
    )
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
    /// What the house seats draw from: the heat's own seed, then each round's seed folded in.
    pub(crate) house_seed: Hash,
    /// The seals of the sealed phase in play, in the order they were sent.
    pub(crate) seals: Vec<Seal>,
    /// The phase was held past its clock (seals to reveal, or house seats to draw for), and its
    /// actions were just handed over: its close opens the window from now. Set and cleared inside
    /// one step of one block, so it is false between blocks and no snapshot carries it.
    pub(crate) held: bool,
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
            house_seed: self.house_seed,
            seals: self.seals.clone(),
            held: self.held,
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
        Stage::House { round, end, target } => Json::obj([
            ("t", Json::from("house")),
            ("round", Json::from(*round)),
            ("end", Json::Int(*end)),
            ("term", Json::from(target.term.to_string())),
            ("view", Json::from(target.view.to_string())),
        ]),
        Stage::Reveal {
            round,
            until,
            end,
            target,
            closed,
        } => Json::obj([
            ("t", Json::from("reveal")),
            ("round", Json::from(*round)),
            ("until", Json::Int(*until)),
            ("closed", Json::from(closed.to_string())),
            ("end", Json::Int(*end)),
            ("term", Json::from(target.term.to_string())),
            ("view", Json::from(target.view.to_string())),
        ]),
        Stage::Revealed {
            round,
            end,
            target,
            withheld,
        } => {
            let mut fields = vec![
                ("t", Json::from("revealed")),
                ("round", Json::from(*round)),
                ("end", Json::Int(*end)),
                ("term", Json::from(target.term.to_string())),
                ("view", Json::from(target.view.to_string())),
            ];
            if let Some(w) = withheld {
                fields.push(("withheldTerm", Json::from(w.term.to_string())));
                fields.push(("withheldView", Json::from(w.view.to_string())));
            }
            Json::obj(fields)
        }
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
            // The round as seats are told it: the opening's number, one after another.
            ("round", Json::from(self.heat.opening())),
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
            ("house", Json::arr(self.seats.iter().map(|s| s.house))),
            ("sealed", Json::arr(self.seals.iter().map(|s| s.seat))),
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
            ("houseSeed", Json::from(hex(&self.house_seed))),
            (
                "seals",
                Json::Arr(
                    self.seals
                        .iter()
                        .map(|s| {
                            Json::obj([
                                ("seat", Json::from(s.seat)),
                                ("hash", Json::from(hex(&s.hash))),
                                ("at", Json::Int(s.at)),
                                (
                                    "actions",
                                    s.actions.as_ref().map_or(Json::Null, |a| {
                                        Json::Arr(a.iter().map(Action::to_json).collect())
                                    }),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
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
    /// The game it asked for. None: whatever its tier's rotation plays when it is seated.
    pub game: Option<GameId>,
    /// A house seat the chain bought in itself (GDD decision 62): it is played by the chain and
    /// has no commitment.
    pub house: bool,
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
    /// The table layer bought in a house seat for a game in a lobby.
    House(Lobby, AccountId, GameId),
    Other,
}

/// After the kernel refuses a house seat's buy-in (the bot pool's budget is spent), none is
/// asked for again for this long.
const HOUSE_BACKOFF_MS: i64 = 60_000;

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
    /// No house seat is bought in before this time on the table's clock.
    pub(crate) house_wait: i64,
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
            house_wait: 0,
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
                out.extend_from_slice(&self.house_wait.to_be_bytes());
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
                    out.push(u8::from(e.bound) | (u8::from(e.bot) << 1) | (u8::from(e.house) << 2));
                    out.extend_from_slice(&e.game.map_or(0, |g| g.0).to_be_bytes());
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
        let window = self.rules.window_ms;
        let table = self.tables.get_mut(&id).expect("the table exists");
        match table.stage.clone() {
            Stage::Play => {
                // An act phase whose clock has ended is held there if it is sealed (the seals are
                // opened first) or if house seats sit at the table (they move at the close, by
                // their published strategy, drawing from a seed nobody knew before it: GDD
                // decisions 62 and 64, and docs/build/GAMES.md). The block that holds it takes no
                // more actions, so every seat's choice is in a block before the seed's view.
                let end = table.heat.phase_end().unwrap_or(clock);
                let house = table.seats.iter().any(|s| s.house);
                if table.heat.acting() && clock >= end && (table.heat.sealed() || house) {
                    let round = table.heat.opening();
                    table.stage = if table.heat.sealed() {
                        Stage::Reveal {
                            round,
                            until: end + window,
                            end,
                            target: ctx.next,
                            closed: ctx.height,
                        }
                    } else {
                        Stage::House {
                            round,
                            end,
                            target: ctx.next,
                        }
                    };
                    self.touch_table(id);
                    return;
                }
                let events = table.tick(clock);
                if !events.is_empty() {
                    self.handle(id, events, kernel, items, out);
                }
            }
            Stage::House { end, target, .. } => {
                let Some(seed) = ctx.seeds.get(&target) else {
                    return;
                };
                let draw = house_draw(&table.house_seed, seed);
                let mut events = Self::house_moves(table, end - 1, &draw);
                table.held = true;
                table.stage = Stage::Play;
                events.extend(table.tick(end));
                events.extend(table.tick(clock));
                self.handle(id, events, kernel, items, out);
                if let Some(table) = self.tables.get_mut(&id) {
                    table.held = false;
                }
            }
            Stage::Revealed {
                end,
                target,
                withheld,
                ..
            } => {
                let Some(seed) = ctx.seeds.get(&target) else {
                    return;
                };
                // What is played for a silent seat waits for the seed of the view after the
                // window's last block: one more block, and only in a round where a seat was silent.
                let late = match withheld.map(|w| ctx.seeds.get(&w)) {
                    Some(None) => return,
                    Some(Some(seed)) => Some(house_draw(&table.house_seed, seed)),
                    None => None,
                };
                // The house seats' choices first, from the state as the phase ended and a draw
                // fixed after the sealing closed; then every revealed action at the time it was
                // sealed. Nobody saw another seat's choice, the house's included.
                let draw = house_draw(&table.house_seed, seed);
                let mut events = Self::house_moves(table, end - 1, &draw);
                let mut seals = std::mem::take(&mut table.seals);
                seals.sort_by_key(|s| s.at);
                for seal in seals {
                    // A seat that sealed and did not reveal has what it could have committed
                    // played for it, at its worst, by the game's rule (GDD 10.5, "anything it
                    // committed is spent"), from a draw fixed only after the window closed; its
                    // round scores nothing.
                    let actions = match (seal.actions, &late) {
                        (Some(actions), _) => actions,
                        (None, Some(draw)) => table.heat.withheld(seal.seat, draw),
                        (None, None) => Vec::new(),
                    };
                    for action in actions {
                        events.extend(table.act(seal.seat, &action, seal.at.min(end - 1)).1);
                    }
                }
                table.held = true;
                table.stage = Stage::Play;
                events.extend(table.tick(end));
                events.extend(table.tick(clock));
                self.handle(id, events, kernel, items, out);
                if let Some(table) = self.tables.get_mut(&id) {
                    table.held = false;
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
                // The `view + 1` threshold BLS VRF seed eliminates last-revealer bias directly;
                // active rounds never stall in `Stage::Delay` waiting on non-succinct `HashDelay`.
                let value = mix(id, round, seed, &table.opened_now, &table.actions_root);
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
            Stage::Delay {
                round,
                input,
                window_end,
            } => {
                // Legacy snapshot compatibility: never stall waiting on `HashDelay`.
                self.deliver(
                    id,
                    round,
                    round_seed(&input),
                    window_end,
                    kernel,
                    items,
                    out,
                );
            }
            Stage::Opening { .. } | Stage::Reveal { .. } | Stage::Done | Stage::Broken => {}
        }
    }

    /// What every house seat of a table sends at `at`, the phase's last instant, handed to the
    /// engine. Their actions are not folded into the actions' hash: they are the chain's own,
    /// computed from what the leaf holds and the seed of the stage's target view, and no
    /// transaction carries them.
    fn house_moves(table: &mut Table, at: i64, draw: &Hash) -> Vec<HeatEvent> {
        let mut events = Vec::new();
        for seat in 0..table.seats.len() {
            if !table.seats[seat].house {
                continue;
            }
            for action in table.heat.house(seat, at, draw) {
                events.extend(table.act(seat, &action, at).1);
            }
        }
        events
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
        // `round` is the opening's number; the engine is given the seed under its own number
        // for the round, which is the same for every game whose rounds follow one another.
        let wanted = table.heat.seed_wanted().unwrap_or(round);
        table.give_seed(wanted, seed);
        let mut folded = table.house_seed.to_vec();
        folded.extend_from_slice(&seed);
        table.house_seed = keccak256(&folded);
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
        // A rating is counted in lowest buy-ins as the ladder stands.
        let unit = kernel.buy_in(0).unwrap_or(self.rules.unit).max(1);
        let rake = {
            let p = &kernel.params;
            |pool| {
                let r = rake_of(pool, p.rake_burn_bps, p.rake_places_bps, p.rake_stakers_bps);
                r.burned + r.places + r.stakers
            }
        };
        let clock = self.clock;
        let table = self.tables.get_mut(&id).expect("the table exists");
        let worst = game(table.game).map_or(0, |g| g.worst_round);
        let span = game(table.game).map_or(1, |g| g.round_span.max(1));
        let payout = table.heat.payout_bps();
        let mut closed = None;
        for event in events {
            out.push(Event::Heat {
                table: id,
                what: event.to_json(),
            });
            match event {
                HeatEvent::Phase { phase, .. } => {
                    // A round of scoring is complete when the game's round leaves its span: a
                    // miss anywhere in a Blackjack hand holds until the hand is paid.
                    if phase.round / span != table.round / span {
                        Self::complete_round(table, worst);
                    }
                    table.round = phase.round;
                }
                HeatEvent::Closed { at, round } => {
                    table.round = round;
                    // Seats are told the opening's number, and open that link of their chains.
                    let round = table.heat.opening();
                    table.opened_now = vec![None; table.seats.len()];
                    // After a held close the links' window opens now, not at the phase's end.
                    let from = if table.held { clock.max(at) } else { at };
                    table.stage = Stage::Opening {
                        round,
                        until: from + window,
                        closed: height,
                    };
                }
                HeatEvent::Over { result, .. } => {
                    Self::complete_round(table, worst);
                    if let Some(cash) = table.heat.cash_out() {
                        // A pot game (POKER-HEADSUP §6): the pool is divided as the game says,
                        // the rake charged on `pot`. `rake_by_seat` is denominated in each
                        // seat's contribution into the pot; the cost to each payout in its
                        // share of it.
                        let taken = rake(cash.pot);
                        let rake_cost = apportion(taken, &cash.pot_shares);
                        let split: Vec<u128> = cash
                            .gross
                            .iter()
                            .zip(&rake_cost)
                            .map(|(g, r)| g - r)
                            .collect();
                        let rake_by_seat = apportion(taken, &cash.weights);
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
                                if seat.house {
                                    continue;
                                }
                                let change = (*paid as i128 - buy_in as i128) / unit as i128;
                                *self.ratings.entry(seat.key).or_insert(0) += change as i64;
                                self.dirty.insert(rating_key(&seat.key));
                            }
                        }
                        table.stage = Stage::Done;
                        self.stats.settled += 1;
                        closed = Some(TableInput::SettlePot {
                            table: TableId(id),
                            pot: cash.pot,
                            split,
                            rake_by_seat,
                        });
                        continue;
                    }
                    let adjusted = table.adjusted();
                    // Seats level on score are ordered by the game's tie-break where it has one
                    // (the skill tables' tie round); otherwise they share the places they span.
                    let places = settle_places(
                        &adjusted,
                        &table.heat.scores(),
                        table.heat.tiebreak().as_deref(),
                    );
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
                        // A house seat has no rating: it is never banded.
                        for (seat, paid) in table.seats.iter().zip(&split) {
                            if seat.house {
                                continue;
                            }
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
                    let keys = table.heat.tiebreak();
                    let standings = table.standings.as_ref().map(|s| {
                        payouts(
                            // `base` is the game's own scores at the same completed round.
                            &settle_places(s, &table.base, keys.as_deref()),
                            &payout,
                            table.pool - rake(table.pool),
                        )
                    });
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
        // The buy-in as the ladder stands, which is what the kernel held (GDD 9.3).
        let Some(buy_in) = kernel.buy_in(lobby.tier) else {
            return false;
        };
        let state = &self.lobbies[&lobby];
        let commits: Vec<Commit> = keys.iter().map(|k| state.entrants[k].commit).collect();
        let house: Vec<bool> = keys.iter().map(|k| state.entrants[k].house).collect();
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
        let bind = BindCtx {
            chain_id: self.rules.chain_id,
            table: id,
            hand: id,
            roster: keys.iter().map(|k| k.0).collect(),
        };
        let Ok(mut heat) = play.heat(id, keys.len(), buy_in, tier.timing, init, &bind) else {
            return false;
        };
        let names: Vec<String> = keys.iter().map(name_of).collect();
        let Ok(events) = heat.start(id, &names, &house, self.clock) else {
            return false;
        };
        let mut house_seed = b"draupnir/house-seed/v1".to_vec();
        house_seed.extend_from_slice(&init);
        let n = keys.len();
        let table = Table {
            id,
            game: play.id,
            lobby,
            pool: buy_in * n as u128,
            seats: keys
                .iter()
                .zip(&commits)
                .zip(&house)
                .map(|((key, c), house)| SeatState {
                    key: *key,
                    links: Links::new(c.rounds),
                    cards: c.cards,
                    last_seq: 0,
                    misses: 0,
                    house: *house,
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
            house_seed: keccak256(&house_seed),
            seals: Vec::new(),
            held: false,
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
                refundable: play.refundable,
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

    /// The game an entrant plays: the one it asked for, or the tier's rotation's at `turn`. None
    /// if that game is suspended or not in this binary.
    fn game_of(&self, e: &Entrant, tier: u8, turn: u64, kernel: &Kernel) -> Option<&'static Game> {
        match e.game {
            Some(id) => game(id).filter(|_| !kernel.suspended.contains(&id)),
            None => self.game_for(tier, turn, kernel),
        }
    }

    /// The games the entrants of a lobby wait for, in the order the first of each entered.
    fn games_waited(&self, lobby: Lobby, turn: u64, kernel: &Kernel) -> Vec<&'static Game> {
        let mut waiting: Vec<&Entrant> = self.lobbies[&lobby].entrants.values().collect();
        waiting.sort_by_key(|e| e.order);
        let mut games: Vec<&'static Game> = Vec::new();
        for e in waiting {
            if let Some(g) = self.game_of(e, lobby.tier, turn, kernel) {
                if !games.iter().any(|x| x.id == g.id) {
                    games.push(g);
                }
            }
        }
        games
    }

    /// The lowest tier (GDD section 11), one game at a time: a lobby is a (tier, game) pair. A
    /// seat that bought in with bound MINE starts at once at a table kept waiting by house seats;
    /// everyone else starts when the free seats have filled, beside the game's minimum of house
    /// seats (GDD section 7, decision 62). House seats are the project bots' keys: bought in by an
    /// outside process as before, or by the chain itself (`Rules::house_seats`).
    fn lowest(
        &mut self,
        lobby: Lobby,
        kernel: &Kernel,
        ctx: &Ctx,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        let turn = self.stats.seated;
        for play in self.games_waited(lobby, turn, kernel) {
            let seats = self.rules.lowest_seats.clamp(play.seats.0, play.seats.1);
            // The game's minimum of house seats keeps a table of people who play with bound
            // MINE; a table of people who do not keeps it only under `house_floor`.
            let floor = if self.rules.house_seats {
                play.house_min.min(seats - 1)
            } else {
                0
            };
            let house_min = if self.rules.house_floor { floor } else { 0 };
            loop {
                let state = &self.lobbies[&lobby];
                let mut waiting: Vec<(&AccountId, &Entrant)> = state
                    .entrants
                    .iter()
                    .filter(|(_, e)| {
                        self.game_of(e, lobby.tier, turn, kernel)
                            .is_some_and(|g| g.id == play.id)
                    })
                    .collect();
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
                // A bot's buy-in sits at a waiting table only beside buy-ins of bound MINE
                // (invariant 6), and a table keeps at least the game's minimum of house seats.
                let keys = if !bound.is_empty() && bots.len() >= floor.max(1) {
                    let mut keys: Vec<AccountId> =
                        bound.into_iter().take(seats - floor.max(1)).collect();
                    let fill = seats - keys.len();
                    keys.extend(bots.into_iter().take(fill));
                    keys
                } else if others.len() + house_min >= seats && bots.len() >= house_min {
                    let mut keys: Vec<AccountId> =
                        others.into_iter().take(seats - house_min).collect();
                    keys.extend(bots.into_iter().take(house_min));
                    keys
                } else {
                    break;
                };
                if keys.len() < play.seats.0
                    || !self.open(lobby, play, keys, None, kernel, ctx, items, out)
                {
                    break;
                }
            }
            if self.rules.house_seats {
                self.ask_house(lobby, play, seats, floor, house_min, turn, kernel, items);
            }
        }
        self.dismiss_house(lobby, turn, kernel, items, out);
        self.expire(lobby, items, out);
    }

    /// Buy in the house seats a game's waiting entrants need, from the project bots' keys: the
    /// chain's own (GDD decisions 62 and 64). Each is a kernel `Enter` for a bot key, which the
    /// kernel pays from the bot pool under its own daily budget; nothing else can be named.
    #[allow(clippy::too_many_arguments)]
    fn ask_house(
        &mut self,
        lobby: Lobby,
        play: &'static Game,
        seats: usize,
        floor: usize,
        house_min: usize,
        turn: u64,
        kernel: &Kernel,
        items: &mut Vec<Item>,
    ) {
        if self.clock < self.house_wait {
            return;
        }
        let state = &self.lobbies[&lobby];
        let ours: Vec<&Entrant> = state
            .entrants
            .values()
            .filter(|e| {
                self.game_of(e, lobby.tier, turn, kernel)
                    .is_some_and(|g| g.id == play.id)
            })
            .collect();
        let bound = ours.iter().filter(|e| e.bound && !e.bot).count();
        let others = ours.iter().filter(|e| !e.bot).count();
        let bots = ours.iter().filter(|e| e.bot).count();
        let want = if bound > 0 {
            seats - bound.min(seats - floor.max(1))
        } else if house_min > 0 && others + house_min >= seats {
            house_min
        } else {
            0
        };
        let asked = self
            .emitted
            .iter()
            .filter(|(_, e)| matches!(e, Emitted::House(l, _, g) if *l == lobby && *g == play.id))
            .count();
        let need = want.saturating_sub(bots + asked);
        self.buy_house(lobby, play, need, kernel, items);
    }

    /// Hand the kernel a buy-in for each of `need` house seats of a game in a lobby, from the
    /// project bots' keys that hold none there.
    fn buy_house(
        &mut self,
        lobby: Lobby,
        play: &'static Game,
        need: usize,
        kernel: &Kernel,
        items: &mut Vec<Item>,
    ) {
        if need == 0 || self.clock < self.house_wait {
            return;
        }
        let state = &self.lobbies[&lobby];
        let busy: BTreeSet<AccountId> = self
            .emitted
            .iter()
            .filter_map(|(_, e)| match e {
                Emitted::House(l, k, _) if *l == lobby => Some(*k),
                _ => None,
            })
            .collect();
        // From the end of the list: a process outside the chain that still drives bot keys
        // (`mine-web-dev house`) takes them from the start, and the two do not race for a nonce.
        let free: Vec<AccountId> = kernel
            .params
            .keys
            .bots
            .iter()
            .rev()
            .filter(|k| {
                !kernel.holds.contains_key(&(lobby, **k))
                    && !state.entrants.contains_key(k)
                    && !busy.contains(k)
            })
            .take(need)
            .copied()
            .collect();
        for key in free {
            let Some(account) = kernel.accounts.get(&key) else {
                continue;
            };
            // Earlier buy-ins of this key in this block, in other lobbies, spend its nonce first.
            let earlier = self
                .emitted
                .iter()
                .filter(|(_, e)| matches!(e, Emitted::House(_, k, _) if *k == key))
                .count() as u64;
            self.emitted
                .push((items.len(), Emitted::House(lobby, key, play.id)));
            items.push(Item::Tx(Tx {
                signer: key,
                nonce: account.nonce + earlier,
                body: TxBody::Enter { lobby },
            }));
        }
    }

    /// The chain's own house seats leave a game no person waits for any more.
    fn dismiss_house(
        &mut self,
        lobby: Lobby,
        turn: u64,
        kernel: &Kernel,
        items: &mut Vec<Item>,
        out: &mut Vec<Event>,
    ) {
        let state = &self.lobbies[&lobby];
        let wanted: BTreeSet<u32> = state
            .entrants
            .values()
            .filter(|e| !e.bot)
            .filter_map(|e| self.game_of(e, lobby.tier, turn, kernel))
            .map(|g| g.id.0)
            .collect();
        let idle: Vec<AccountId> = state
            .entrants
            .iter()
            .filter(|(_, e)| {
                e.house
                    && !self
                        .game_of(e, lobby.tier, turn, kernel)
                        .is_some_and(|g| wanted.contains(&g.id.0))
            })
            .map(|(k, _)| *k)
            .collect();
        for key in idle {
            self.release(lobby, key, items, out);
        }
    }

    /// The batched seating rules for one game: the tier's, never past the game's own range. A
    /// six-seat game is seated at tables of six, an eight-seat game at six to eight, ten-seat
    /// Hold'em at six to ten (D-420). Before this a six-seat game's tick of seven or eight made a
    /// table its engine refused, and its people rolled until their buy-ins were released.
    fn seating_for(&self, play: &Game) -> SeatingRules {
        let tier = self.rules.seating;
        let max_seats = tier.max_seats.min(play.seats.1).max(play.seats.0);
        SeatingRules {
            min_seats: tier.min_seats.min(max_seats).max(play.seats.0),
            max_seats,
            ..tier
        }
    }

    /// How many house seats a table of `play` keeps at a batched tier: the game's minimum, where
    /// the chain seats house seats and public tables keep the minimum, and never so many that
    /// fewer than two seats are left for people.
    fn house_at_batched(&self, play: &Game) -> usize {
        if !(self.rules.house_seats && self.rules.house_floor) {
            return 0;
        }
        play.house_min
            .min(self.seating_for(play).max_seats.saturating_sub(2))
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
            let state = &self.lobbies[&lobby];
            // A lobby is a (tier, game) pair: each game asked for is seated on its own, and an
            // entrant that asked for none plays the tick's game from the rotation.
            let mut groups: Vec<(Option<&'static Game>, Vec<TickEntrant>)> = Vec::new();
            for key in &pending.frozen {
                let Some(e) = state.entrants.get(key) else {
                    continue;
                };
                let play = match e.game {
                    Some(id) => game(id).filter(|_| !kernel.suspended.contains(&id)),
                    None => self.game_for(lobby.tier, pending.tick, kernel),
                };
                let entrant = TickEntrant {
                    key: *key,
                    rating: self.ratings.get(key).copied().unwrap_or(0),
                    waited: e.waited,
                };
                match groups
                    .iter_mut()
                    .find(|(g, _)| g.map(|g| g.id) == play.map(|g| g.id))
                {
                    Some((_, list)) => list.push(entrant),
                    None => groups.push((play, vec![entrant])),
                }
            }
            self.touch_lobby(&lobby);
            let mut rolled = Vec::new();
            for (play, frozen) in groups {
                let mut tagged = seed.to_vec();
                tagged.extend_from_slice(b"draupnir/tick/v1");
                tagged.push(lobby.tier);
                tagged.extend_from_slice(&pending.tick.to_be_bytes());
                let Some(play) = play else {
                    rolled.extend(frozen.iter().map(|e| e.key));
                    continue;
                };
                if Some(play.id)
                    != self
                        .game_for(lobby.tier, pending.tick, kernel)
                        .map(|g| g.id)
                {
                    // A game other than the rotation's is shuffled under its own tag.
                    tagged.extend_from_slice(&play.id.0.to_be_bytes());
                }
                // Every table keeps its game's minimum of house seats (GDD section 7; decision
                // 62): the people of a tick are seated at tables that many seats smaller, and
                // each table is then given house seats the chain bought in when the tick froze.
                let house = self.house_at_batched(play);
                let own = self.seating_for(play);
                let rules = SeatingRules {
                    min_seats: own.min_seats.saturating_sub(house).max(1),
                    max_seats: own.max_seats.saturating_sub(house).max(1),
                    ..own
                };
                let seating = seat(&frozen, &keccak256(&tagged), &rules);
                rolled.extend(seating.rolled);
                let mut spare: Vec<AccountId> = {
                    let mut list: Vec<(&AccountId, &Entrant)> = self.lobbies[&lobby]
                        .entrants
                        .iter()
                        .filter(|(_, e)| e.house && e.game == Some(play.id))
                        .collect();
                    list.sort_by_key(|(_, e)| e.order);
                    list.into_iter().map(|(k, _)| *k).collect()
                };
                for mut keys in seating.tables {
                    // A table the bot pool could not give its house seats is not seated: its
                    // people wait for the next tick.
                    if spare.len() < house {
                        rolled.extend(keys);
                        continue;
                    }
                    let people = keys.len();
                    keys.extend(spare.drain(..house));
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
                        rolled.extend(keys.into_iter().take(people));
                    }
                }
            }
            // House seats no table took are released in full; the next tick buys its own.
            let idle: Vec<AccountId> = self.lobbies[&lobby]
                .entrants
                .iter()
                .filter(|(_, e)| e.house)
                .map(|(k, _)| *k)
                .collect();
            for key in idle {
                self.release(lobby, key, items, out);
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
                    frozen: frozen.clone(),
                });
                // The house seats the tick's tables will need are bought in now, one block
                // before the seed that seats them: as many tables as the people of each game
                // can make, counted without the bands, which can only make fewer.
                let mut games: Vec<(&'static Game, usize)> = Vec::new();
                for key in &frozen {
                    let Some(e) = self.lobbies[&lobby].entrants.get(key) else {
                        continue;
                    };
                    let play = match e.game {
                        Some(id) => game(id).filter(|_| !kernel.suspended.contains(&id)),
                        None => self.game_for(lobby.tier, now_tick, kernel),
                    };
                    let Some(play) = play else {
                        continue;
                    };
                    match games.iter_mut().find(|(g, _)| g.id == play.id) {
                        Some((_, n)) => *n += 1,
                        None => games.push((play, 1)),
                    }
                }
                for (play, people) in games {
                    let house = self.house_at_batched(play);
                    if house == 0 {
                        continue;
                    }
                    let least = self.seating_for(play).min_seats.saturating_sub(house).max(1);
                    self.buy_house(lobby, play, (people / least) * house, kernel, items);
                }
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
        // A house seat is the chain's: no key sends anything for it.
        if table.seats[seat].house {
            return Err(Refusal::NotSeated);
        }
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
                let parsed = Json::parse(action)
                    .ok()
                    .and_then(|j| Action::from_json(&j).ok())
                    .ok_or(Refusal::BadAction)?;
                let fold = |table: &mut Table| {
                    let mut data = table.actions_root.to_vec();
                    data.extend_from_slice(&(seat as u32).to_be_bytes());
                    data.extend_from_slice(parsed.to_json().canonical().as_bytes());
                    table.actions_root = keccak256(&data);
                };
                if parsed.kind == "reveal" {
                    let Stage::Reveal { .. } = table.stage else {
                        return Err(Refusal::Closed);
                    };
                    let phase = table.heat.phase_index();
                    let i = table
                        .seals
                        .iter()
                        .position(|s| s.seat == seat)
                        .ok_or(Refusal::Closed)?;
                    if table.seals[i].actions.is_some() {
                        return Err(Refusal::AlreadyOpened);
                    }
                    let (Some(list), Some(salt)) = (
                        parsed.str("actions"),
                        parsed.str("salt").and_then(mine_core::parse_hex),
                    ) else {
                        return Err(Refusal::BadAction);
                    };
                    let salt: Hash = salt.try_into().map_err(|_| Refusal::BadAction)?;
                    if seal_hash(id, phase, seat, &salt, list) != table.seals[i].hash {
                        return Err(Refusal::BadSeal);
                    }
                    let actions = Json::parse(list)
                        .ok()
                        .and_then(|j| {
                            j.as_arr()?
                                .iter()
                                .map(|a| Action::from_json(a).ok())
                                .collect::<Option<Vec<Action>>>()
                        })
                        .filter(|a| a.len() <= MAX_SEALED)
                        .ok_or(Refusal::BadAction)?;
                    table.seals[i].actions = Some(actions);
                    fold(table);
                    return Ok(());
                }
                if table.stage != Stage::Play || !table.heat.acting() {
                    return Err(Refusal::Closed);
                }
                if table.heat.sealed() {
                    // In a sealed phase a block shows only a seal; the actions come after it.
                    let hash = (parsed.kind == "seal")
                        .then(|| parsed.str("hash").and_then(mine_core::parse_hex))
                        .flatten()
                        .and_then(|h| Hash::try_from(h).ok())
                        .ok_or(Refusal::Sealed)?;
                    table.seals.retain(|s| s.seat != seat);
                    table.seals.push(Seal {
                        seat,
                        hash,
                        at: clock,
                        actions: None,
                    });
                    fold(table);
                    return Ok(());
                }
                let (refusal, events) = table.act(seat, &parsed, clock);
                if refusal.is_none() {
                    fold(table);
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

    /// Step 2 of a block: legacy delay result entry point kept for API compatibility.
    /// Active rounds never enter `Stage::Delay`, so any submitted delay answer is refused
    /// immediately without running non-succinct verification work.
    #[allow(clippy::too_many_arguments)]
    pub fn delay_result(
        &mut self,
        id: u64,
        _round: u32,
        _output: &DelayOutput,
        _delay: &dyn Delay,
        _kernel: &Kernel,
        _items: &mut Vec<Item>,
        _out: &mut Vec<Event>,
    ) -> Result<(), Refusal> {
        let _ = self.tables.get(&id).ok_or(Refusal::NoSuchTable)?;
        Err(Refusal::BadDelay)
    }

    /// Legacy query kept for API compatibility: no active table round waits for `HashDelay`.
    pub fn delays_wanted(&self) -> Vec<(u64, u32, Hash)> {
        Vec::new()
    }

    /// Step 3 of a block: every opening window that is over closes. This block is the opening
    /// block: the last that can hold a link for the round. The round then waits for the seed of
    /// the view after it.
    pub fn end(&mut self, ctx: &Ctx, out: &mut Vec<Event>) {
        let clock = self.clock;
        let ids: Vec<u64> = self.tables.keys().copied().collect();
        for id in ids {
            let table = self.tables.get_mut(&id).expect("the table exists");
            if let Stage::Reveal {
                round,
                until,
                end,
                target,
                closed,
            } = table.stage
            {
                // The reveal window ends as the opening window does: at the first block that is
                // past it on the table's clock and at least `window_blocks` after the block that
                // closed the sealing. A view nobody led must not cost a seat its reveal either.
                if clock >= until && ctx.height >= closed + self.rules.window_blocks {
                    // A seat that sealed and did not reveal has withheld its move: like a missed
                    // link, it is given the worst result the round allows.
                    for seal in table.seals.iter().filter(|s| s.actions.is_none()) {
                        let seat = seal.seat;
                        if !table.missed_now[seat] {
                            table.missed_now[seat] = true;
                            table.seats[seat].misses += 1;
                            self.stats.missed += 1;
                            out.push(Event::Missed {
                                table: id,
                                round,
                                seat,
                                misses: table.seats[seat].misses,
                            });
                        }
                    }
                    // A silent seat's play is drawn from the view after this block's.
                    let silent = table.seals.iter().any(|s| s.actions.is_none());
                    table.stage = Stage::Revealed {
                        round,
                        end,
                        target,
                        withheld: silent.then_some(ctx.next),
                    };
                    self.dirty.insert(table_key(id));
                }
                continue;
            }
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
                if table.opened_now[seat].is_none() && !table.seats[seat].house {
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
                Emitted::House(lobby, key, game) => {
                    let held = !refused.contains(&index)
                        && kernel
                            .holds
                            .get(&(lobby, key))
                            .is_some_and(|h| h.payee == Payee::Bots);
                    if held {
                        self.add_entrant(
                            lobby,
                            key,
                            Entrant {
                                commit: Commit {
                                    rounds: [0; 32],
                                    cards: [0; 32],
                                },
                                entered_at: self.clock,
                                order: 0,
                                waited: 0,
                                bound: false,
                                bot: true,
                                game: Some(game),
                                house: true,
                            },
                        );
                    } else {
                        // The bot pool's budget is spent, or the key was busy: wait a while.
                        self.house_wait = self.clock + HOUSE_BACKOFF_MS;
                        self.dirty.insert(GLOBALS.to_vec());
                    }
                }
                Emitted::Other => {}
            }
        }
    }

    /// Step 4 of a block: the kernel held a buy-in for `key` in `lobby`, with this commitment.
    /// It waits for its tier's rotation.
    pub fn entered(&mut self, kernel: &Kernel, lobby: Lobby, key: AccountId, commit: Commit) {
        self.entered_game(kernel, lobby, key, commit, None);
    }

    /// Step 4 of a block: the kernel held a buy-in for `key` in `lobby`, with this commitment,
    /// for `game`: a lobby is a (tier, game) pair. A game not in this binary is taken as none.
    pub fn entered_game(
        &mut self,
        kernel: &Kernel,
        lobby: Lobby,
        key: AccountId,
        commit: Commit,
        game: Option<GameId>,
    ) {
        let Some(hold) = kernel.holds.get(&(lobby, key)) else {
            return;
        };
        let game = game.filter(|id| catalogue().iter().any(|g| g.id == *id));
        let entrant = Entrant {
            commit,
            entered_at: self.clock,
            order: 0,
            waited: 0,
            bound: hold.bound == hold.amount,
            bot: hold.payee == Payee::Bots,
            game,
            house: false,
        };
        self.add_entrant(lobby, key, entrant);
    }

    fn add_entrant(&mut self, lobby: Lobby, key: AccountId, entrant: Entrant) {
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
                order: self.next_order,
                ..entrant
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
