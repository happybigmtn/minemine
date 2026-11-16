//! The table layer's state as bytes, for a snapshot a node restarts from or is sent by a peer.
//!
//! Lobbies, ratings, counters and each table's own fields are written as they are. A heat's
//! engine has no byte form (`games::Play` gives none, and a game's state is the game crate's), so
//! a table carries what its engine was given since it started: the start, every tick of the
//! clock, every action and every round's seed, in order ([`Fed`]). Decoding builds a fresh engine
//! from the catalogue and feeds it the same. The engine reads no clock and draws nothing of its
//! own, so it ends where the original stood.
//!
//! **What this does not prove.** Decoding checks shape only. Whether the state is the chain's is
//! decided by the node, which builds every leaf from what was decoded and compares the root with
//! one a finality certificate covers. A table's leaf commits to the engine's status, phase and
//! the game's whole state, and not to the list of what it was fed: two lists that leave the
//! engine in the same committed state are told apart by nothing here. A node that was sent such
//! a list would compute another root at some later block and stop following; it cannot be made
//! to accept a state the validators did not sign.
use crate::entropy::{Commit, Links};
use crate::games::{game, BindCtx};
use crate::rules::Rules;
use crate::state::{
    Entrant, LobbyState, PendingTick, Seal, SeatState, SeedId, Stage, Stats, Table, Tables,
    MAX_SEALED,
};
use mine_core::{hex, Action, Hash, Json};
use mine_kernel::{AccountId, GameId, Lobby};

/// One thing a heat's engine was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fed {
    /// The clock, moved to this time.
    Tick(i64),
    /// A seat's action, as canonical JSON, at this time. Refused ones are here too: the engine
    /// was asked, and is asked again.
    Act {
        /// The seat.
        seat: u32,
        /// The action.
        action: String,
        /// The table's time.
        now: i64,
    },
    /// A round's seed.
    Seed {
        /// The round.
        round: u32,
        /// The seed.
        seed: Hash,
    },
}

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn u128(&mut self, v: u128) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    fn hash(&mut self, v: &Hash) {
        self.0.extend_from_slice(v);
    }
    fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
    fn scores(&mut self, v: &[i64]) {
        self.u32(v.len() as u32);
        for s in v {
            self.i64(*s);
        }
    }
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn u128(&mut self) -> Option<u128> {
        Some(u128::from_be_bytes(self.take(16)?.try_into().ok()?))
    }
    fn hash(&mut self) -> Option<Hash> {
        self.take(32)?.try_into().ok()
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    /// A count of things that take at least `least` bytes each: checked against what is left, so
    /// that nothing is sized from a number the bytes cannot back.
    fn count(&mut self, least: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n.checked_mul(least.max(1))? <= self.0.len()).then_some(n)
    }
    fn scores(&mut self) -> Option<Vec<i64>> {
        let n = self.count(8)?;
        (0..n).map(|_| self.i64()).collect()
    }
}

fn write_stage(w: &mut W, stage: &Stage) {
    match stage {
        Stage::Play => w.u8(0),
        Stage::Opening {
            round,
            until,
            closed,
        } => {
            w.u8(1);
            w.u32(*round);
            w.i64(*until);
            w.u64(*closed);
        }
        Stage::Seed {
            round,
            target,
            window_end,
        } => {
            w.u8(2);
            w.u32(*round);
            w.u64(target.term);
            w.u64(target.view);
            w.i64(*window_end);
        }
        Stage::Delay {
            round,
            input,
            window_end,
        } => {
            w.u8(3);
            w.u32(*round);
            w.hash(input);
            w.i64(*window_end);
        }
        Stage::Done => w.u8(4),
        Stage::Broken => w.u8(5),
        Stage::House { round, end, target } => {
            w.u8(6);
            w.u32(*round);
            w.i64(*end);
            w.u64(target.term);
            w.u64(target.view);
        }
        Stage::Reveal {
            round,
            until,
            end,
            target,
            closed,
        } => {
            w.u8(7);
            w.u32(*round);
            w.i64(*until);
            w.i64(*end);
            w.u64(target.term);
            w.u64(target.view);
            w.u64(*closed);
        }
        Stage::Revealed {
            round,
            end,
            target,
            withheld,
        } => {
            // 8 as it always was; 9 when a seat was silent and its play waits for a later seed.
            w.u8(if withheld.is_some() { 9 } else { 8 });
            w.u32(*round);
            w.i64(*end);
            w.u64(target.term);
            w.u64(target.view);
            if let Some(late) = withheld {
                w.u64(late.term);
                w.u64(late.view);
            }
        }
    }
}

