//! An agent that plays through a gateway the way any agent would (GDD section 11): a key, signed
//! transactions in, a stream of its table's state out. It trusts the genesis it was given and
//! not the gateway. With `light` set it is also a light client: it checks every block's
//! certificate, follows handoffs, and checks its table's state against each certified root.
use crate::light::{Light, Seen};
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{
    hex, keccak256, parse_hex, Action, ActionSpec, Hash, Json, PhaseKind, PhaseSpec, SeatView, View,
};
use mine_kernel::{GameId, Lobby, TxBody};
use mine_node::{
    exec::{table_key, Genesis},
    types::{key_of, Call, Key, Tx},
};
use mine_table::{chain_root, entropy::MAX_LINKS, link_at, seal_and_reveal, Commit, PlayCall};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

/// One connection to a gateway.
pub struct Conn {
    out: TcpStream,
    lines: std::io::Lines<BufReader<TcpStream>>,
}

impl Conn {
    /// Connect to the first of `addrs` that answers, starting at `start`, trying for a while.
    pub fn open(addrs: &[SocketAddr], start: usize) -> Conn {
        for attempt in 0.. {
            let addr = addrs[(start + attempt) % addrs.len()];
            if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
                let _ = stream.set_nodelay(true);
                let read = stream.try_clone().expect("a socket clones");
                return Conn {
                    out: stream,
                    lines: BufReader::new(read).lines(),
                };
            }
            thread::sleep(Duration::from_millis(100));
        }
        unreachable!()
    }

    /// Send one message.
    pub fn send(&mut self, message: Json) -> bool {
        let mut line = message.canonical();
        line.push('\n');
        self.out.write_all(line.as_bytes()).is_ok()
    }

    /// The next message, or none if the connection is gone.
    pub fn recv(&mut self) -> Option<Json> {
        loop {
            let line = self.lines.next()?.ok()?;
            if let Ok(json) = Json::parse(&line) {
                return Some(json);
            }
        }
    }

    /// The next message of a kind, passing over the others.
    pub fn until(&mut self, kind: &str) -> Option<Json> {
        loop {
            let message = self.recv()?;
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
        targets: a.get("targets").and_then(Json::as_arr).map(|t| {
            t.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        }),
        target_labels: None,
        blocked: a.get("blocked").and_then(Json::as_str).map(String::from),
    });
    Some(View {
        game: str_field(json, "game").to_string(),
        heat: str_field(json, "heat").to_string(),
        me: json.get("me").and_then(Json::as_int).map(|s| s as usize),
        phase: PhaseSpec {
            id: str_field(phase, "id").to_string(),
            kind: if str_field(phase, "kind") == "act" {
                PhaseKind::Act
            } else {
                PhaseKind::Show
            },
            line: String::new(),
            ms: int_field(phase, "ms"),
            sealed: phase.get("sealed").and_then(Json::as_bool).unwrap_or(false),
            round: int_field(phase, "round") as u32,
            rounds: int_field(phase, "rounds") as u32,
            multiplier: int_field(phase, "multiplier"),
            part: None,
            grace_ms: None,
        },
        ms_in: int_field(json, "msIn"),
        ms_left: int_field(json, "msLeft"),
        seats: seats.collect(),
        paid: int_field(json, "paid") as usize,
        legal: legal.collect(),
        table: json.get("table")?.clone(),
    })
}

/// The least time between two rounds an agent will believe: no launch game's round is shorter
/// than six seconds (GDD section 13), so a table said to be a round further on sooner than this
/// is not believed yet.
pub const ROUND_FLOOR_MS: u64 = 5_000;

/// One receipt of a block message: the transaction's id, whether it was carried out, and the
/// refusal's code. None for anything that is not shaped so.
pub fn receipt(tx: &Json) -> Option<(&str, bool, &str)> {
    match tx.as_arr()? {
        [id, ok, why, ..] => Some((id.as_str()?, ok.as_bool()?, why.as_str().unwrap_or(""))),
        _ => None,
    }
}

/// Which round a seat will open next. Opening a round gives its link, and a link opens every
/// link before it, so a seat must never open a round because it was told to: only the round it
/// has itself come to, one at a time.
#[derive(Clone, Copy, Debug)]
pub struct OpenGate {
    /// The round the seat will open next; none until it has seen the heat's first round.
    next: Option<u32>,
    /// The first round it saw, and how many rounds a heat can open.
    first: u32,
    openings: u32,
    floor: Duration,
    moved: Option<Instant>,
}

