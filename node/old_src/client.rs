//! Bots that play through the gateway the way any agent would: a key, signed transactions, and a
//! stream of finalized blocks. The first bot of each table is also a light client: it checks every
//! finality certificate against the group key alone, and the settlement against the state root.
use crate::{
    local::Local,
    seal,
    state::RootParts,
    types::{dec, hex, Address, Block, Digest, Scheme, Tx, TxBody, CONSENSUS_NAMESPACE, MINE},
};
use commonware_consensus::simplex::types::Finalization;
use commonware_cryptography::{
    bls12381::primitives::variant::{MinSig, Variant},
    ed25519, Hasher, Sha256, Signer as _,
};
use commonware_parallel::Sequential;
use mine_bots::strategies::{house_mix, Strategy};
use mine_core::{keccak256, parse_hex, Action, ActionSpec, Json, PhaseKind, PhaseSpec, Rng, SeatView, View};
use rand::{rngs::StdRng, SeedableRng};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

pub struct Args {
    pub local: Local,
    pub tables: usize,
    pub seats: usize,
    pub heats: usize,
    pub sealed: bool,
    pub buy_in: u128,
    pub out: Option<String>,
    /// The first genesis account this run plays with.
    pub first_bot: usize,
}

#[derive(Default)]
struct HeatStats {
    table: u64,
    latencies: Vec<u64>,
    refused: Vec<String>,
    refused_by_bot: BTreeMap<usize, u64>,
    join_to_start: Vec<u64>,
    txs: u64,
    tx_bytes: u64,
    blocks: u64,
    block_bytes: u64,
    wall_ms: u64,
    clock_ms: i64,
    seed_wait_ms: u64,
    certificates: u64,
    certificates_bad: u64,
    proof: Option<bool>,
    settlement: Option<Json>,
    done: usize,
}

struct Shared {
    /// For each heat number, the table the opener got.
    tables: Mutex<BTreeMap<usize, u64>>,
    opened: Condvar,
    stats: Mutex<BTreeMap<usize, HeatStats>>,
}

struct Conn {
    out: TcpStream,
    lines: std::io::Lines<BufReader<TcpStream>>,
}

impl Conn {
    fn open(local: &Local, start: usize) -> Conn {
        for attempt in 0.. {
            let index = (start + attempt) % local.validators;
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", local.gateway_port(index))) {
                let _ = stream.set_nodelay(true);
                let read = stream.try_clone().expect("a socket clones");
                return Conn { out: stream, lines: BufReader::new(read).lines() };
            }
            thread::sleep(Duration::from_millis(100));
        }
        unreachable!()
    }

    fn send(&mut self, message: Json) -> bool {
        let mut line = message.canonical();
        line.push('\n');
        self.out.write_all(line.as_bytes()).is_ok()
    }

    fn next(&mut self) -> Option<Json> {
        loop {
            let line = self.lines.next()?.ok()?;
            if let Ok(json) = Json::parse(&line) {
                return Some(json);
            }
        }
    }

    fn until(&mut self, kind: &str) -> Option<Json> {
        loop {
            let message = self.next()?;
            if message.get("t").and_then(Json::as_str) == Some(kind) {
                return Some(message);
            }
        }
    }
}

fn str_field<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or("")
}

fn int_field(json: &Json, key: &str) -> i64 {
    json.get(key).and_then(Json::as_int).unwrap_or(0)
}

