//! The chain's state and its transition. One block in, one state out, the same on every
//! validator: ordered maps, integers, and no clock but the block's.
use crate::{
    seal,
    types::{num, Address, Block, Digest, Seed, Tx, TxBody, MINE},
};
use commonware_codec::Encode;
use mine_core::{
    hex, GameModule as _, keccak256, payout_for, payouts, Action, Hash, Heat, HeatConfig, HeatEvent, HeatStatus, Json, PhaseKind,
    SeatInit, SeedSource, INIT_ROUND,
};
use mine_roulette::Roulette;
use std::collections::BTreeMap;

pub const RAKE_BPS: u128 = 200;
pub const HOUSE_BPS: u128 = 100;
pub const MAX_TXS_PER_ACCOUNT: usize = 16;
pub const MAX_TXS_PER_BLOCK: usize = 512;
const MAX_SEALED_PER_SEAT: usize = 8;
const SEEDS_KEPT: u64 = 4096;

#[derive(Clone, Debug)]
pub struct Params {
    /// How many views after the last view that could hold a round's inputs its seed comes from.
    pub seed_delay: u64,
    /// The view time a sealed phase's reveal view is planned with.
    pub view_ms: u64,
    /// The table clock moves at most this far in one block, so a stalled chain pauses every heat.
    pub max_step_ms: u64,
    pub house: Address,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub nonce: u64,
    pub balance: u128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    Lobby,
    /// Every seat is paid. The heat starts when this view's seed is on chain.
    Init { seed_view: u64 },
    Play,
    /// A round's actions are closed. It resolves when this view's seed is on chain.
    Round { round: u32, seed_view: u64 },
    Over,
}