impl OpenGate {
    /// A gate for a heat that opens at most `openings` times, in which two rounds are never
    /// closer than `floor`.
    pub fn new(openings: u32, floor: Duration) -> OpenGate {
        OpenGate {
            next: None,
            first: 0,
            openings,
            floor,
            moved: None,
        }
    }

    /// The heat opens at most `openings` times: the figure of the game the table plays.
    pub fn limit(&mut self, openings: u32) {
        self.openings = self.openings.min(openings);
    }

    /// The table is in round `current`. The first round seen is where the seat starts. After
    /// that the seat moves on one round at a time, and only if it has opened the round before
    /// or enough time has passed for that round to have gone by without it.
    pub fn observe(&mut self, current: u32, now: Instant) {
        match self.next {
            None => {
                self.next = Some(current);
                self.first = current;
                self.moved = Some(now);
            }
            Some(next) if current == next + 1 => {
                let waited = self
                    .moved
                    .is_none_or(|at| now.duration_since(at) >= self.floor);
                if waited {
                    self.next = Some(current);
                    self.moved = Some(now);
                }
            }
            Some(_) => {}
        }
    }

    /// Whether to open `round` now, the table being in round `current`. True once for a round.
    pub fn take(&mut self, round: u32, current: u32, now: Instant) -> bool {
        let expected = self.next == Some(round) && round == current;
        if !expected || round - self.first >= self.openings {
            return false;
        }
        self.next = Some(round + 1);
        self.moved = Some(now);
        true
    }
}

/// A block message did not prove its table's state: it named another leaf, its proof does not
/// hold under the verified root, or the leaf is not a table's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotProven;

/// A table's leaf as a certified root commits to it, from a block message. The key is computed
/// here from the table's number and the height is the caller's, the verified block's: nothing
/// the message says about either is used, and a message that names another key is refused.
/// `Ok(None)` if the message carries no proof or the table has no leaf; `Err` if what it
/// carries does not prove this table's state at that height.
pub fn proven_leaf(
    light: &Light,
    height: u64,
    table: u64,
    message: &Json,
) -> Result<Option<Option<Json>>, NotProven> {
    let Some(proof) = message
        .get("proof")
        .and_then(Json::as_str)
        .and_then(parse_hex)
    else {
        return Ok(None);
    };
    let key = table_key(table);
    if parse_hex(str_field(message, "leafKey")).as_deref() != Some(&key[..]) {
        return Err(NotProven);
    }
    let leaf = message
        .get("leaf")
        .and_then(Json::as_str)
        .and_then(parse_hex);
    light
        .read(height, &key, leaf.as_deref(), &proof)
        .map_err(|_| NotProven)?;
    let parsed = match leaf {
        None => None,
        Some(bytes) => Some(
            String::from_utf8(bytes)
                .ok()
                .and_then(|text| Json::parse(&text).ok())
                .ok_or(NotProven)?,
        ),
    };
    Ok(Some(parsed))
}

/// What one agent saw of one heat.
#[derive(Clone, Debug, Default)]
pub struct HeatReport {
    /// The table.
    pub table: u64,
    /// The agent's seat.
    pub seat: usize,
    /// Milliseconds from sending each transaction to seeing it in a finalized block.
    pub latencies: Vec<u64>,
    /// The codes of its transactions that were refused.
    pub refused: Vec<String>,
    /// Milliseconds from sending the buy-in to the first round's start.
    pub join_to_round_ms: u64,
    /// The heat's length on the wall clock, first phase to over.
    pub wall_ms: u64,
    /// The heat's length on the table's clock.
    pub clock_ms: i64,
    /// Transactions sent, and their bytes.
    pub txs: u64,
    /// Bytes of the transactions sent.
    pub tx_bytes: u64,
    /// Blocks seen from the first round to the settlement, and their bytes.
    pub blocks: u64,
    /// Bytes of those blocks.
    pub block_bytes: u64,
    /// Certificates that verified, and that did not.
    pub certificates: u64,
    /// Certificates or blocks that did not verify.
    pub certificates_bad: u64,
    /// Proofs of the table's state that held, and that did not.
    pub proofs: u64,
    /// Proofs that did not hold.
    pub proofs_bad: u64,
    /// Openings of its own the chain counted as missed.
    pub misses: u64,
    /// How the heat ended: "settled", "faulted", "returned" or "released".
    pub ended: String,
    /// The handoffs the light client followed during the heat.
    pub handoffs: u64,
}