/// The engine's view as a strategy reads it. Only what a strategy needs is filled in.
fn parse_view(json: &Json) -> Option<View> {
    let phase = json.get("phase")?;
    let seats = json.get("seats")?.as_arr()?.iter().map(|s| SeatView {
        seat: int_field(s, "seat") as usize,
        name: str_field(s, "name").to_string(),
        bot: s.get("bot").and_then(Json::as_bool).unwrap_or(false),
        score: int_field(s, "score"),
        rank: int_field(s, "rank") as usize,
        live: s.get("live").and_then(Json::as_bool).unwrap_or(true),
    });
    let legal = json.get("legal")?.as_arr()?.iter().map(|a| ActionSpec {
        kind: str_field(a, "type").to_string(),
        label: String::new(),
        keys: String::new(),
        group: String::new(),
        params: Vec::new(),
        targets: a.get("targets").and_then(Json::as_arr).map(|t| t.iter().filter_map(|x| x.as_str().map(String::from)).collect()),
        target_labels: None,
        blocked: a.get("blocked").and_then(Json::as_str).map(String::from),
    });
    Some(View {
        game: str_field(json, "game").to_string(),
        heat: str_field(json, "heat").to_string(),
        me: json.get("me").and_then(Json::as_int).map(|s| s as usize),
        phase: PhaseSpec {
            id: str_field(phase, "id").to_string(),
            kind: if str_field(phase, "kind") == "act" { PhaseKind::Act } else { PhaseKind::Show },
            line: String::new(),
            ms: int_field(phase, "ms"),
            sealed: false,
            round: int_field(phase, "round") as u32,
            rounds: int_field(phase, "rounds") as u32,
            multiplier: int_field(phase, "multiplier"),
        },
        ms_in: int_field(json, "msIn"),
        ms_left: int_field(json, "msLeft"),
        seats: seats.collect(),
        paid: int_field(json, "paid") as usize,
        legal: legal.collect(),
        table: json.get("table")?.clone(),
    })
}

struct Bot {
    local: Local,
    index: usize,
    key: ed25519::PrivateKey,
    address: Address,
    nonce: u64,
    conn: Conn,
    identity: <MinSig as Variant>::Public,
    verifier: Option<Scheme>,
    pending: BTreeMap<String, Instant>,
    rng: StdRng,
    /// The state root of every block this bot verified, by height.
    roots: BTreeMap<u64, [u8; 32]>,
}

impl Bot {
    fn new(local: &Local, index: usize, check: bool) -> Bot {
        let key = local.bot_key(index);
        let address: Address = key.public_key().as_ref().try_into().expect("an ed25519 key is 32 bytes");
        let mut conn = Conn::open(local, index);
        conn.send(Json::obj([("t", Json::from("info"))]));
        let info = conn.until("info").expect("the gateway answers");
        let identity = dec::<<MinSig as Variant>::Public>(&parse_hex(str_field(&info, "identity")).expect("hex")).expect("a group key");
        let verifier = check.then(|| Scheme::certificate_verifier(CONSENSUS_NAMESPACE, identity));
        let mut bot = Bot {
            local: local.clone(),
            index,
            key,
            address,
            nonce: 0,
            conn,
            identity,
            verifier,
            pending: BTreeMap::new(),
            rng: StdRng::seed_from_u64(77 + index as u64),
            roots: BTreeMap::new(),
        };
        bot.sync_nonce();
        bot
    }

    fn sync_nonce(&mut self) {
        loop {
            self.conn.send(Json::obj([("t", Json::from("account")), ("address", Json::from(hex(&self.address)))]));
            match self.conn.until("account") {
                Some(account) => {
                    self.nonce = int_field(&account, "nonce") as u64;
                    return;
                }
                None => self.reconnect(),
            }
        }
    }

    fn reconnect(&mut self) {
        thread::sleep(Duration::from_millis(200));
        self.conn = Conn::open(&self.local, self.index + 1);
    }

    fn submit(&mut self, body: TxBody, stats: &Shared, heat: usize) {
        let tx = Tx::sign(&self.key, self.nonce, body);
        self.nonce += 1;
        let bytes = tx.encode();
        self.pending.insert(hex(tx.id().as_ref()), Instant::now());
        {
            let mut all = stats.stats.lock().unwrap();
            let s = all.entry(heat).or_default();
            s.txs += 1;
            s.tx_bytes += bytes.len() as u64;
        }
        self.conn.send(Json::obj([("t", Json::from("submit")), ("tx", Json::from(hex(&bytes)))]));
    }

    /// Check a block message the way a light client does: the certificate against the group key,
    /// the block against the certificate, and remember the state root it commits to.
    fn verify(&mut self, message: &Json) -> Option<bool> {
        let verifier = self.verifier.as_ref()?;
        let bytes = parse_hex(str_field(message, "block"))?;
        let block = Block::decode(&bytes)?;
        let digest = Sha256::hash(&[&bytes]);
        self.roots.insert(block.height, block.state_root);
        let certificate = parse_hex(message.get("certificate")?.as_str()?)?;
        let Some(finalization) = dec::<Finalization<Scheme, Digest>>(&certificate) else { return Some(false) };
        Some(finalization.proposal.payload == digest && finalization.verify(&mut self.rng, verifier, &Sequential))
    }