/// A sealed act phase: the actions held until the reveal view's seed opens them.
#[derive(Clone, Debug)]
pub struct Seal {
    pub phase: u32,
    pub seed_view: u64,
    /// (seat, ms into the phase, the sealed action), in the order the chain took them.
    pub items: Vec<(usize, i64, Vec<u8>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub scores: Vec<i64>,
    pub prizes: Vec<u128>,
    pub house: u128,
    pub burned: u128,
    pub log_hash: Hash,
    pub scores_hash: Hash,
}

#[derive(Clone)]
pub struct Table {
    pub id: u64,
    pub config: HeatConfig,
    pub buy_in: u128,
    pub sealed: bool,
    pub seats: Vec<(Address, String)>,
    pub pot: u128,
    pub stage: Stage,
    pub heat: Option<Heat<Roulette>>,
    /// Added to the chain clock for this table. A sealed phase that the views outran ends early by moving it.
    pub skew: i64,
    pub seal: Option<Seal>,
    pub settlement: Option<Settlement>,
}

#[derive(Clone, Debug)]
pub enum Event {
    Tx { id: Digest, ok: bool, why: String },
    Table { table: u64, what: Json },
}

#[derive(Clone)]
pub struct State {
    pub height: u64,
    pub view: u64,
    pub timestamp: u64,
    /// Table time in ms. It follows block timestamps but never jumps.
    pub clock: i64,
    pub supply: u128,
    pub burned: u128,
    pub accounts: BTreeMap<Address, Account>,
    pub tables: BTreeMap<u64, Table>,
    pub next_table: u64,
    pub seeds: BTreeMap<u64, Seed>,
}

fn game_seed(seed: &Seed, table: u64, round: u32) -> Hash {
    keccak256(&[b"mine/seed/v1".as_slice(), &table.to_be_bytes(), &round.to_be_bytes(), &seed.signature.encode()].concat())
}

fn note(kind: &str, fields: impl IntoIterator<Item = (&'static str, Json)>) -> Json {
    let mut pairs = vec![("t", Json::from(kind))];
    pairs.extend(fields);
    Json::obj(pairs)
}

fn amount(v: u128) -> Json {
    Json::from(v.to_string())
}

impl Table {
    fn now(&self, clock: i64) -> i64 {
        clock + self.skew
    }

    fn seat_of(&self, who: &Address) -> Option<usize> {
        self.seats.iter().position(|(a, _)| a == who)
    }

    /// What `seat` sees at the chain's clock, with the chain's own fields beside the engine's view.
    pub fn view(&self, seat: Option<usize>, clock: i64) -> Json {
        let stage = match &self.stage {
            Stage::Lobby => "lobby",
            Stage::Init { .. } => "init",
            Stage::Play => "play",
            Stage::Round { .. } => "seed",
            Stage::Over => "over",
        };
        let mut pairs = vec![
            ("table", num(self.id)),
            ("stage", Json::from(stage)),
            ("sealed", Json::Bool(self.sealed)),
            ("buyIn", amount(self.buy_in)),
            ("seats", Json::arr(self.seats.iter().map(|(a, _)| Json::from(hex(a))))),
            ("seatsWanted", num(self.config.seats)),
        ];
        if let Some(seal) = &self.seal {
            pairs.push(("seal", Json::obj([("phase", num(seal.phase)), ("view", num(seal.seed_view))])));
        }
        if let Some(heat) = &self.heat {
            pairs.push(("phaseIndex", num(heat.phase_index())));
            if let Some(view) = heat.view(seat, self.now(clock)) {
                pairs.push(("view", view.to_json()));
            }
        }
        if let Some(s) = &self.settlement {
            pairs.push(("settlement", settlement_json(s)));
        }
        Json::obj(pairs)
    }

    /// The table as the state root commits to it.
    pub fn leaf_json(&self) -> Json {
        let heat = match &self.heat {
            None => Json::Null,
            Some(heat) => Json::obj([
                ("status", Json::from(format!("{:?}", heat.status()))),
                ("phaseIndex", num(heat.phase_index())),
                ("phaseStartedAt", Json::Int(heat.phase_started_at())),
                ("state", heat.state().map(|s| heat.game().state_json(s)).unwrap_or(Json::Null)),
                ("log", heat.log().map(|l| Json::from(hex(&mine_core::hash_log(&mine_core::encode_log(&l))))).unwrap_or(Json::Null)),
            ]),
        };
        let seal = match &self.seal {
            None => Json::Null,
            Some(seal) => Json::obj([
                ("phase", num(seal.phase)),
                ("view", num(seal.seed_view)),
                ("items", Json::arr(seal.items.iter().map(|(seat, ms, data)| {
                    Json::arr([num(*seat), Json::Int(*ms), Json::from(hex(&keccak256(data)))])
                }))),
            ]),
        };
        Json::obj([
            ("id", num(self.id)),
            ("config", self.config.to_json()),
            ("sealed", Json::Bool(self.sealed)),
            ("seats", Json::arr(self.seats.iter().map(|(a, n)| Json::arr([Json::from(hex(a)), Json::from(n.as_str())])))),
            ("pot", amount(self.pot)),
            ("stage", Json::from(format!("{:?}", self.stage))),
            ("skew", Json::Int(self.skew)),
            ("heat", heat),
            ("seal", seal),
            ("settlement", self.settlement.as_ref().map(settlement_json).unwrap_or(Json::Null)),
        ])
    }

    fn leaf(&self) -> Hash {
        keccak256(self.leaf_json().canonical().as_bytes())
    }
}

pub fn settlement_json(s: &Settlement) -> Json {
    Json::obj([
        ("scores", Json::arr(s.scores.iter().map(|x| Json::Int(*x)))),
        ("prizes", Json::arr(s.prizes.iter().map(|x| amount(*x)))),
        ("house", amount(s.house)),
        ("burned", amount(s.burned)),
        ("logHash", Json::from(hex(&s.log_hash))),
        ("scoresHash", Json::from(hex(&s.scores_hash))),
    ])
}

/// The parts of the state root. A table's proof is the other parts and every table's leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootParts {
    pub head: Hash,
    pub accounts: Hash,
    pub leaves: Vec<(u64, Hash)>,
}

impl RootParts {
    pub fn root(&self) -> Hash {
        let mut tables = Vec::new();
        for (id, leaf) in &self.leaves {
            tables.extend_from_slice(&id.to_be_bytes());
            tables.extend_from_slice(leaf);
        }
        keccak256(&[self.head.as_slice(), &self.accounts, &keccak256(&tables)].concat())
    }
}

struct Ctx<'a> {
    params: &'a Params,
    view: u64,
    clock: i64,
    seeds: &'a BTreeMap<u64, Seed>,
}