/// An agent.
pub struct Agent {
    key: ed25519::PrivateKey,
    /// The agent's account.
    pub address: Key,
    addrs: Vec<SocketAddr>,
    at: usize,
    conn: Conn,
    light: Option<Light>,
    chain_id: Hash,
    rules_hash: Hash,
    nonce: u64,
    height: u64,
    seq: u64,
    pending: BTreeMap<String, Instant>,
    /// The game it asks for at the lobby; none takes the tier's rotation.
    pub game: Option<GameId>,
}

impl Agent {
    /// An agent for `key` that trusts `genesis`, talking to the gateways at `addrs`.
    pub fn new(
        genesis: &Genesis,
        addrs: Vec<SocketAddr>,
        start: usize,
        key: ed25519::PrivateKey,
        light: bool,
    ) -> Agent {
        let trusted = Light::new(genesis).expect("the genesis builds");
        let (chain_id, rules_hash) = (trusted.chain_id(), trusted.rules_hash());
        let conn = Conn::open(&addrs, start);
        let mut agent = Agent {
            address: key_of(&key.public_key()),
            key,
            addrs,
            at: start,
            conn,
            light: light.then_some(trusted),
            chain_id,
            rules_hash,
            nonce: 0,
            height: 0,
            seq: 0,
            pending: BTreeMap::new(),
            game: None,
        };
        agent.catch_up();
        agent
    }

    /// The light client, if this agent is one.
    pub fn light(&self) -> Option<&Light> {
        self.light.as_ref()
    }

    fn reconnect(&mut self) {
        thread::sleep(Duration::from_millis(200));
        self.at += 1;
        self.conn = Conn::open(&self.addrs, self.at);
        self.catch_up();
    }

    /// Ask for the handoffs since the last term the light client holds, and take them in order.
    fn catch_up(&mut self) {
        let Some(light) = self.light.as_mut() else {
            return;
        };
        self.conn.send(Json::obj([
            ("t", Json::from("handoffs")),
            ("from", Json::Int(light.term() as i64 + 1)),
        ]));
        if let Some(reply) = self.conn.until("handoffs") {
            for h in reply.get("list").and_then(Json::as_arr).unwrap_or(&[]) {
                if let Some(bytes) = h.as_str().and_then(parse_hex) {
                    let _ = light.handoff(&bytes);
                }
            }
        }
    }

    /// Read the account's nonce and the gateway's head height. A wrong answer costs a refused transaction.
    pub fn sync_nonce(&mut self) {
        loop {
            self.conn.send(Json::obj([("t", Json::from("describe"))]));
            if let Some(desc) = self.conn.until("describe") {
                self.height = int_field(&desc, "height").max(0) as u64;
            } else {
                self.reconnect();
                continue;
            }
            self.conn.send(Json::obj([
                ("t", Json::from("account")),
                ("address", Json::from(hex(&self.address))),
            ]));
            match self.conn.until("account") {
                Some(account) => {
                    self.nonce = int_field(&account, "nonce") as u64;
                    return;
                }
                None => self.reconnect(),
            }
        }
    }