    fn prove(&mut self, table: u64) -> Option<bool> {
        self.conn.send(Json::obj([("t", Json::from("proof")), ("table", crate::types::num(table))]));
        let proof = self.conn.until("proof")?;
        let fixed = |key: &str| -> Option<[u8; 32]> { parse_hex(str_field(&proof, key))?.try_into().ok() };
        let leaf_text = str_field(&proof, "leaf");
        let leaves: Vec<(u64, [u8; 32])> = proof.get("leaves")?.as_arr()?.iter().filter_map(|l| {
            let l = l.as_arr()?;
            Some((l[0].as_int()? as u64, parse_hex(l[1].as_str()?)?.try_into().ok()?))
        }).collect();
        let listed = leaves.iter().find(|(id, _)| *id == table)?.1;
        let parts = RootParts { head: fixed("head")?, accounts: fixed("accounts")?, leaves };
        let root = self.roots.get(&(int_field(&proof, "height") as u64))?;
        let leaf = Json::parse(leaf_text).ok()?;
        let settlement = leaf.get("settlement").filter(|s| !s.is_null())?;
        if keccak256(leaf_text.as_bytes()) != listed || parts.root() != *root {
            return Some(false);
        }
        // The proven settlement names the log it was paid on. Play that log again and compare.
        self.conn.send(Json::obj([("t", Json::from("log")), ("table", crate::types::num(table))]));
        let log = self.conn.until("log")?;
        let text = str_field(&log, "log");
        let replayed = mine_core::replay(text, mine_roulette::Roulette).ok()?;
        let scores: Vec<i64> = settlement.get("scores")?.as_arr()?.iter().filter_map(Json::as_int).collect();
        Some(hex(&mine_core::hash_log(text)) == str_field(settlement, "logHash") && replayed.scores == scores && hex(&replayed.scores_hash) == str_field(settlement, "scoresHash"))
    }
}