impl State {
    pub fn genesis(balances: &[(Address, u128)]) -> State {
        let mut accounts = BTreeMap::new();
        let mut supply = 0;
        for (who, balance) in balances {
            accounts.insert(*who, Account { nonce: 0, balance: *balance });
            supply += balance;
        }
        State { height: 0, view: 0, timestamp: 0, clock: 0, supply, burned: 0, accounts, tables: BTreeMap::new(), next_table: 1, seeds: BTreeMap::new() }
    }

    pub fn root_parts(&self) -> RootParts {
        let mut head = Vec::new();
        head.extend_from_slice(&self.height.to_be_bytes());
        head.extend_from_slice(&self.view.to_be_bytes());
        head.extend_from_slice(&self.timestamp.to_be_bytes());
        head.extend_from_slice(&self.clock.to_be_bytes());
        head.extend_from_slice(&self.supply.to_be_bytes());
        head.extend_from_slice(&self.burned.to_be_bytes());
        head.extend_from_slice(&self.next_table.to_be_bytes());
        let mut accounts = Vec::new();
        for (who, a) in &self.accounts {
            accounts.extend_from_slice(who);
            accounts.extend_from_slice(&a.nonce.to_be_bytes());
            accounts.extend_from_slice(&a.balance.to_be_bytes());
        }
        RootParts {
            head: keccak256(&head),
            accounts: keccak256(&accounts),
            leaves: self.tables.iter().map(|(id, t)| (*id, t.leaf())).collect(),
        }
    }

    pub fn root(&self) -> Hash {
        self.root_parts().root()
    }

    /// Every MINE is in an account or in a table's pot.
    pub fn held(&self) -> u128 {
        self.accounts.values().map(|a| a.balance).sum::<u128>() + self.tables.values().map(|t| t.pot).sum::<u128>()
    }

    /// Apply a block whose parent this state is. Err means the block is not valid on this state.
    pub fn execute(&mut self, params: &Params, block: &Block) -> Result<Vec<Event>, String> {
        if block.height != self.height + 1 {
            return Err(format!("height {} on {}", block.height, self.height));
        }
        if block.view <= self.view || block.parent_view != self.view {
            return Err(format!("view {} with parent view {} on {}", block.view, block.parent_view, self.view));
        }
        if block.timestamp <= self.timestamp {
            return Err("the timestamp does not advance".into());
        }
        if block.txs.len() > MAX_TXS_PER_BLOCK {
            return Err("too many transactions".into());
        }
        // The first view has no parent certificate to take a seed from.
        let first = if self.view == 0 { 1 } else { self.view };
        let wanted: Vec<u64> = (first..block.view).collect();
        if block.seeds.len() != wanted.len() || block.seeds.iter().zip(&wanted).any(|(s, v)| s.round != crate::types::round(*v)) {
            return Err("the block does not carry the seeds of the views before it".into());
        }
        for seed in &block.seeds {
            self.seeds.insert(seed.round.view().get(), seed.clone());
        }
        let step = if self.timestamp == 0 { 0 } else { (block.timestamp - self.timestamp).min(params.max_step_ms) };
        self.clock += step as i64;
        self.height = block.height;
        self.view = block.view;
        self.timestamp = block.timestamp;
        let keep_from = block.view.saturating_sub(SEEDS_KEPT);
        self.seeds = self.seeds.split_off(&keep_from);

        let mut events = Vec::new();
        let ctx = Ctx { params, view: self.view, clock: self.clock, seeds: &self.seeds };
        let mut paid = Vec::new();
        for table in self.tables.values_mut() {
            progress(table, &ctx, &mut events, &mut paid);
        }
        self.pay(params, paid);

        let mut sent: BTreeMap<Address, usize> = BTreeMap::new();
        for tx in &block.txs {
            let count = sent.entry(tx.signer).or_default();
            *count += 1;
            if *count > MAX_TXS_PER_ACCOUNT {
                return Err("too many transactions from one account".into());
            }
            let Some(account) = self.accounts.get_mut(&tx.signer) else { return Err("a transaction from no account".into()) };
            if account.nonce != tx.nonce {
                return Err(format!("nonce {} where {} is next", tx.nonce, account.nonce));
            }
            account.nonce += 1;
            let outcome = self.apply(params, tx, &mut events);
            events.push(Event::Tx { id: tx.id(), ok: outcome.is_ok(), why: outcome.err().unwrap_or_default() });
        }
        debug_assert_eq!(self.held(), self.supply);
        Ok(events)
    }