fn read_stage(r: &mut R<'_>) -> Option<Stage> {
    Some(match r.u8()? {
        0 => Stage::Play,
        1 => Stage::Opening {
            round: r.u32()?,
            until: r.i64()?,
            closed: r.u64()?,
        },
        2 => Stage::Seed {
            round: r.u32()?,
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
            window_end: r.i64()?,
        },
        3 => Stage::Delay {
            round: r.u32()?,
            input: r.hash()?,
            window_end: r.i64()?,
        },
        4 => Stage::Done,
        5 => Stage::Broken,
        6 => Stage::House {
            round: r.u32()?,
            end: r.i64()?,
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
        },
        7 => Stage::Reveal {
            round: r.u32()?,
            until: r.i64()?,
            end: r.i64()?,
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
            closed: r.u64()?,
        },
        tag @ (8 | 9) => Stage::Revealed {
            round: r.u32()?,
            end: r.i64()?,
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
            withheld: if tag == 9 {
                Some(SeedId {
                    term: r.u64()?,
                    view: r.u64()?,
                })
            } else {
                None
            },
        },
        _ => return None,
    })
}

fn write_table(w: &mut W, t: &Table) {
    w.u64(t.id);
    w.u32(t.game.0);
    w.u8(t.lobby.tier);
    w.u64(t.lobby.room);
    w.u128(t.pool);
    w.bool(t.delay);
    w.u32(t.seats.len() as u32);
    for s in &t.seats {
        w.hash(&s.key.0);
        w.0.extend_from_slice(&s.links.bytes());
        w.hash(&s.cards);
        w.u64(s.last_seq);
        w.u32(s.misses);
        w.bool(s.house);
    }
    write_stage(w, &t.stage);
    w.scores(&t.base);
    w.scores(&t.penalties);
    for missed in &t.missed_now {
        w.bool(*missed);
    }
    for link in &t.opened_now {
        match link {
            None => w.u8(0),
            Some(link) => {
                w.u8(1);
                w.hash(link);
            }
        }
    }
    match &t.standings {
        None => w.u8(0),
        Some(s) => {
            w.u8(1);
            w.scores(s);
        }
    }
    w.u32(t.round);
    w.hash(&t.actions_root);
    w.hash(&t.house_seed);
    w.u32(t.seals.len() as u32);
    for seal in &t.seals {
        w.u32(seal.seat as u32);
        w.hash(&seal.hash);
        w.i64(seal.at);
        match &seal.actions {
            None => w.u8(0),
            Some(actions) => {
                w.u8(1);
                w.u32(actions.len() as u32);
                for action in actions {
                    w.bytes(action.to_json().canonical().as_bytes());
                }
            }
        }
    }
    w.hash(&t.init);
    w.i64(t.started_at);
    w.u32(t.fed.len() as u32);
    for fed in &t.fed {
        match fed {
            Fed::Tick(now) => {
                w.u8(0);
                w.i64(*now);
            }
            Fed::Act { seat, action, now } => {
                w.u8(1);
                w.u32(*seat);
                w.bytes(action.as_bytes());
                w.i64(*now);
            }
            Fed::Seed { round, seed } => {
                w.u8(2);
                w.u32(*round);
                w.hash(seed);
            }
        }
    }
}