    fn tx_until(&self) -> u64 {
        let h = self
            .light
            .as_ref()
            .and_then(Light::height)
            .unwrap_or(self.height);
        h.saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS.min(500))
    }

    /// Sign a call and send it. Returns its bytes' length.
    pub fn submit(&mut self, call: Call) -> usize {
        let nonce = if call.counted() {
            self.nonce += 1;
            self.nonce - 1
        } else {
            0
        };
        let tx = if call.requires_until() {
            Tx::sign_until(&self.chain_id, &self.key, nonce, self.tx_until(), call)
        } else {
            Tx::sign(&self.chain_id, &self.key, nonce, call)
        };
        let bytes = tx.encode();
        self.pending.insert(hex(tx.id().as_ref()), Instant::now());
        self.conn.send(Json::obj([
            ("t", Json::from("submit")),
            ("tx", Json::from(hex(&bytes))),
        ]));
        bytes.len()
    }

    /// Send a kernel transaction and wait until a finalized block carries it. Returns whether
    /// it was carried out. A submit the gateway refuses outright, a connection that drops, or a
    /// transaction no block ever carries — refused past admission or stuck behind a nonce gap —
    /// ends the wait instead of holding it forever.
    pub fn kernel(&mut self, body: TxBody) -> bool {
        self.sync_nonce();
        self.conn.send(Json::obj([("t", Json::from("sub"))]));
        let tx = Tx::sign_until(
            &self.chain_id,
            &self.key,
            self.nonce,
            self.tx_until(),
            Call::Kernel(body),
        );
        let id = hex(tx.id().as_ref());
        self.conn.send(Json::obj([
            ("t", Json::from("submit")),
            ("tx", Json::from(hex(&tx.encode()))),
        ]));
        let until = Instant::now() + Duration::from_secs(600);
        loop {
            if Instant::now() > until {
                return false;
            }
            let Some(message) = self.conn.recv() else {
                return false;
            };
            match message.get("t").and_then(Json::as_str) {
                Some("refused") => return false,
                Some("block") => {
                    for tx in message.get("txs").and_then(Json::as_arr).unwrap_or(&[]) {
                        if let Some((got, ok, _)) = receipt(tx) {
                            if got == id {
                                return ok;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Check a block message as a light client does. None if this agent is not one, or the
    /// block did not verify. With a table named, the second part is that table's leaf as the
    /// certified root commits to it: the only thing a light agent takes the table's stage from.
    fn verify(
        &mut self,
        message: &Json,
        table: Option<u64>,
        report: &mut HeatReport,
    ) -> Option<(Seen, Option<Json>)> {
        let light = self.light.as_mut()?;
        if let Some(handoff) = message
            .get("handoff")
            .and_then(Json::as_str)
            .and_then(parse_hex)
        {
            if light.handoff(&handoff).is_ok() {
                report.handoffs += 1;
            }
        }
        let block = parse_hex(str_field(message, "block"))?;
        let certificate = message
            .get("certificate")
            .and_then(Json::as_str)
            .and_then(parse_hex);
        let seen = match light.block(&block, certificate.as_deref()) {
            Ok(seen) => seen,
            Err(_) => {
                report.certificates_bad += 1;
                return None;
            }
        };
        // The height is the verified block's own, never the one the message states.
        let Seen::Final(heights) = &seen else {
            return Some((seen, None));
        };
        report.certificates += 1;
        let (Some(height), Some(table)) = (heights.last().copied(), table) else {
            return Some((seen, None));
        };
        let leaf = match proven_leaf(light, height, table, message) {
            Ok(Some(leaf)) => {
                report.proofs += 1;
                leaf
            }
            Ok(None) => None,
            Err(NotProven) => {
                report.proofs_bad += 1;
                None
            }
        };
        Some((seen, leaf))
    }

    /// Buy in at a tier's public lobby and play the heat to its end. `heat` numbers the secret
    /// the seat commits under.
    pub fn play_heat(&mut self, tier: u8, heat: u64) -> HeatReport {
        let mut report = HeatReport::default();
        let mine = hex(&self.address);
        let mut secret_input = self
            .key
            .sign(b"DRAUPNIR_SEAT_SECRET", &heat.to_be_bytes())
            .as_ref()
            .to_vec();
        secret_input.extend_from_slice(&self.address);
        let secret = keccak256(&secret_input);
        let commit = Commit {
            rounds: chain_root(&secret),
            cards: chain_root(&keccak256(&secret)),
        };
        let light = self.light.is_some();
        let subscribe = |agent: &mut Agent, table: Option<u64>, seat: Option<usize>| {
            let mut pairs = vec![
                ("t", Json::from("sub")),
                ("full", Json::Bool(light)),
                ("proofs", Json::Bool(light)),
            ];
            if let Some(table) = table {
                pairs.push(("table", Json::Int(table as i64)));
            }
            if let Some(seat) = seat {
                pairs.push(("seat", Json::Int(seat as i64)));
            }
            agent.conn.send(Json::obj(pairs));
        };
        self.sync_nonce();
        self.pending.clear();
        subscribe(self, None, None);
        let joined = Instant::now();
        let enter = Call::Enter {
            lobby: Lobby { tier, room: 0 },
            commit,
            pinned: self.rules_hash,
            game: self.game,
        };
        report.tx_bytes += self.submit(enter) as u64;
        report.txs += 1;

        let mut table: Option<u64> = None;
        let mut seat: Option<usize> = None;
        let mut started: Option<(Instant, i64)> = None;
        let mut acting = 0usize;
        let mut gate = OpenGate::new(MAX_LINKS, Duration::from_millis(ROUND_FLOOR_MS));
        // The sealed phase it last sealed in, the seal's hash, the reveal it owes, and whether
        // it was sent.
        let mut sealed: Option<(i64, String, Action, bool)> = None;
        loop {
            let Some(message) = self.conn.until("block") else {
                // What was sent to a gateway that died may never have reached a block.
                self.reconnect();
                self.pending.clear();
                acting = 0;
                subscribe(self, table, seat);
                continue;
            };
            let now = Instant::now();
            let verified = self.verify(&message, table, &mut report);
            if started.is_some() {
                report.blocks += 1;
                report.block_bytes += int_field(&message, "size") as u64;
            }
            for tx in message.get("txs").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some((id, ok, why)) = receipt(tx) else {
                    continue;
                };
                if let Some(at) = self.pending.remove(id) {
                    report
                        .latencies
                        .push(now.duration_since(at).as_millis() as u64);
                    if !ok {
                        report.refused.push(why.to_string());
                    }
                    acting = acting.saturating_sub(1);
                }
            }
            for event in message.get("events").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some([at, what]) = event.as_arr() else {
                    continue;
                };
                let kind = str_field(what, "t");
                if table.is_none() {
                    match kind {
                        "seated" => {
                            let seats = what.get("seats").and_then(Json::as_arr).unwrap_or(&[]);
                            if let Some(index) =
                                seats.iter().position(|s| s.as_str() == Some(&mine))
                            {
                                table = at.as_int().map(|t| t as u64);
                                seat = Some(index);
                                report.table = table.unwrap_or(0);
                                report.seat = index;
                                subscribe(self, table, seat);
                            }
                        }
                        "released" if str_field(what, "key") == mine => {
                            report.ended = "released".into();
                            return report;
                        }
                        _ => {}
                    }
                }
                if table.is_none() || at.as_int() != table.map(|t| t as i64) {
                    continue;
                }
                match kind {
                    "heat" => {
                        let inner = what.get("what").unwrap_or(&Json::Null);
                        match str_field(inner, "t") {
                            "phase" if started.is_none() => {
                                started = Some((now, int_field(inner, "at")));
                                report.join_to_round_ms =
                                    now.duration_since(joined).as_millis() as u64;
                            }
                            "over" => {
                                if let Some((at, clock)) = started {
                                    report.wall_ms = now.duration_since(at).as_millis() as u64;
                                    report.clock_ms = int_field(inner, "at") - clock;
                                }
                            }
                            _ => {}
                        }
                    }
                    "missed"
                        if what.get("seat").and_then(Json::as_int) == seat.map(|s| s as i64) =>
                    {
                        report.misses += 1
                    }
                    "settled" | "faulted" | "returned" => {
                        report.ended = kind.to_string();
                        return report;
                    }
                    _ => {}
                }
            }
            let (Some(id), Some(my_seat)) = (table, seat) else {
                continue;
            };
            // Blocks sent before the subscription named the table carry no view of it.
            let Some(table_view) = message.get("table") else {
                continue;
            };
            // The stage this agent acts on. A light agent takes it from the table's leaf as
            // proven under the root it has just verified, and from nothing else: a block that
            // came with no certificate, or with no proof of the table, moves it to nothing. An
            // agent that is not a light client has only the gateway's word, and says so.
            let stated = table_view.get("summary").unwrap_or(&Json::Null);
            // The leaf is the one proven under the root of a final block this agent verified,
            // and nothing a gateway states: a seal is built and a salt released only from it.
            let (summary, proven) = match (&self.light, &verified) {
                (None, _) => (stated, None),
                (Some(_), Some((Seen::Final(_), Some(leaf)))) => {
                    (leaf.get("summary").unwrap_or(&Json::Null), Some(leaf))
                }
                (Some(_), _) => continue,
            };
            let heat = proven.and_then(|l| l.get("heat")).unwrap_or(&Json::Null);
            let phase_index = heat.get("phaseIndex").and_then(Json::as_int);
            if str_field(summary, "table") != id.to_string() {
                continue;
            }
            let current = int_field(summary, "round") as u32;
            if let Some(game) = mine_table::games::game(GameId(int_field(summary, "game") as u32)) {
                gate.limit(game.openings);
            }
            gate.observe(current, Instant::now());
            let stage = summary.get("stage").unwrap_or(&Json::Null);
            match str_field(stage, "t") {
                "reveal" => {
                    // The reveal of what it sealed, once, when the window for its phase opens.
                    if let Some((phase, hash, reveal, sent @ false)) = &mut sealed {
                        if reveal_now(proven, id, my_seat, *phase, hash) {
                            *sent = true;
                            self.seq += 1;
                            report.tx_bytes += self.submit(Call::Play(PlayCall::Act {
                                table: id,
                                seq: self.seq,
                                action: reveal.to_json().canonical(),
                            })) as u64;
                            report.txs += 1;
                        }
                    }
                }
                "opening" => {
                    // The device opens only once it holds the certificate of the block in which
                    // betting closed (GDD 10.5, step 3), and only the round it expects: a link
                    // opens every link before it, so a round named early by a gateway would
                    // give away the rounds between.
                    let round = int_field(stage, "round") as u32;
                    if gate.take(round, current, Instant::now()) {
                        if let Some(link) = link_at(&secret, round) {
                            report.tx_bytes += self.submit(Call::Play(PlayCall::Open {
                                table: id,
                                round,
                                link,
                            })) as u64;
                            report.txs += 1;
                        }
                    }
                }
                "play" if acting == 0 => {
                    let Some(view) = table_view.get("view").and_then(parse_view) else {
                        continue;
                    };
                    if view.me != Some(my_seat) || view.phase.kind != PhaseKind::Act {
                        continue;
                    }
                    // In a sealed phase it sends a seal: a move by the game's house strategy, drawn
                    // from its own secret, under a salt from the same secret, revealed when the
                    // window opens. A move in the clear would show in a public block before the
                    // others had sealed, so without the phase's proven state it sends nothing.
                    if view.phase.sealed {
                        let game =
                            mine_table::games::game(GameId(int_field(summary, "game") as u32));
                        // Only an agent that proves the table's leaf seals: an agent on a gateway's
                        // word sends nothing in a sealed phase, as a move in the clear would show.
                        let (Some(game), Some(phase), Some(_)) = (game, phase_index, proven) else {
                            continue;
                        };
                        if sealed.as_ref().is_some_and(|(p, ..)| *p == phase)
                            || !(game.sealed_now)(heat)
                        {
                            continue;
                        }
                        let draw = |what: &[u8]| {
                            let mut data = what.to_vec();
                            data.extend_from_slice(&secret);
                            data.extend_from_slice(&phase.to_be_bytes());
                            keccak256(&data)
                        };
                        let moves = (game.house_move)(heat, my_seat, &draw(b"draupnir/agent/move"));
                        let Ok(list) = (game.sealed_list)(heat, my_seat, &moves) else {
                            continue;
                        };
                        if list.is_empty() {
                            continue;
                        }
                        let salt = draw(b"draupnir/agent/salt");
                        let (seal, reveal) =
                            seal_and_reveal(id, phase as usize, my_seat, &salt, &list);
                        let hash = seal.str("hash").unwrap_or("").to_string();
                        sealed = Some((phase, hash, reveal, false));
                        self.seq += 1;
                        report.tx_bytes += self.submit(Call::Play(PlayCall::Act {
                            table: id,
                            seq: self.seq,
                            action: seal.to_json().canonical(),
                        })) as u64;
                        report.txs += 1;
                        acting += 1;
                        continue;
                    }
                    // In an open phase it takes the first move open to it.
                    let actions: Vec<Action> = view
                        .legal
                        .iter()
                        .find(|a| a.blocked.is_none())
                        .map(|a| Action::new(&a.kind))
                        .into_iter()
                        .collect();
                    if actions.is_empty() {
                        continue;
                    }
                    for action in actions {
                        self.seq += 1;
                        let call = Call::Play(PlayCall::Act {
                            table: id,
                            seq: self.seq,
                            action: action.to_json().canonical(),
                        });
                        report.tx_bytes += self.submit(call) as u64;
                        report.txs += 1;
                        acting += 1;
                    }
                }
                _ => {}
            }
        }
    }
}

/// Whether an agent releases the salt of its seal for `phase` at `table`: only when `proven`, a
/// table leaf proven under a final block this agent verified, shows that very table in its
/// reveal window for that phase (`Stage::Reveal`, entered by the chain only once the phase's clock
/// has ended), with this seat's seal of `hash` taken into the table's list. A gateway's word, a
/// stale leaf of the sealing phase, another phase's window or a seal the chain never took
/// releases nothing.
pub fn reveal_now(proven: Option<&Json>, table: u64, seat: usize, phase: i64, hash: &str) -> bool {
    let Some(leaf) = proven else {
        return false;
    };
    let summary = leaf.get("summary").unwrap_or(&Json::Null);
    let stage = summary.get("stage").unwrap_or(&Json::Null);
    let heat = leaf.get("heat").unwrap_or(&Json::Null);
    str_field(summary, "table") == table.to_string()
        && str_field(stage, "t") == "reveal"
        && heat.get("phaseIndex").and_then(Json::as_int) == Some(phase)
        && leaf
            .get("seals")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .any(|s| {
                s.get("seat").and_then(Json::as_int) == Some(seat as i64)
                    && s.get("hash").and_then(Json::as_str) == Some(hash)
            })
}

/// The value at a percentile of a sorted list.
pub fn percentile(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() {
        0
    } else {
        sorted[(sorted.len() - 1) * p / 100]
    }
}

/// Several agents' reports of their heats as one JSON report.
pub fn summarize(reports: &[HeatReport], elapsed: Duration) -> Json {
    let num = |v: u64| Json::Int(v as i64);
    let mut all: Vec<u64> = reports
        .iter()
        .flat_map(|r| r.latencies.iter().copied())
        .collect();
    all.sort_unstable();
    let mut by_table: BTreeMap<u64, Vec<&HeatReport>> = BTreeMap::new();
    for r in reports {
        by_table.entry(r.table).or_default().push(r);
    }
    let heats = by_table.iter().map(|(table, seats)| {
        let mut joins: Vec<u64> = seats.iter().map(|r| r.join_to_round_ms).collect();
        joins.sort_unstable();
        let mut refused: BTreeMap<&str, i64> = BTreeMap::new();
        for why in seats.iter().flat_map(|r| r.refused.iter()) {
            *refused.entry(why).or_default() += 1;
        }
        let watcher = seats
            .iter()
            .max_by_key(|r| r.certificates)
            .expect("a table has a seat");
        Json::obj([
            ("table", num(*table)),
            ("seats", num(seats.len() as u64)),
            ("ended", Json::from(watcher.ended.as_str())),
            ("txs", num(seats.iter().map(|r| r.txs).sum())),
            ("txBytes", num(seats.iter().map(|r| r.tx_bytes).sum())),
            ("blocks", num(watcher.blocks)),
            ("blockBytes", num(watcher.block_bytes)),
            ("wallMs", num(watcher.wall_ms)),
            ("clockMs", Json::Int(watcher.clock_ms)),
            (
                "joinToRoundMs",
                Json::Arr(joins.iter().map(|j| num(*j)).collect()),
            ),
            ("misses", num(seats.iter().map(|r| r.misses).sum())),
            (
                "refused",
                Json::Obj(
                    refused
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), Json::Int(v)))
                        .collect(),
                ),
            ),
            ("certificates", num(watcher.certificates)),
            (
                "certificatesBad",
                num(seats.iter().map(|r| r.certificates_bad).sum()),
            ),
            ("proofs", num(watcher.proofs)),
            ("proofsBad", num(seats.iter().map(|r| r.proofs_bad).sum())),
            ("handoffs", num(watcher.handoffs)),
        ])
    });
    Json::obj([
        ("elapsedMs", num(elapsed.as_millis() as u64)),
        ("actions", num(all.len() as u64)),
        ("latencyP50", num(percentile(&all, 50))),
        ("latencyP95", num(percentile(&all, 95))),
        ("latencyP99", num(percentile(&all, 99))),
        ("latencyMax", num(percentile(&all, 100))),
        ("heats", Json::Arr(heats.collect())),
    ])
}