    fn pay(&mut self, params: &Params, paid: Vec<(u64, Settlement)>) {
        for (id, s) in paid {
            let table = self.tables.get_mut(&id).expect("a settled table exists");
            for ((who, _), prize) in table.seats.iter().zip(&s.prizes) {
                self.accounts.entry(*who).or_default().balance += prize;
            }
            self.accounts.entry(params.house).or_default().balance += s.house;
            self.supply -= s.burned;
            self.burned += s.burned;
            table.pot = 0;
            table.settlement = Some(s);
        }
    }

    fn apply(&mut self, params: &Params, tx: &Tx, events: &mut Vec<Event>) -> Result<(), String> {
        let ctx = Ctx { params, view: self.view, clock: self.clock, seeds: &self.seeds };
        match &tx.body {
            TxBody::Transfer { to, amount } => {
                let from = self.accounts.get_mut(&tx.signer).expect("the signer has an account");
                if from.balance < *amount {
                    return Err("not enough MINE".into());
                }
                from.balance -= amount;
                self.accounts.entry(*to).or_default().balance += amount;
                Ok(())
            }
            TxBody::OpenTable { game, buy_in, seats, sealed, options } => {
                if game != "roulette" {
                    return Err(format!("no game {game}"));
                }
                if *buy_in < MINE / 100 {
                    return Err("the buy-in is too small".into());
                }
                let options = Json::parse(options)?;
                let seats = *seats as usize;
                let config = HeatConfig {
                    game: game.clone(),
                    seats,
                    buy_in: buy_in.to_string(),
                    payout_bps: payout_for(&Roulette, seats)?,
                    scheme: None,
                    heats: None,
                    tally: None,
                    room: None,
                    options,
                };
                let id = self.next_table;
                // The engine checks the config and fills in the game's options.
                let probe = Heat::new(Roulette, id.to_string(), config, SeedSource::Fixed { init: [0; 32], rounds: Vec::new() })?;
                let config = probe.config().clone();
                self.next_table += 1;
                self.tables.insert(id, Table { id, config, buy_in: *buy_in, sealed: *sealed, seats: Vec::new(), pot: 0, stage: Stage::Lobby, heat: None, skew: 0, seal: None, settlement: None });
                events.push(Event::Table { table: id, what: note("opened", [("by", Json::from(hex(&tx.signer)))]) });
                Ok(())
            }
            TxBody::Join { table, name } => {
                let t = self.tables.get_mut(table).ok_or("no such table")?;
                if t.stage != Stage::Lobby {
                    return Err("already started".into());
                }
                if t.seat_of(&tx.signer).is_some() {
                    return Err("already seated".into());
                }
                if name.len() > 24 {
                    return Err("the name is too long".into());
                }
                let account = self.accounts.get_mut(&tx.signer).expect("the signer has an account");
                if account.balance < t.buy_in {
                    return Err("not enough MINE".into());
                }
                account.balance -= t.buy_in;
                t.pot += t.buy_in;
                t.seats.push((tx.signer, name.clone()));
                events.push(Event::Table { table: t.id, what: note("joined", [("seat", num(t.seats.len() - 1)), ("by", Json::from(hex(&tx.signer)))]) });
                if t.seats.len() == t.config.seats {
                    // The last seat is in this block, so the seed must come from a view after it.
                    let seed_view = ctx.view + params.seed_delay;
                    t.stage = Stage::Init { seed_view };
                    events.push(Event::Table { table: t.id, what: note("full", [("seedView", num(seed_view))]) });
                }
                Ok(())
            }
            TxBody::Act { table, action } => {
                let t = self.tables.get_mut(table).ok_or("no such table")?;
                let seat = t.seat_of(&tx.signer).ok_or("not seated")?;
                if t.sealed {
                    return Err("this table takes sealed actions".into());
                }
                if t.stage != Stage::Play {
                    return Err(if t.stage == Stage::Over { "heat over" } else { "closed" }.into());
                }
                let action = Action::from_json(&Json::parse(action)?).map_err(|r| r.refused)?;
                let now = t.now(ctx.clock);
                let heat = t.heat.as_mut().expect("a table in play has a heat");
                let (refusal, heat_events) = heat.act(seat, &action, now);
                let mut paid = Vec::new();
                handle(t, &ctx, heat_events, events, &mut paid);
                self.pay(params, paid);
                refusal.map_or(Ok(()), |r| Err(r.refused))
            }
            TxBody::Sealed { table, phase, ciphertext } => {
                let t = self.tables.get_mut(table).ok_or("no such table")?;
                let seat = t.seat_of(&tx.signer).ok_or("not seated")?;
                let now = t.now(ctx.clock);
                let Some(heat) = t.heat.as_ref() else { return Err("not started".into()) };
                let Some(seal) = t.seal.as_mut() else { return Err("closed".into()) };
                if seal.phase != *phase {
                    return Err("sealed for another phase".into());
                }
                let ms_in = now - heat.phase_started_at();
                // Past this view the seed that opens the phase may already be known.
                if ms_in >= heat.phase().ms || ctx.view + params.seed_delay > seal.seed_view {
                    return Err("closed".into());
                }
                if ciphertext.len() > 1024 || seal.items.iter().filter(|(s, _, _)| *s == seat).count() >= MAX_SEALED_PER_SEAT {
                    return Err("too much sealed".into());
                }
                seal.items.push((seat, ms_in, ciphertext.clone()));
                events.push(Event::Table { table: t.id, what: note("sealed", [("seat", num(seat)), ("msIn", Json::Int(ms_in))]) });
                Ok(())
            }
        }
    }
}