fn play(args: &Args, shared: &Shared, group: usize, seat_index: usize) {
    let local = &args.local;
    let index = args.first_bot + group * args.seats + seat_index;
    let opener = seat_index == 0;
    let mut bot = Bot::new(local, index, opener);
    let mix = house_mix();
    for round in 0..args.heats {
        let heat = group * 1_000_000 + round;
        bot.sync_nonce();
        bot.pending.clear();
        let table = if opener {
            bot.conn.send(Json::obj([("t", Json::from("sub")), ("full", Json::Bool(true))]));
            bot.submit(TxBody::OpenTable { game: "roulette".into(), buy_in: args.buy_in, seats: args.seats as u8, sealed: args.sealed, options: "{}".into() }, shared, heat);
            let mine = hex(&bot.address);
            let id = loop {
                let Some(message) = bot.conn.until("block") else {
                    bot.reconnect();
                    bot.conn.send(Json::obj([("t", Json::from("sub")), ("full", Json::Bool(true))]));
                    continue;
                };
                bot.verify(&message);
                let found = message.get("events").and_then(Json::as_arr).and_then(|events| {
                    events.iter().find_map(|e| {
                        let e = e.as_arr()?;
                        (str_field(&e[1], "t") == "opened" && str_field(&e[1], "by") == mine).then(|| e[0].as_int()).flatten()
                    })
                });
                if let Some(id) = found {
                    break id as u64;
                }
            };
            shared.tables.lock().unwrap().insert(heat, id);
            shared.opened.notify_all();
            id
        } else {
            let mut tables = shared.tables.lock().unwrap();
            loop {
                if let Some(id) = tables.get(&heat) {
                    break *id;
                }
                tables = shared.opened.wait(tables).unwrap();
            }
        };
        shared.stats.lock().unwrap().entry(heat).or_default().table = table;

        let subscribe = |bot: &mut Bot, seat: Option<usize>| {
            let mut pairs = vec![("t", Json::from("sub")), ("table", crate::types::num(table)), ("full", Json::Bool(opener))];
            if let Some(seat) = seat {
                pairs.push(("seat", crate::types::num(seat)));
            }
            bot.conn.send(Json::obj(pairs));
        };
        subscribe(&mut bot, None);
        let joined = Instant::now();
        bot.submit(TxBody::Join { table, name: format!("Bot {}", seat_index + 1) }, shared, heat);

        let mut seat: Option<usize> = None;
        let mut strategy = Strategy::new(&mix[seat_index % mix.len()]).expect("a house strategy");
        let mut choice = Rng::seeded((index * 7919 + round) as i32);
        let mut started: Option<(Instant, i64)> = None;
        let mut closed: Option<Instant> = None;
        let mut sealed_phase: Option<i64> = None;
        let mut acting = 0usize;
        loop {
            let Some(message) = bot.conn.until("block") else {
                // What was sent to a gateway that died may never have reached a block. Start again from the chain's nonce.
                bot.reconnect();
                bot.sync_nonce();
                bot.pending.clear();
                acting = 0;
                subscribe(&mut bot, seat);
                continue;
            };
            let now = Instant::now();
            let verdict = bot.verify(&message);
            let mut all = shared.stats.lock().unwrap();
            let s = all.entry(heat).or_default();
            if opener {
                s.blocks += 1;
                s.block_bytes += int_field(&message, "size") as u64;
                match verdict {
                    Some(true) => s.certificates += 1,
                    Some(false) => s.certificates_bad += 1,
                    None => {}
                }
            }
            for tx in message.get("txs").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(tx) = tx.as_arr() else { continue };
                if let Some(at) = bot.pending.remove(tx[0].as_str().unwrap_or("")) {
                    s.latencies.push(now.duration_since(at).as_millis() as u64);
                    if tx[1].as_bool() == Some(false) {
                        s.refused.push(tx[2].as_str().unwrap_or("").to_string());
                        *s.refused_by_bot.entry(index).or_default() += 1;
                    }
                    acting = acting.saturating_sub(1);
                }
            }
            let mut over = false;
            for event in message.get("events").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(event) = event.as_arr() else { continue };
                if event[0].as_int() != Some(table as i64) {
                    continue;
                }
                let what = &event[1];
                match str_field(what, "t") {
                    "phase" if started.is_none() => {
                        started = Some((now, int_field(what, "at")));
                        s.join_to_start.push(now.duration_since(joined).as_millis() as u64);
                    }
                    "closed" | "revealed" if opener => closed = Some(now),
                    "phase" if opener => {
                        if let Some(at) = closed.take() {
                            s.seed_wait_ms += now.duration_since(at).as_millis() as u64;
                        }
                    }
                    "over" => {
                        if let (true, Some((at, clock))) = (opener, started) {
                            s.wall_ms = now.duration_since(at).as_millis() as u64;
                            s.clock_ms = int_field(what, "at") - clock;
                        }
                    }
                    "settled" => {
                        over = true;
                        if opener {
                            s.settlement = what.get("settlement").cloned();
                        }
                    }
                    _ => {}
                }
            }
            drop(all);
            if over {
                break;
            }
            // Blocks sent for the last heat's table may still be in the socket. A seat read from one of them is the wrong seat here.
            let Some(table_view) = message.get("table").filter(|view| int_field(view, "table") as u64 == table) else { continue };
            if seat.is_none() {
                let mine = hex(&bot.address);
                seat = table_view.get("seats").and_then(Json::as_arr).and_then(|seats| seats.iter().position(|a| a.as_str() == Some(&mine)));
                if seat.is_some() {
                    subscribe(&mut bot, seat);
                }
                continue;
            }
            if acting > 0 || str_field(table_view, "stage") != "play" {
                continue;
            }
            let Some(view) = table_view.get("view").and_then(parse_view) else { continue };
            if view.me != seat || view.phase.kind != PhaseKind::Act {
                continue;
            }
            let phase = int_field(table_view, "phaseIndex");
            if args.sealed && sealed_phase == Some(phase) {
                continue;
            }
            let actions: Vec<Action> = strategy.decide(&view, &mut choice);
            if actions.is_empty() {
                continue;
            }
            for action in actions {
                let text = action.to_json().canonical();
                let body = if args.sealed {
                    let Some(view_no) = table_view.get("seal").map(|s| int_field(s, "view") as u64) else { break };
                    let sealed = seal::seal(&mut bot.rng, bot.identity, view_no, &bot.address, table, phase as u32, &text);
                    TxBody::Sealed { table, phase: phase as u32, ciphertext: sealed }
                } else {
                    TxBody::Act { table, action: text }
                };
                bot.submit(body, shared, heat);
                acting += 1;
            }
            sealed_phase = Some(phase);
        }
        if opener {
            let proof = bot.prove(table);
            shared.stats.lock().unwrap().entry(heat).or_default().proof = proof;
        }
        shared.stats.lock().unwrap().entry(heat).or_default().done += 1;
    }
}