fn read_table(r: &mut R<'_>, rules: &Rules) -> Option<Table> {
    let id = r.u64()?;
    let game_id = GameId(r.u32()?);
    let lobby = Lobby {
        tier: r.u8()?,
        room: r.u64()?,
    };
    let pool = r.u128()?;
    let delay = r.bool()?;
    let n = r.count(32 + 36 + 32 + 8 + 4 + 1)?;
    let mut seats = Vec::new();
    for _ in 0..n {
        seats.push(SeatState {
            key: AccountId(r.hash()?),
            links: Links::from_parts(r.hash()?, r.u32()?),
            cards: r.hash()?,
            last_seq: r.u64()?,
            misses: r.u32()?,
            house: r.bool()?,
        });
    }
    let stage = read_stage(r)?;
    let base = r.scores()?;
    let penalties = r.scores()?;
    let missed_now = (0..n).map(|_| r.bool()).collect::<Option<Vec<_>>>()?;
    let opened_now = (0..n)
        .map(|_| match r.u8()? {
            0 => Some(None),
            1 => r.hash().map(Some),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let standings = match r.u8()? {
        0 => None,
        1 => Some(r.scores()?),
        _ => return None,
    };
    let round = r.u32()?;
    let actions_root = r.hash()?;
    let house_seed = r.hash()?;
    let mut seals = Vec::new();
    for _ in 0..r.count(4 + 32 + 8 + 1)? {
        let seat = r.u32()? as usize;
        let hash = r.hash()?;
        let at = r.i64()?;
        let actions = match r.u8()? {
            0 => None,
            1 => {
                let count = r.count(4)?;
                if count > MAX_SEALED {
                    return None;
                }
                let mut actions = Vec::new();
                for _ in 0..count {
                    let text = std::str::from_utf8(r.bytes()?).ok()?;
                    actions.push(Action::from_json(&Json::parse(text).ok()?).ok()?);
                }
                Some(actions)
            }
            _ => return None,
        };
        // One seal a seat, of a seat of this table.
        if seat >= n || seals.iter().any(|s: &Seal| s.seat == seat) {
            return None;
        }
        seals.push(Seal {
            seat,
            hash,
            at,
            actions,
        });
    }
    let init = r.hash()?;
    let started_at = r.i64()?;
    if n == 0 || base.len() != n || penalties.len() != n {
        return None;
    }

    // The engine, built as `Tables::open` built it and fed what it was fed.
    let play = game(game_id)?;
    let timing = rules.tiers.get(lobby.tier as usize)?.timing;
    let bind = BindCtx {
        chain_id: rules.chain_id,
        table: id,
        hand: id,
        roster: seats.iter().map(|s| s.key.0).collect(),
    };
    let mut heat = play
        .heat(id, n, pool / n as u128, timing, init, &bind)
        .ok()?;
    let names: Vec<String> = seats.iter().map(|s| hex(&s.key.0[..6])).collect();
    let house: Vec<bool> = seats.iter().map(|s| s.house).collect();
    heat.start(id, &names, &house, started_at).ok()?;
    let count = r.count(9)?;
    let mut fed = Vec::new();
    for _ in 0..count {
        let item = match r.u8()? {
            0 => Fed::Tick(r.i64()?),
            1 => Fed::Act {
                seat: r.u32()?,
                action: String::from_utf8(r.bytes()?.to_vec()).ok()?,
                now: r.i64()?,
            },
            2 => Fed::Seed {
                round: r.u32()?,
                seed: r.hash()?,
            },
            _ => return None,
        };
        match &item {
            Fed::Tick(now) => {
                heat.tick(*now);
            }
            Fed::Act { seat, action, now } => {
                if *seat as usize >= n {
                    return None;
                }
                let action = Action::from_json(&Json::parse(action).ok()?).ok()?;
                heat.act(*seat as usize, &action, *now);
            }
            Fed::Seed { round, seed } => {
                heat.set_round_seed(*round, *seed);
            }
        }
        fed.push(item);
    }
    Some(Table {
        id,
        game: game_id,
        lobby,
        pool,
        seats,
        stage,
        delay,
        heat,
        base,
        penalties,
        missed_now,
        opened_now,
        standings,
        round,
        actions_root,
        house_seed,
        seals,
        held: false,
        init,
        started_at,
        fed,
    })
}

impl Tables {
    /// The table layer's whole state as bytes. The rules are not in it: they are the chain's,
    /// and whoever decodes holds them from genesis.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W::default();
        w.i64(self.clock);
        w.u64(self.last_time_ms);
        let s = &self.stats;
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
            w.u64(n);
        }
        w.i64(self.house_wait);
        w.u32(self.lobbies.len() as u32);
        for (lobby, state) in &self.lobbies {
            w.u8(lobby.tier);
            w.u64(lobby.room);
            w.u64(state.last_tick);
            match &state.pending {
                None => w.u8(0),
                Some(p) => {
                    w.u8(1);
                    w.u64(p.tick);
                    w.u64(p.target.term);
                    w.u64(p.target.view);
                    w.u32(p.frozen.len() as u32);
                    for key in &p.frozen {
                        w.hash(&key.0);
                    }
                }
            }
            w.u32(state.entrants.len() as u32);
            for (key, e) in &state.entrants {
                w.hash(&key.0);
                w.hash(&e.commit.rounds);
                w.hash(&e.commit.cards);
                w.i64(e.entered_at);
                w.u64(e.order);
                w.u32(e.waited);
                w.bool(e.bound);
                w.bool(e.bot);
                w.bool(e.house);
                match e.game {
                    None => w.u8(0),
                    Some(game) => {
                        w.u8(1);
                        w.u32(game.0);
                    }
                }
            }
        }
        w.u32(self.ratings.len() as u32);
        for (key, rating) in &self.ratings {
            w.hash(&key.0);
            w.i64(*rating);
        }
        w.u32(self.tables.len() as u32);
        for table in self.tables.values() {
            write_table(&mut w, table);
        }
        w.0
    }

    /// The table layer from [`Tables::encode`]'s bytes, under the chain's rules. None if the
    /// bytes are not such a state, or name a game this binary does not have.
    pub fn decode(rules: Rules, bytes: &[u8]) -> Option<Tables> {
        let mut r = R(bytes);
        let mut tables = Tables::new(rules);
        tables.clock = r.i64()?;
        tables.last_time_ms = r.u64()?;
        tables.stats = Stats {
            settled: r.u64()?,
            faulted: r.u64()?,
            opened: r.u64()?,
            missed: r.u64()?,
            seated: r.u64()?,
            released: r.u64()?,
        };
        tables.next_order = r.u64()?;
        tables.next_table = r.u64()?;
        tables.house_wait = r.i64()?;
        for _ in 0..r.count(1 + 8 + 8 + 1 + 4)? {
            let lobby = Lobby {
                tier: r.u8()?,
                room: r.u64()?,
            };
            let last_tick = r.u64()?;
            let pending = match r.u8()? {
                0 => None,
                1 => {
                    let tick = r.u64()?;
                    let target = SeedId {
                        term: r.u64()?,
                        view: r.u64()?,
                    };
                    let n = r.count(32)?;
                    let frozen = (0..n)
                        .map(|_| r.hash().map(AccountId))
                        .collect::<Option<Vec<_>>>()?;
                    Some(PendingTick {
                        tick,
                        target,
                        frozen,
                    })
                }
                _ => return None,
            };
            let mut state = LobbyState {
                last_tick,
                pending,
                ..LobbyState::default()
            };
            for _ in 0..r.count(32 * 3 + 8 + 8 + 4 + 4)? {
                let key = AccountId(r.hash()?);
                let entrant = Entrant {
                    commit: Commit {
                        rounds: r.hash()?,
                        cards: r.hash()?,
                    },
                    entered_at: r.i64()?,
                    order: r.u64()?,
                    waited: r.u32()?,
                    bound: r.bool()?,
                    bot: r.bool()?,
                    house: r.bool()?,
                    game: match r.u8()? {
                        0 => None,
                        1 => Some(GameId(r.u32()?)),
                        _ => return None,
                    },
                };
                state.entrants.insert(key, entrant);
            }
            tables.lobbies.insert(lobby, state);
        }
        for _ in 0..r.count(40)? {
            let key = AccountId(r.hash()?);
            tables.ratings.insert(key, r.i64()?);
        }
        for _ in 0..r.count(64)? {
            let table = read_table(&mut r, &tables.rules)?;
            tables.tables.insert(table.id, table);
        }
        r.0.is_empty().then_some(tables)
    }
}