/// Move a table as far as the block's clock and seeds allow.
fn progress(t: &mut Table, ctx: &Ctx<'_>, events: &mut Vec<Event>, paid: &mut Vec<(u64, Settlement)>) {
    loop {
        match t.stage.clone() {
            Stage::Lobby | Stage::Over => return,
            Stage::Init { seed_view } => {
                let Some(seed) = ctx.seeds.get(&seed_view) else { return };
                let init = game_seed(seed, t.id, INIT_ROUND);
                let mut heat = Heat::new(Roulette, t.id.to_string(), t.config.clone(), SeedSource::Fixed { init, rounds: Vec::new() })
                    .expect("the config was checked when the table opened");
                for (who, name) in &t.seats {
                    heat.join(SeatInit { name: name.clone(), bot: false, key: Some(hex(who)), paid: None }).expect("the heat has a seat for every paid seat");
                }
                let started = heat.start(t.now(ctx.clock)).expect("a full heat starts");
                t.heat = Some(heat);
                t.stage = Stage::Play;
                handle(t, ctx, started, events, paid);
            }
            Stage::Round { round, seed_view } => {
                let Some(seed) = ctx.seeds.get(&seed_view) else { return };
                let heat = t.heat.as_mut().expect("a table in play has a heat");
                heat.set_round_seed(round, game_seed(seed, t.id, round));
                t.stage = Stage::Play;
            }
            Stage::Play => {
                let now = t.now(ctx.clock);
                if let Some(seal) = t.seal.clone() {
                    let Some(seed) = ctx.seeds.get(&seal.seed_view) else { return };
                    reveal(t, ctx, &seal, seed, events, paid);
                    continue;
                }
                let heat_events = t.heat.as_mut().expect("a table in play has a heat").tick(now);
                handle(t, ctx, heat_events, events, paid);
                if t.stage == Stage::Play {
                    return;
                }
            }
        }
    }
}