fn percentile(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() { 0 } else { sorted[(sorted.len() - 1) * p / 100] }
}

pub fn run(args: Args) {
    let args = Arc::new(args);
    let shared = Arc::new(Shared { tables: Mutex::new(BTreeMap::new()), opened: Condvar::new(), stats: Mutex::new(BTreeMap::new()) });
    let began = Instant::now();
    let mut threads = Vec::new();
    for group in 0..args.tables {
        for seat in 0..args.seats {
            let (args, shared) = (args.clone(), shared.clone());
            threads.push(thread::spawn(move || play(&args, &shared, group, seat)));
        }
    }
    for t in threads {
        t.join().expect("a bot finished");
    }
    let stats = shared.stats.lock().unwrap();
    let nums = |v: &[u64]| Json::arr(v.iter().map(|x| crate::types::num(*x)));
    let mut heats = Vec::new();
    let mut all: Vec<u64> = Vec::new();
    for (heat, s) in stats.iter() {
        let mut sorted = s.latencies.clone();
        sorted.sort_unstable();
        all.extend(&sorted);
        let mut joins = s.join_to_start.clone();
        joins.sort_unstable();
        let mut refused: BTreeMap<&str, i64> = BTreeMap::new();
        for why in &s.refused {
            *refused.entry(why).or_default() += 1;
        }
        heats.push(Json::obj([
            ("heat", crate::types::num(*heat)),
            ("table", crate::types::num(s.table)),
            ("txs", crate::types::num(s.txs)),
            ("txBytes", crate::types::num(s.tx_bytes)),
            ("blocks", crate::types::num(s.blocks)),
            ("blockBytes", crate::types::num(s.block_bytes)),
            ("wallMs", crate::types::num(s.wall_ms)),
            ("clockMs", Json::Int(s.clock_ms)),
            ("seedWaitMs", crate::types::num(s.seed_wait_ms)),
            ("joinToStartMs", nums(&joins)),
            ("latencyP50", crate::types::num(percentile(&sorted, 50))),
            ("latencyP95", crate::types::num(percentile(&sorted, 95))),
            ("latencyMax", crate::types::num(percentile(&sorted, 100))),
            ("refused", Json::Obj(refused.into_iter().map(|(k, v)| (k.to_string(), Json::Int(v))).collect())),
            ("refusedByBot", Json::Obj(s.refused_by_bot.iter().map(|(bot, n)| (bot.to_string(), crate::types::num(*n))).collect())),
            ("certificates", crate::types::num(s.certificates)),
            ("certificatesBad", crate::types::num(s.certificates_bad)),
            ("proof", s.proof.map(Json::Bool).unwrap_or(Json::Null)),
            ("settlement", s.settlement.clone().unwrap_or(Json::Null)),
        ]));
    }
    all.sort_unstable();
    let report = Json::obj([
        ("tables", crate::types::num(args.tables)),
        ("seats", crate::types::num(args.seats)),
        ("sealed", Json::Bool(args.sealed)),
        ("buyIn", Json::from((args.buy_in / (MINE / 1000)).to_string())),
        ("elapsedMs", crate::types::num(began.elapsed().as_millis() as u64)),
        ("actions", crate::types::num(all.len())),
        ("latencyP50", crate::types::num(percentile(&all, 50))),
        ("latencyP95", crate::types::num(percentile(&all, 95))),
        ("latencyP99", crate::types::num(percentile(&all, 99))),
        ("latencyMax", crate::types::num(percentile(&all, 100))),
        ("heats", Json::Arr(heats)),
    ]);
    let text = report.canonical();
    match &args.out {
        Some(path) => std::fs::write(path, &text).expect("the report is written"),
        None => println!("{text}"),
    }
}