/// Open a sealed phase: play its actions at the moments the chain took them, then close it and
/// resolve the round with the same seed, which nobody had while the actions could still change.
fn reveal(t: &mut Table, ctx: &Ctx<'_>, seal: &Seal, seed: &Seed, events: &mut Vec<Event>, paid: &mut Vec<(u64, Settlement)>) {
    t.seal = None;
    let heat = t.heat.as_mut().expect("a table in play has a heat");
    let start = heat.phase_started_at();
    let end = start + heat.phase().ms;
    let mut out = Vec::new();
    let mut opened = 0;
    for (seat, ms_in, data) in &seal.items {
        let who = t.seats[*seat].0;
        let action = seal::open(seed, &who, t.id, seal.phase, data)
            .and_then(|text| Json::parse(&text).ok())
            .and_then(|json| Action::from_json(&json).ok());
        let Some(action) = action else { continue };
        let (refusal, heat_events) = heat.act(*seat, &action, start + ms_in);
        if refusal.is_none() {
            opened += 1;
        }
        out.extend(heat_events);
    }
    if t.skew + ctx.clock < end {
        t.skew = end - ctx.clock;
    }
    let now = t.skew + ctx.clock;
    let closed = heat.tick(now);
    for event in &closed {
        if let HeatEvent::Closed { round, .. } = event {
            heat.set_round_seed(*round, game_seed(seed, t.id, *round));
        }
    }
    out.extend(closed);
    out.extend(heat.tick(now));
    events.push(Event::Table { table: t.id, what: note("revealed", [("phase", num(seal.phase)), ("sent", num(seal.items.len())), ("opened", num(opened as u64))]) });
    // The seed is already set, so the `closed` events here ask for nothing.
    let out = out.into_iter().filter(|e| !matches!(e, HeatEvent::Closed { .. })).collect();
    handle(t, ctx, out, events, paid);
}

fn handle(t: &mut Table, ctx: &Ctx<'_>, heat_events: Vec<HeatEvent>, events: &mut Vec<Event>, paid: &mut Vec<(u64, Settlement)>) {
    for event in heat_events {
        events.push(Event::Table { table: t.id, what: event.to_json() });
        match event {
            HeatEvent::Closed { round, .. } => {
                // The round's actions are all in blocks before this one.
                t.stage = Stage::Round { round, seed_view: ctx.view + ctx.params.seed_delay - 1 };
            }
            HeatEvent::Phase { phase, index, .. } if t.sealed && phase.kind == PhaseKind::Act => {
                let views = (phase.ms as u64).div_ceil(ctx.params.view_ms);
                t.seal = Some(Seal { phase: index as u32, seed_view: ctx.view + views + ctx.params.seed_delay - 1, items: Vec::new() });
            }
            HeatEvent::Over { result, .. } => {
                let pool = t.pot;
                let rake = pool * RAKE_BPS / 10_000;
                let house = pool * HOUSE_BPS / 10_000;
                let prizes = payouts(&result.places, &t.config.payout_bps, pool - rake);
                let burned = pool - house - prizes.iter().sum::<u128>();
                let s = Settlement { scores: result.scores.clone(), prizes, house, burned, log_hash: result.log_hash, scores_hash: result.scores_hash };
                events.push(Event::Table { table: t.id, what: note("settled", [("settlement", settlement_json(&s))]) });
                paid.push((t.id, s));
                t.stage = Stage::Over;
            }
            HeatEvent::Fault { .. } => {
                // A game that broke its contract pays nobody: every seat gets its buy-in back.
                let prizes = vec![t.buy_in; t.seats.len()];
                let s = Settlement { scores: Vec::new(), prizes, house: 0, burned: 0, log_hash: [0; 32], scores_hash: [0; 32] };
                paid.push((t.id, s));
                t.stage = Stage::Over;
            }
            _ => {}
        }
    }
    debug_assert!(t.stage != Stage::Play || t.heat.as_ref().is_some_and(|h| h.status() == HeatStatus::Play));
}
