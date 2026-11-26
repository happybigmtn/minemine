//! The gateway a validator serves: one line of JSON per message over TCP.
//!
//! Everything it serves is public chain state, and a client need not trust it: a block comes
//! with its finality certificate, a read with its proof, and the description with hashes the
//! client can recompute. What one account or one connection may ask is a rule of the chain
//! (`NodeRules`), not a policy of this gateway.
use crate::ws::{Doors, Ticket, WebLimits};
use commonware_cryptography::bls12381::primitives::variant::MinSig;
use mine_core::{hex, parse_hex, Json};
use mine_kernel::art::{
    current_curve_sell_bid, effective_ask_price, quote_mint_one, ASK_MODE_CURVE_PLUS,
    ASK_MODE_FIXED,
};
use mine_kernel::AccountId;
use mine_node::{
    app::{Mailbox, Published, Sink},
    describe,
    exec::{
        account_key, art_dependency_chunk_key, art_dependency_key, art_release_key,
        art_release_script_chunk_key, art_release_script_key, art_token_key, custody_key,
        table_key, Chain, Note,
    },
    kcodec,
    types::{Key, Tx},
};
use mine_registry::{registry::Event as RegEvent, Stage};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

/// The window an allowance is counted in.
pub const QUOTA_WINDOW: Duration = Duration::from_secs(10);

pub(crate) fn is_submission(request: &Json) -> bool {
    matches!(
        request.get("t").and_then(Json::as_str),
        Some(
            "submit"
                | "custody-create"
                | "custody-propose"
                | "custody-approve"
                | "custody-execute"
                | "custody-cancel"
                | "custody-withdraw"
        )
    )
}

fn custody_method(tx: &Tx) -> Option<&'static str> {
    use mine_kernel::{custody::Call, TxBody};
    match &tx.call {
        mine_node::types::Call::Kernel(TxBody::Custody(call)) => Some(match call {
            Call::Create(_) => "custody-create",
            Call::Propose { .. } => "custody-propose",
            Call::Approve(_) => "custody-approve",
            Call::Execute(_) => "custody-execute",
            Call::Cancel(_) => "custody-cancel",
            Call::WithdrawApproval(_) => "custody-withdraw",
        }),
        _ => None,
    }
}

/// A count as JSON.
pub fn num<T: TryInto<i64>>(v: T) -> Json {
    Json::Int(v.try_into().ok().expect("the number fits a JSON integer"))
}

/// An allowance: so many in each window.
#[derive(Clone, Copy, Debug)]
pub struct Allowance {
    started: Instant,
    used: u32,
}

impl Allowance {
    /// A fresh allowance.
    pub fn new(now: Instant) -> Allowance {
        Allowance {
            started: now,
            used: 0,
        }
    }

    /// Take `count` of `limit` at once, at `now`, or none. False if the window has fewer left.
    pub fn take_many(&mut self, count: u32, limit: u32, now: Instant) -> bool {
        if now.duration_since(self.started) >= QUOTA_WINDOW {
            *self = Allowance::new(now);
        }
        if self.used.saturating_add(count) > limit {
            return false;
        }
        self.used += count;
        true
    }

    /// Take one of `limit`, at `now`. False if the window's allowance is spent.
    pub fn take(&mut self, limit: u32, now: Instant) -> bool {
        if now.duration_since(self.started) >= QUOTA_WINDOW {
            *self = Allowance::new(now);
        }
        if self.used >= limit {
            return false;
        }
        self.used += 1;
        true
    }
}

/// A connection's two windows: reads, and submits kept apart, so a burst of reads can never
/// spend what a tap needs. A submit is still counted — a signature is checked whether or not
/// it passes — but against its own allowance.
#[derive(Debug)]
pub struct Quotas {
    /// Reads: `{"t":"read"}` and every other request that is not a submit.
    pub reads: Allowance,
    /// Submits: each transaction's signature costs `PASSKEY_SUBMIT_READS` reads worth of work
    /// against the same per-connection limit a read faces.
    pub submits: Allowance,
}

impl Quotas {
    /// Both windows fresh at `now`.
    pub fn new(now: Instant) -> Quotas {
        Quotas {
            reads: Allowance::new(now),
            submits: Allowance::new(now),
        }
    }
}

/// What a connection has asked to be streamed.
#[derive(Clone, Default)]
pub struct Subscription {
    /// Whether it has subscribed at all.
    pub on: bool,
    /// The table whose state it wants with every block.
    pub table: Option<u64>,
    /// The seat whose view of that table it wants; a spectator's if none.
    pub seat: Option<usize>,
    /// Whether it wants each block's bytes, to check the certificate against.
    pub full: bool,
    /// Whether it wants the table's leaf with its proof under each block's root.
    pub proofs: bool,
    /// Whether it wants each block's casino presence events (`casino::presence_events`).
    pub presence: bool,
    /// Other leaves it wants with their proofs under each block's root, by key: at most
    /// [`MAX_WATCH`]. A phone names its own account's leaf here, so that its balance and nonce
    /// are proven at every block and never taken on the gateway's word.
    pub watch: Vec<Vec<u8>>,
}

/// What a submitted transaction with a passkey's signature costs a connection, in reads.
/// Checking one is a P-256 verification, about six times an ed25519 signature, and anyone can
/// send bytes; so each is counted against the connection's allowance of reads, at this weight,
/// before anything is verified. With 200 reads in ten seconds that is twenty in ten seconds
/// from a connection that asks for nothing else. A player sends one at first run and one for
/// each Renew, Revoke or change of owners.
pub const PASSKEY_SUBMIT_READS: u32 = 10;

/// The most leaves one subscription may watch. A session that waits on a buy-in and watches
/// the market names seven: its account, the hold and the table counters, and the market's
/// four.
pub const MAX_WATCH: usize = 8;

/// The most bytes of one request line on the TCP front, as [`ws::MAX_MESSAGE`] bounds a
/// WebSocket message: a request is a few hundred bytes, and a line past this ends the
/// connection rather than being held in memory.
pub const MAX_LINE: usize = 64 * 1024;

/// How long a raw TCP connection may sit idle before its first request line. Once any first line
/// has arrived the timeout is removed: a subscriber then rightly waits silent for the next block.
const TCP_FIRST_LINE_TIMEOUT: Duration = Duration::from_secs(10);

/// A raw TCP stream with one absolute deadline for its first line. `set_read_timeout` alone is
/// a deadline for each separate read, so a peer sending a byte at a time could otherwise hold a
/// connection open forever without ever completing a line.
struct FirstLine {
    stream: TcpStream,
    until: Option<Instant>,
}

impl FirstLine {
    fn clear(&mut self) {
        self.until = None;
        let _ = self.stream.set_read_timeout(None);
    }
}

impl Read for FirstLine {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(until) = self.until {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(left))?;
        }
        self.stream.read(buf)
    }
}

/// What the gateway has counted, for the measurements.
#[derive(Default)]
pub struct Counters {
    /// Transactions accepted from clients.
    pub submitted: AtomicU64,
    /// Requests refused for quota.
    pub throttled: AtomicU64,
    /// Block messages written to subscribers.
    pub streamed: AtomicU64,
    /// Bytes of block messages written.
    pub streamed_bytes: AtomicU64,
}

/// The gateway.
pub struct Hub {
    subscribers: Mutex<Vec<mpsc::Sender<Arc<Published>>>>,
    latest: Mutex<Option<Arc<Published>>>,
    genesis: Arc<Chain>,
    submit: Mutex<Option<Mailbox>>,
    submits: Mutex<BTreeMap<Key, Allowance>>,
    /// What it has counted.
    pub counters: Counters,
    /// The standing and the pool's path (`island`).
    island: crate::island::Island,
    /// What each account won and lost at the tables, and the figures across accounts (`social`).
    social: crate::social::Social,
    /// The forward's trades and each account's record of them (`trades`).
    trades: crate::trades::Trades,
    /// The casino's closes and fairness tests (`casino`).
    casino: crate::casino::Casino,
    /// Which accounts each owner is written down for (`OwnerIndex`).
    owners: Mutex<OwnerIndex>,
}

/// The gateway's own index from an owner to the accounts whose written owners name it, or
/// are waiting to: what answers "which accounts is this key or passkey an owner of" with one
/// map read, however many accounts the chain has. It is no part of consensus and proves
/// nothing: whoever asks proves each account's owners from the account's ring. It is built once
/// from the state the gateway starts on and kept up from each block's transactions, because an
/// account's written owners change only by a transaction of that account. An owner whose
/// removal has come to hold and is not written down yet may still be listed; the proof says so.
#[derive(Default)]
pub struct OwnerIndex {
    by_owner: BTreeMap<Vec<u8>, BTreeSet<Key>>,
    of: BTreeMap<Key, Vec<Vec<u8>>>,
    /// The height of the state it is true of.
    height: u64,
}

impl OwnerIndex {
    fn bytes(owner: &mine_kernel::Owner) -> Vec<u8> {
        match owner {
            mine_kernel::Owner::Key(key) => key.to_vec(),
            mine_kernel::Owner::Passkey(key) => key.to_vec(),
        }
    }

    /// The index of a whole state.
    pub fn of(chain: &Chain) -> OwnerIndex {
        let mut index = OwnerIndex::default();
        for account in chain.kernel.keys.keys() {
            index.note(chain, account.0);
        }
        index.height = chain.head.height;
        index
    }

    /// Bring one account's entries up to what the state says.
    fn note(&mut self, chain: &Chain, account: Key) {
        let now: Vec<Vec<u8>> = chain
            .kernel
            .owner_set(&AccountId(account))
            .map(|set| {
                let waiting = match set.pending.map(|p| p.change) {
                    Some(mine_kernel::OwnerChange::Add(owner)) => Some(owner),
                    _ => None,
                };
                set.owners
                    .iter()
                    .chain(waiting.iter())
                    .map(Self::bytes)
                    .collect()
            })
            .unwrap_or_default();
        for owner in self.of.remove(&account).unwrap_or_default() {
            if let Some(accounts) = self.by_owner.get_mut(&owner) {
                accounts.remove(&account);
                if accounts.is_empty() {
                    self.by_owner.remove(&owner);
                }
            }
        }
        for owner in &now {
            self.by_owner
                .entry(owner.clone())
                .or_default()
                .insert(account);
        }
        if !now.is_empty() {
            self.of.insert(account, now);
        }
    }

    /// Take a block: the accounts its transactions acted for are looked at again. A block that
    /// is not the next one means blocks were missed, and the index is built again.
    pub fn observe(&mut self, block: &mine_node::types::Block, chain: &Chain) {
        if block.height != self.height + 1 {
            *self = OwnerIndex::of(chain);
            return;
        }
        for tx in &block.txs {
            self.note(chain, tx.signer);
        }
        self.height = block.height;
    }

    /// At most `most` accounts an owner is written down for: one map read.
    pub fn accounts(&self, owner: &mine_kernel::Owner, most: usize) -> Vec<Key> {
        self.by_owner
            .get(&Self::bytes(owner))
            .map(|accounts| accounts.iter().take(most).copied().collect())
            .unwrap_or_default()
    }
}

/// The most accounts an `owned` request is answered with.
pub const OWNED_MOST: usize = 8;

impl Sink for Hub {
    fn publish(&self, published: Published) {
        let published = Arc::new(published);
        self.island.observe(&published);
        self.social.observe(&published);
        self.trades.observe(&published);
        self.casino
            .observe(&published.chain, &published.outcome.notes);
        self.casino.observe_presence(&published);
        self.owners
            .lock()
            .unwrap()
            .observe(&published.block, &published.chain);
        *self.latest.lock().unwrap() = Some(published.clone());
        self.subscribers
            .lock()
            .unwrap()
            .retain(|s| s.send(published.clone()).is_ok());
    }
}

fn compression_name(code: u8) -> &'static str {
    match code {
        mine_kernel::art::ART_COMPRESSION_NONE => "none",
        mine_kernel::art::ART_COMPRESSION_GZIP => "gzip",
        mine_kernel::art::ART_COMPRESSION_BROTLI => "brotli",
        _ => "unknown",
    }
}

fn bundle_format_name(code: u8) -> &'static str {
    match code {
        mine_kernel::art::ART_BUNDLE_FORMAT_RSARTB01 => "rsartb01",
        _ => "unknown",
    }
}

fn art_dependency_json(chain: &Chain, dep: &mine_kernel::ArtDependency) -> Json {
    let leaf_key = art_dependency_key(dep.dep_id);
    let (leaf, proof) = chain.prove(&leaf_key);
    let assembled = mine_kernel::art::reassemble_dependency(&chain.kernel, dep);
    let mut chunks = Vec::with_capacity(dep.chunk_count as usize);
    for idx in 0..dep.chunk_count {
        let ckey = art_dependency_chunk_key(dep.dep_id, idx);
        let (cleaf, cproof) = chain.prove(&ckey);
        chunks.push(Json::obj([
            ("index", num(idx)),
            ("bytes", num(cleaf.as_ref().map_or(0, Vec::len))),
            ("key", Json::from(hex(&ckey))),
            ("proof", Json::from(hex(&cproof.encode()))),
        ]));
    }
    let name_version = String::from_utf8(dep.name_version.clone()).unwrap_or_default();
    Json::obj([
        ("t", Json::from("artDependency")),
        ("height", num(chain.head.height)),
        ("depId", num(dep.dep_id)),
        ("nameVersion", Json::from(name_version.as_str())),
        ("compression", num(dep.compression)),
        (
            "compressionName",
            Json::from(compression_name(dep.compression)),
        ),
        ("chunkCount", num(dep.chunk_count)),
        ("storedBytes", num(dep.stored_bytes)),
        ("uncompressedBytes", num(dep.uncompressed_bytes)),
        (
            "storedBlake3",
            Json::from(format!("0x{}", hex(&dep.stored_blake3))),
        ),
        (
            "storedSha256",
            Json::from(format!("0x{}", hex(&dep.stored_sha256))),
        ),
        (
            "uncompressedBlake3",
            Json::from(format!("0x{}", hex(&dep.uncompressed_blake3))),
        ),
        (
            "uncompressedSha256",
            Json::from(format!("0x{}", hex(&dep.uncompressed_sha256))),
        ),
        ("sealed", Json::Bool(dep.sealed)),
        (
            "dataBase64",
            assembled
                .as_deref()
                .map(|b| Json::from(crate::ws::base64(b)))
                .unwrap_or(Json::Null),
        ),
        ("key", Json::from(hex(&leaf_key))),
        (
            "leaf",
            leaf.as_ref()
                .map(|l| Json::from(hex(l)))
                .unwrap_or(Json::Null),
        ),
        ("proof", Json::from(hex(&proof.encode()))),
        ("chunks", Json::Arr(chunks)),
    ])
}

fn art_release_script_json(chain: &Chain, script: &mine_kernel::ArtReleaseScript) -> Json {
    let leaf_key = art_release_script_key(script.release_id);
    let (leaf, proof) = chain.prove(&leaf_key);
    let assembled = mine_kernel::art::reassemble_release_script(&chain.kernel, script);
    let mut chunks = Vec::with_capacity(script.chunk_count as usize);
    for idx in 0..script.chunk_count {
        let ckey = art_release_script_chunk_key(script.release_id, idx);
        let (cleaf, cproof) = chain.prove(&ckey);
        chunks.push(Json::obj([
            ("index", num(idx)),
            ("bytes", num(cleaf.as_ref().map_or(0, Vec::len))),
            ("key", Json::from(hex(&ckey))),
            ("proof", Json::from(hex(&cproof.encode()))),
        ]));
    }
    let deps: Vec<Json> = script
        .dependency_ids
        .iter()
        .filter_map(|id| chain.kernel.art_dependencies.get(id))
        .map(|dep| art_dependency_json(chain, dep))
        .collect();
    let entry_point = String::from_utf8(script.entry_point.clone()).unwrap_or_default();
    let trait_schema_raw = String::from_utf8(script.trait_schema.clone()).unwrap_or_default();
    let trait_schema = Json::parse(&trait_schema_raw).unwrap_or(Json::Null);
    Json::obj([
        ("t", Json::from("artReleaseScript")),
        ("height", num(chain.head.height)),
        ("releaseId", num(script.release_id)),
        ("bundleFormat", num(script.bundle_format)),
        (
            "bundleFormatName",
            Json::from(bundle_format_name(script.bundle_format)),
        ),
        ("compression", num(script.compression)),
        (
            "compressionName",
            Json::from(compression_name(script.compression)),
        ),
        ("entryPoint", Json::from(entry_point.as_str())),
        ("traitSchema", trait_schema),
        ("traitSchemaRaw", Json::from(trait_schema_raw.as_str())),
        (
            "dependencyIds",
            Json::Arr(script.dependency_ids.iter().map(|id| num(*id)).collect()),
        ),
        ("dependencies", Json::Arr(deps)),
        ("chunkCount", num(script.chunk_count)),
        ("storedBytes", num(script.stored_bytes)),
        ("uncompressedBytes", num(script.uncompressed_bytes)),
        (
            "storedBlake3",
            Json::from(format!("0x{}", hex(&script.stored_blake3))),
        ),
        (
            "storedSha256",
            Json::from(format!("0x{}", hex(&script.stored_sha256))),
        ),
        (
            "uncompressedBlake3",
            Json::from(format!("0x{}", hex(&script.uncompressed_blake3))),
        ),
        (
            "uncompressedSha256",
            Json::from(format!("0x{}", hex(&script.uncompressed_sha256))),
        ),
        (
            "codeHashBlake3",
            Json::from(format!("0x{}", hex(&script.code_hash_blake3))),
        ),
        (
            "codeHashSha256",
            Json::from(format!("0x{}", hex(&script.code_hash_sha256))),
        ),
        ("sealed", Json::Bool(script.sealed)),
        (
            "scriptBase64",
            assembled
                .as_deref()
                .map(|b| Json::from(crate::ws::base64(b)))
                .unwrap_or(Json::Null),
        ),
        ("key", Json::from(hex(&leaf_key))),
        (
            "leaf",
            leaf.as_ref()
                .map(|l| Json::from(hex(l)))
                .unwrap_or(Json::Null),
        ),
        ("proof", Json::from(hex(&proof.encode()))),
        ("chunks", Json::Arr(chunks)),
    ])
}

fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Home => "home",
        Stage::Spread => "spread",
        Stage::SharedKey => "sharedKey",
        Stage::Minority => "minority",
        Stage::Open => "open",
    }
}

/// The chain described as data, from a state (GDD section 11 and 11A).
pub fn description(chain: &Chain) -> Json {
    let registry = &chain.registry;
    let terms = registry.terms.iter().map(|t| {
        Json::obj([
            ("number", num(t.number)),
            ("startHeight", num(t.start_height)),
            ("key", Json::from(hex(&t.key))),
            (
                "set",
                Json::Arr(t.set.iter().map(|k| Json::from(hex(k))).collect()),
            ),
            (
                "handoff",
                t.handoff
                    .as_ref()
                    .map(|h| Json::from(hex(&h.encode())))
                    .unwrap_or(Json::Null),
            ),
        ])
    });
    let places = registry
        .places
        .iter()
        .map(|p| p.map(|k| Json::from(hex(&k))).unwrap_or(Json::Null));
    let (halt_ops, halt_hosts) = registry.smallest_halting_group();
    let (sign_ops, sign_hosts) = registry.smallest_signing_group();
    let rules = describe::rules(
        chain.params(),
        &chain.tables.rules,
        chain.config.node,
        &chain.config.wallet,
    );
    Json::obj([
        ("t", Json::from("describe")),
        ("chainId", Json::from(hex(&chain.config.chain_id))),
        ("rulesHash", Json::from(hex(&chain.config.rules_hash))),
        ("frozenHash", Json::from(hex(&chain.config.frozen_hash))),
        (
            "marketsDigest",
            chain
                .config
                .markets_digest
                .map(|h| Json::from(hex(&h)))
                .unwrap_or(Json::Null),
        ),
        ("rules", rules),
        ("schema", describe::schema()),
        ("refusals", describe::refusals()),
        (
            "consensusNamespace",
            Json::from(hex(&mine_node::types::consensus_namespace_for(
                &chain.config.chain_id,
            ))),
        ),
        (
            "stage",
            Json::obj([
                ("name", Json::from(stage_name(registry.stage))),
                ("places", Json::Arr(places.collect())),
                ("quorum", num(registry.quorum())),
                (
                    "smallestHaltingGroup",
                    Json::arr([num(halt_ops), num(halt_hosts)]),
                ),
                (
                    "smallestSigningGroup",
                    Json::arr([num(sign_ops), num(sign_hosts)]),
                ),
                ("terms", Json::Arr(terms.collect())),
                (
                    "ceremony",
                    chain
                        .ceremony
                        .as_ref()
                        .map(|c| {
                            Json::obj([
                                ("round", num(c.round)),
                                ("deadline", num(c.deadline)),
                                ("logs", num(c.logs.len())),
                            ])
                        })
                        .unwrap_or(Json::Null),
                ),
            ]),
        ),
        // The queue of announced rule changes (GDD 10.6). Nothing can enter it yet: see NODE.md.
        ("notices", Json::Arr(Vec::new())),
        ("height", num(chain.head.height)),
    ])
}

impl Hub {
    /// A gateway for a chain that starts from `genesis`.
    pub fn new(genesis: Chain) -> Arc<Hub> {
        Arc::new(Hub {
            subscribers: Mutex::new(Vec::new()),
            latest: Mutex::new(None),
            owners: Mutex::new(OwnerIndex::of(&genesis)),
            genesis: Arc::new(genesis),
            submit: Mutex::new(None),
            submits: Mutex::new(BTreeMap::new()),
            counters: Counters::default(),
            island: crate::island::Island::default(),
            casino: crate::casino::Casino::default(),
            social: crate::social::Social::default(),
            trades: crate::trades::Trades::default(),
        })
    }

    /// Give the gateway the mailbox transactions go into.
    pub fn connect(&self, submit: Mailbox) {
        *self.submit.lock().unwrap() = Some(submit);
    }

    /// Serve connections on `listener`, each on threads of its own. Loopback tests use the
    /// unlimited default; public validators call [`Hub::serve_with_limits`].
    pub fn serve(self: &Arc<Self>, listener: TcpListener) {
        self.serve_with_limits(listener, WebLimits::default());
    }

    /// [`Hub::serve`] under `limits`. A connection past a limit is closed in the accept loop,
    /// before a thread is spent on it. Raw TCP has no `X-Forwarded-For`, so every peer is counted
    /// as its own client even when the same limits value names trusted HTTP proxies.
    pub fn serve_with_limits(self: &Arc<Self>, listener: TcpListener, limits: WebLimits) {
        let hub = self.clone();
        let mut limits = limits;
        limits.forwarded_by.clear();
        let doors = Doors::new(limits);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let Some(ticket) = stream
                    .peer_addr()
                    .ok()
                    .and_then(|peer| doors.enter(peer.ip(), Instant::now()))
                else {
                    drop(stream);
                    continue;
                };
                let hub = hub.clone();
                let _ = thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn(move || hub.connection(stream, ticket));
            }
        });
    }

    /// Every block finalized from now on, for a front end of the gateway other than its own TCP
    /// lines (`ws`): what it does with each is [`block_message`].
    pub fn subscribe(&self) -> mpsc::Receiver<Arc<Published>> {
        let (sender, receiver) = mpsc::channel();
        self.subscribers.lock().unwrap().push(sender);
        receiver
    }

    fn chain(&self) -> Arc<Chain> {
        self.latest
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.chain.clone())
            .unwrap_or_else(|| self.genesis.clone())
    }

    /// The chain's read allowance in one window, for fronts that must persist it by client.
    pub(crate) fn read_limit(&self) -> u32 {
        self.chain().config.node.reads_per_ten_seconds
    }

    /// Lightweight gateway health summary for HTTP liveness probes (`/health` and `/v0/health`).
    pub fn health(&self) -> Json {
        let chain = self.chain();
        Json::obj([
            ("t", Json::from("health")),
            ("ok", Json::Bool(true)),
            ("chainId", Json::from(hex(&chain.config.chain_id))),
            ("height", num(chain.head.height)),
        ])
    }

    /// Take a transaction from a client: it must decode, be signed by its signer on this chain,
    /// and be within its signer's allowance. Returns its id, or the refusal's code.
    pub fn accept(&self, bytes: Vec<u8>, now: Instant) -> Result<String, &'static str> {
        let chain = self.chain();
        let tx = Tx::decode(&bytes).ok_or("gateway/bad-transaction")?;
        // A proof that fails is answered with the reason (`wallet/...`), so that a page can say
        // what was wrong with a passkey's assertion.
        tx.check(&chain.config.chain_id, &chain.config.wallet)
            .map_err(|why| match why {
                "node/bad-signature" => "gateway/bad-transaction",
                why => why,
            })?;
        // Anybody can make a key and name any account as the one it signs for. A session key
        // the state does not say is that account's, or that may not sign this, is dropped here
        // as a bad signature is, before anything is counted. One the state does authorise is
        // counted against the session key itself and never against the account: a stolen
        // session key cannot use up the quota its account needs to revoke it.
        // The same holds of an owner's proof: its key verifies, and only the state says whether
        // it is an owner of the account it names. Each owner is counted by itself, so that no
        // owner of an account can use up the quota another needs to remove it.
        if let Err(why) = chain.may_sign(&tx) {
            return Err(match why.as_str() {
                "node/expired" => "node/expired",
                "node/missing-until" => "node/missing-until",
                "node/until-too-far" => "node/until-too-far",
                "node/custody-inactive" => "node/custody-inactive",
                "node/custody-signer" => "node/custody-signer",
                _ if tx.session.is_some() => "gateway/not-a-session-key",
                _ => "gateway/not-an-owner",
            });
        }
        if matches!(
            tx.call,
            mine_node::types::Call::Admin(_) | mine_node::types::Call::Notice { .. }
        ) {
            if tx.nonce != 0 {
                return Err("node/nonce-not-zero");
            }
            chain.sendable(&tx.signer, &tx.call)?;
        }
        let counted = tx.proved().map_or(*tx.signed_by(), |(_, home)| home.0);
        let limit = chain.config.node.submits_per_ten_seconds;
        {
            let mut submits = self.submits.lock().unwrap();
            if submits.len() > 100_000 {
                submits.retain(|_, a| now.duration_since(a.started) < QUOTA_WINDOW);
            }
            if !submits
                .entry(counted)
                .or_insert_with(|| Allowance::new(now))
                .take(limit, now)
            {
                self.counters.throttled.fetch_add(1, Ordering::Relaxed);
                return Err("gateway/quota");
            }
        }
        let id = hex(tx.id().as_ref());
        if let Some(submit) = self.submit.lock().unwrap().as_ref() {
            submit.submit(bytes);
        }
        self.counters.submitted.fetch_add(1, Ordering::Relaxed);
        Ok(id)
    }

    /// Answer one request. `quotas` is the connection's pair of windows: reads, and submits
    /// kept apart so a burst of reads can never spend what a tap needs.
    pub fn answer(
        &self,
        request: &Json,
        subscription: &Mutex<Subscription>,
        quotas: &mut Quotas,
        now: Instant,
    ) -> Option<Json> {
        let refused = |code: &str| {
            Some(Json::obj([
                ("t", Json::from("refused")),
                ("code", Json::from(code)),
            ]))
        };
        let kind = request.get("t").and_then(Json::as_str)?;
        if is_submission(request) {
            let bytes = request.get("tx").and_then(Json::as_str).and_then(parse_hex);
            // Every submit is counted against the connection's submit window before anything
            // is verified: anyone can send bytes, and a signature check costs whether or not
            // it passes. A passkey's is counted at its weight; any other at one submit.
            let decoded = bytes.as_deref().and_then(Tx::decode);
            let costly = decoded.as_ref().is_some_and(|tx| tx.passkey_checks() > 0);
            let limit = self.chain().config.node.reads_per_ten_seconds;
            let admitted = if costly {
                quotas.submits.take_many(PASSKEY_SUBMIT_READS, limit, now)
            } else {
                quotas.submits.take(limit, now)
            };
            if !admitted {
                self.counters.throttled.fetch_add(1, Ordering::Relaxed);
                return refused("gateway/quota");
            }
            if kind != "submit" && decoded.as_ref().and_then(custody_method) != Some(kind) {
                return refused("gateway/bad-transaction");
            }
            return match bytes
                .ok_or("gateway/bad-transaction")
                .and_then(|b| self.accept(b, now))
            {
                Ok(id) => Some(Json::obj([
                    ("t", Json::from("submitted")),
                    ("id", Json::from(id)),
                ])),
                Err(code) => refused(code),
            };
        }
        let chain = self.chain();
        if !quotas
            .reads
            .take(self.chain().config.node.reads_per_ten_seconds, now)
        {
            self.counters.throttled.fetch_add(1, Ordering::Relaxed);
            return refused("gateway/quota");
        }
        match kind {
            "describe" => Some(description(&chain)),
            "sub" => {
                *subscription.lock().unwrap() = Subscription {
                    on: true,
                    table: request
                        .get("table")
                        .and_then(Json::as_int)
                        .map(|t| t as u64),
                    seat: request
                        .get("seat")
                        .and_then(Json::as_int)
                        .map(|s| s as usize),
                    full: request.get("full").and_then(Json::as_bool).unwrap_or(false),
                    proofs: request
                        .get("proofs")
                        .and_then(Json::as_bool)
                        .unwrap_or(false),
                    presence: request
                        .get("presence")
                        .and_then(Json::as_bool)
                        .unwrap_or(false),
                    watch: request
                        .get("watch")
                        .and_then(Json::as_arr)
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(|k| k.as_str().and_then(parse_hex))
                        .filter(|k| k.len() <= 64)
                        .take(MAX_WATCH)
                        .collect(),
                };
                None
            }
            "account" => {
                let address = request.get("address")?.as_str()?;
                let key: Key = parse_hex(address)?.try_into().ok()?;
                let account = chain.kernel.accounts.get(&AccountId(key));
                Some(Json::obj([
                    ("t", Json::from("account")),
                    ("address", Json::from(address)),
                    ("exists", Json::Bool(account.is_some())),
                    ("nonce", num(account.map_or(0, |a| a.nonce))),
                    (
                        "mine",
                        Json::from(account.map_or(0, |a| a.mine).to_string()),
                    ),
                    // A grant's MINE: it can be a buy-in at the lowest tier and nothing else.
                    // Mined MINE is ordinary MINE, in `mine` (decision 150).
                    (
                        "bound",
                        Json::from(account.map_or(0, |a| a.bound).to_string()),
                    ),
                    // Of `mine`, what landed from shares whose hour is not final, and what of
                    // `mine` the account can spend now (decision 75).
                    (
                        "unchecked",
                        Json::from(account.map_or(0, |a| a.fresh).to_string()),
                    ),
                    (
                        "spendable",
                        Json::from(
                            account
                                .map_or(0, |a| {
                                    mine_node::kcodec::spendable(
                                        a.mine, a.fresh, a.in_play, a.checked,
                                    )
                                })
                                .to_string(),
                        ),
                    ),
                    ("operatorNonce", num(chain.registry.nonce_of(&key))),
                    // The account's session keys, each with its terms, its own nonce and what
                    // it has spent and tipped in its day (`docs/build/KEYS.md`).
                    (
                        "keys",
                        Json::Arr(
                            chain
                                .kernel
                                .keys
                                .get(&AccountId(key))
                                .map(|ring| ring.keys.as_slice())
                                .unwrap_or(&[])
                                .iter()
                                .map(|k| {
                                    let today = k.day == chain.kernel.key_day();
                                    Json::obj([
                                        ("key", Json::from(hex(&k.key.0))),
                                        ("scope", num(u64::from(k.scope))),
                                        ("limit", Json::from(k.limit.to_string())),
                                        ("tips", Json::from(k.tips.to_string())),
                                        ("expires", num(k.expires)),
                                        ("nonce", num(k.nonce)),
                                        (
                                            "spent",
                                            Json::from(if today { k.spent } else { 0 }.to_string()),
                                        ),
                                        (
                                            "tipped",
                                            Json::from(
                                                if today { k.tipped } else { 0 }.to_string(),
                                            ),
                                        ),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                    ("keyDayBlocks", num(chain.kernel.params.key_day_blocks)),
                    // The account's owners and the change that waits, by this gateway's word
                    // (the ring's leaf proves them: `read` its key).
                    (
                        "owners",
                        mine_node::wallet::owners_json(chain.kernel.keys.get(&AccountId(key))),
                    ),
                    (
                        "ownerWaitBlocks",
                        num(chain.kernel.params.owner_wait_blocks),
                    ),
                    (
                        "table",
                        chain
                            .tables
                            .table_of(&AccountId(key))
                            .map(num)
                            .unwrap_or(Json::Null),
                    ),
                    ("height", num(chain.head.height)),
                ]))
            }
            // The accounts an owner is written down for, by this gateway's word: one read of an
            // index of its own (`OwnerIndex`), counted against the connection's reads like any
            // other and answered with at most `OWNED_MOST`. It can hide an account and cannot
            // forge one: the asker proves each answer from the account's ring (`read`). An
            // owner's own account, the one it names by itself, is not looked for here.
            "owned" => {
                let owner =
                    mine_node::wallet::owner_of(&parse_hex(request.get("owner")?.as_str()?)?)?;
                let accounts = self.owners.lock().unwrap().accounts(&owner, OWNED_MOST);
                Some(Json::obj([
                    ("t", Json::from("owned")),
                    (
                        "accounts",
                        Json::Arr(accounts.iter().map(|a| Json::from(hex(a))).collect()),
                    ),
                    ("height", num(chain.head.height)),
                ]))
            }
            "adminQueue" | "read" | "custody" => {
                let key = if kind == "custody" {
                    let address = parse_hex(request.get("address")?.as_str()?)?
                        .try_into()
                        .ok()?;
                    custody_key(&AccountId(address))
                } else if kind == "adminQueue" {
                    mine_node::admin::LEAF_KEY.to_vec()
                } else {
                    parse_hex(request.get("key")?.as_str()?)?
                };
                let (leaf, proof) = chain.prove(&key);
                Some(Json::obj([
                    ("t", Json::from(kind)),
                    ("key", Json::from(hex(&key))),
                    ("height", num(chain.head.height)),
                    (
                        "leaf",
                        leaf.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null),
                    ),
                    ("proof", Json::from(hex(&proof.encode()))),
                ]))
            }
            "balance" => {
                // A read of an account's leaf, with the leaf's first fields spelled out.
                let key: Key = parse_hex(request.get("address")?.as_str()?)?
                    .try_into()
                    .ok()?;
                let leaf_key = account_key(&key);
                let (leaf, proof) = chain.prove(&leaf_key);
                let head = leaf.as_deref().and_then(kcodec::read_account_head);
                Some(Json::obj([
                    ("t", Json::from("balance")),
                    ("key", Json::from(hex(&leaf_key))),
                    ("height", num(chain.head.height)),
                    (
                        "leaf",
                        leaf.as_ref()
                            .map(|l| Json::from(hex(l)))
                            .unwrap_or(Json::Null),
                    ),
                    ("proof", Json::from(hex(&proof.encode()))),
                    (
                        "mine",
                        head.map(|h| Json::from(h.1.to_string()))
                            .unwrap_or(Json::Null),
                    ),
                ]))
            }
            // The gateway's own figures: no proof covers them (`island`).
            "standing" => Some(self.island.standing(&chain.kernel, now)),
            "market" => Some(self.island.market(&chain.kernel)),
            // The gateway's own count of the tables it saw settle (`social`). An address, when
            // named, adds that account's own rows.
            "social" => {
                let who = match request.get("address").and_then(Json::as_str) {
                    Some(a) => Some(AccountId(parse_hex(a)?.try_into().ok()?)),
                    None => None,
                };
                Some(self.social.answer(&chain.kernel, who, now))
            }
            // The gateway's own record of the forward's trades (`trades`). An address, when
            // named, adds that account's own record.
            "trades" => {
                let who = match request.get("address").and_then(Json::as_str) {
                    Some(a) => Some(AccountId(parse_hex(a)?.try_into().ok()?)),
                    None => None,
                };
                Some(self.trades.answer(&chain.kernel, who))
            }
            // Passive NDF AMM & legacy vault read, plus D-307 PERP house and MM rebalancing guard.
            "forwardHouse" => Some(self.trades.forward_house(&chain.kernel)),
            "perpHouse" => {
                let who = match request.get("address") {
                    Some(a) => Some(AccountId(parse_hex(a.as_str()?)?.try_into().ok()?)),
                    None => None,
                };
                Some(self.trades.perp_house(&chain.kernel, who))
            }
            "memeCurve" => {
                let who = match request.get("address") {
                    Some(a) => Some(AccountId(parse_hex(a.as_str()?)?.try_into().ok()?)),
                    None => None,
                };
                let order = match request.get("side").and_then(Json::as_str) {
                    None => None,
                    Some(way) => {
                        let side = match way {
                            "buy" => mine_kernel::Side::Buy,
                            "sell" => mine_kernel::Side::Sell,
                            _ => return None,
                        };
                        Some((side, request.get("amount")?.as_str()?.parse().ok()?))
                    }
                };
                Some(self.trades.meme_curve(&chain.kernel, who, order))
            }
            "mmGuard" => Some(self.trades.mm_guard(&chain.kernel)),
            "liquidityVault" => Some(self.trades.liquidity_vault(&chain.kernel)),
            "veStaking" => {
                let who = match request.get("address").and_then(Json::as_str) {
                    Some(a) => Some(AccountId(parse_hex(a)?.try_into().ok()?)),
                    None => None,
                };
                Some(ve_staking_json(&chain.kernel, who))
            }
            "oddsMarkets" => {
                let who = match request.get("address").and_then(Json::as_str) {
                    Some(a) => Some(AccountId(parse_hex(a)?.try_into().ok()?)),
                    None => None,
                };
                Some(self.trades.odds_markets(&chain.kernel, who))
            }
            // The casino (`casino`): figures with the keys of the leaves that prove them.
            "house" => Some(self.casino.answer(&chain)),
            "jackpot" => {
                let game = mine_kernel::GameId(u32::try_from(request.get("game")?.as_int()?).ok()?);
                let stake = request
                    .get("stake")
                    .and_then(Json::as_str)
                    .and_then(|s| s.parse::<u128>().ok());
                Some(self.casino.jackpot(&chain, game, stake))
            }
            "presence" => {
                // No game asks every game's events and the Hearth's kindness acts at once —
                // the social layer's feed (`docs/build/SOCIAL-LAYER.md`).
                let game = match request.get("game") {
                    Some(v) => Some(mine_kernel::GameId(u32::try_from(v.as_int()?).ok()?)),
                    None => None,
                };
                Some(self.casino.presence(&chain, game))
            }
            "holders" => {
                let who = request
                    .get("address")
                    .and_then(Json::as_str)
                    .and_then(parse_hex)
                    .and_then(|b| <[u8; 32]>::try_from(b).ok())
                    .map(AccountId);
                let top = request
                    .get("top")
                    .and_then(Json::as_int)
                    .unwrap_or(5)
                    .clamp(0, 20) as usize;
                Some(self.casino.holders(&chain, who, top))
            }
            "houseAccount" => {
                let who = AccountId(
                    parse_hex(request.get("address")?.as_str()?)?
                        .try_into()
                        .ok()?,
                );
                Some(self.casino.account(&chain, who))
            }
            "handoffs" => {
                let from = request.get("from").and_then(Json::as_int).unwrap_or(1) as u64;
                let list = chain
                    .registry
                    .terms
                    .iter()
                    .filter(|t| t.number >= from)
                    .filter_map(|t| t.handoff.as_ref())
                    .map(|h| Json::from(hex(&h.encode())));
                Some(Json::obj([
                    ("t", Json::from("handoffs")),
                    ("list", Json::Arr(list.collect())),
                ]))
            }
            "lobby" => {
                let tier = request.get("tier")?.as_int()? as u8;
                let lobby = mine_kernel::Lobby { tier, room: 0 };
                Some(Json::obj([
                    ("t", Json::from("lobby")),
                    ("tier", num(tier)),
                    (
                        "entrants",
                        num(chain.tables.lobby(&lobby).map_or(0, |l| l.entrants.len())),
                    ),
                    (
                        "nextTickAt",
                        chain
                            .tables
                            .next_tick_at(tier)
                            .map(Json::Int)
                            .unwrap_or(Json::Null),
                    ),
                    ("clock", Json::Int(chain.tables.clock)),
                ]))
            }
            // Curated ART on-chain reads: release metadata, full on-chain generator script +
            // dependencies (Art Blocks pattern), token provenance/seed, and dependency registry.
            "artRelease" => {
                let release_id = u32::try_from(request.get("releaseId")?.as_int()?).ok()?;
                let Some(rel) = chain.kernel.art_releases.get(&release_id) else {
                    return refused("art/no-such-release");
                };
                let leaf_key = art_release_key(release_id);
                let (leaf, proof) = chain.prove(&leaf_key);
                let script = chain.kernel.art_release_scripts.get(&release_id);
                let curve_bid = current_curve_sell_bid(rel).unwrap_or(0);
                let next_mint_cost = quote_mint_one(rel, rel.active_supply)
                    .map(|q| q.4)
                    .unwrap_or(0);
                Some(Json::obj([
                    ("t", Json::from("artRelease")),
                    ("height", num(chain.head.height)),
                    ("releaseId", num(rel.release_id)),
                    ("artist", Json::from(hex(&rel.artist.0))),
                    ("codeHashBlake3", Json::from(hex(&rel.code_hash))),
                    ("curveKind", num(rel.curve_kind)),
                    ("p0", Json::from(rel.p0.to_string())),
                    ("pCap", Json::from(rel.p_cap.to_string())),
                    ("paramA", Json::from(rel.param_a.to_string())),
                    ("paramB", Json::from(rel.param_b.to_string())),
                    ("maxActive", num(rel.max_active)),
                    ("maxMints", num(rel.max_mints)),
                    ("activeSupply", num(rel.active_supply)),
                    ("nextSerial", num(rel.next_serial)),
                    ("reserve", Json::from(rel.reserve.to_string())),
                    ("curveBid", Json::from(curve_bid.to_string())),
                    ("nextMintCost", Json::from(next_mint_cost.to_string())),
                    ("mintFeeBps", num(rel.mint_fee_bps)),
                    ("burnFeeBps", num(rel.burn_fee_bps)),
                    ("artistMintBps", num(rel.artist_mint_bps)),
                    ("artistBurnBps", num(rel.artist_burn_bps)),
                    ("secondaryFeeBps", num(rel.secondary_fee_bps)),
                    ("artistSecondaryBps", num(rel.artist_secondary_bps)),
                    ("openHeight", num(rel.open_height)),
                    ("paused", Json::Bool(rel.paused)),
                    ("revealDelayBlocks", num(rel.reveal_delay_blocks)),
                    ("hasOnchainScript", Json::Bool(script.is_some())),
                    ("scriptSealed", Json::Bool(script.is_some_and(|s| s.sealed))),
                    ("key", Json::from(hex(&leaf_key))),
                    (
                        "leaf",
                        leaf.as_ref()
                            .map(|l| Json::from(hex(l)))
                            .unwrap_or(Json::Null),
                    ),
                    ("proof", Json::from(hex(&proof.encode()))),
                ]))
            }
            "artReleaseScript" => {
                let release_id = u32::try_from(request.get("releaseId")?.as_int()?).ok()?;
                let Some(script) = chain.kernel.art_release_scripts.get(&release_id) else {
                    return refused("art/no-such-script");
                };
                Some(art_release_script_json(&chain, script))
            }
            "artToken" => {
                let release_id = u32::try_from(request.get("releaseId")?.as_int()?).ok()?;
                let serial = u32::try_from(request.get("serial")?.as_int()?).ok()?;
                let Some(tok) = chain.kernel.art_tokens.get(&(release_id, serial)) else {
                    return refused("art/no-such-token");
                };
                let leaf_key = art_token_key(release_id, serial);
                let (leaf, proof) = chain.prove(&leaf_key);
                let rel = chain.kernel.art_releases.get(&release_id);
                let code_hash = rel
                    .map(|r| Json::from(hex(&r.code_hash)))
                    .unwrap_or(Json::Null);
                let curve_bid = rel.and_then(current_curve_sell_bid).unwrap_or(0);
                let eff_price = rel.and_then(|r| effective_ask_price(r, tok)).unwrap_or(0);
                let pricing_mode = if tok.ask_mode == ASK_MODE_CURVE_PLUS {
                    "curve_plus"
                } else {
                    "fixed"
                };
                let fixed_price = if tok.listed && tok.ask_mode == ASK_MODE_FIXED {
                    tok.ask_price
                } else {
                    0
                };
                let curve_premium = if tok.listed && tok.ask_mode == ASK_MODE_CURVE_PLUS {
                    tok.ask_price
                } else {
                    0
                };
                Some(Json::obj([
                    ("t", Json::from("artToken")),
                    ("height", num(chain.head.height)),
                    ("releaseId", num(tok.release_id)),
                    ("serial", num(tok.serial)),
                    ("owner", Json::from(hex(&tok.owner.0))),
                    ("seed", Json::from(format!("0x{}", hex(&tok.seed)))),
                    ("mintHeight", num(tok.mint_height)),
                    ("mintPrice", Json::from(tok.mint_price.to_string())),
                    ("burned", Json::Bool(tok.burned)),
                    ("burnHeight", num(tok.burn_height)),
                    ("burnPayout", Json::from(tok.burn_payout.to_string())),
                    ("listed", Json::Bool(tok.listed)),
                    ("pricingMode", Json::from(pricing_mode)),
                    ("askPrice", Json::from(tok.ask_price.to_string())),
                    ("fixedPrice", Json::from(fixed_price.to_string())),
                    ("curvePremium", Json::from(curve_premium.to_string())),
                    ("curveBid", Json::from(curve_bid.to_string())),
                    ("effectivePrice", Json::from(eff_price.to_string())),
                    ("askHeight", num(tok.ask_height)),
                    ("askFeeBps", num(tok.ask_fee_bps)),
                    ("revealed", Json::Bool(tok.revealed)),
                    ("revealHeight", num(tok.reveal_height)),
                    ("codeHashBlake3", code_hash),
                    ("key", Json::from(hex(&leaf_key))),
                    (
                        "leaf",
                        leaf.as_ref()
                            .map(|l| Json::from(hex(l)))
                            .unwrap_or(Json::Null),
                    ),
                    ("proof", Json::from(hex(&proof.encode()))),
                ]))
            }
            "artListings" => {
                let release_id = u32::try_from(request.get("releaseId")?.as_int()?).ok()?;
                let Some(rel) = chain.kernel.art_releases.get(&release_id) else {
                    return refused("art/no-such-release");
                };
                let curve_bid = current_curve_sell_bid(rel).unwrap_or(0);
                let listings: Vec<Json> = chain
                    .kernel
                    .art_tokens
                    .range((release_id, 0)..=(release_id, u32::MAX))
                    .filter(|(_, tok)| !tok.burned && tok.listed)
                    .map(|(_, tok)| {
                        let pricing_mode = if tok.ask_mode == ASK_MODE_CURVE_PLUS {
                            "curve_plus"
                        } else {
                            "fixed"
                        };
                        let fixed_price = if tok.ask_mode == ASK_MODE_FIXED {
                            tok.ask_price
                        } else {
                            0
                        };
                        let curve_premium = if tok.ask_mode == ASK_MODE_CURVE_PLUS {
                            tok.ask_price
                        } else {
                            0
                        };
                        let eff_price = effective_ask_price(rel, tok).unwrap_or(0);
                        Json::obj([
                            ("releaseId", num(tok.release_id)),
                            (
                                "tokenId",
                                Json::from(format!("{}:{}", tok.release_id, tok.serial)),
                            ),
                            ("serial", num(tok.serial)),
                            ("seller", Json::from(hex(&tok.owner.0))),
                            ("seed", Json::from(format!("0x{}", hex(&tok.seed)))),
                            ("pricingMode", Json::from(pricing_mode)),
                            ("fixedPrice", Json::from(fixed_price.to_string())),
                            ("curvePremium", Json::from(curve_premium.to_string())),
                            ("effectivePrice", Json::from(eff_price.to_string())),
                            ("curveBid", Json::from(curve_bid.to_string())),
                            ("listedAtHeight", num(tok.ask_height)),
                            ("askFeeBps", num(tok.ask_fee_bps)),
                            ("revealed", Json::Bool(tok.revealed)),
                        ])
                    })
                    .collect();
                Some(Json::obj([
                    ("t", Json::from("artListings")),
                    ("height", num(chain.head.height)),
                    ("releaseId", num(release_id)),
                    ("activeSupply", num(rel.active_supply)),
                    ("curveBid", Json::from(curve_bid.to_string())),
                    ("listings", Json::Arr(listings)),
                ]))
            }
            "artTokens" => {
                let release_id = u32::try_from(request.get("releaseId")?.as_int()?).ok()?;
                let Some(rel) = chain.kernel.art_releases.get(&release_id) else {
                    return refused("art/no-such-release");
                };
                let owner_filter: Option<AccountId> = match request.get("owner").and_then(Json::as_str)
                {
                    Some(raw) if !raw.trim().is_empty() => {
                        let bytes = parse_hex(raw.trim())?;
                        if bytes.len() != 32 {
                            return refused("gateway/bad-request");
                        }
                        let mut arr = [0u8; 32];
                        arr.copy_from_slice(&bytes);
                        Some(AccountId(arr))
                    }
                    _ => None,
                };
                let curve_bid = current_curve_sell_bid(rel).unwrap_or(0);
                let tokens: Vec<Json> = chain
                    .kernel
                    .art_tokens
                    .range((release_id, 0)..=(release_id, u32::MAX))
                    .filter(|(_, tok)| !tok.burned)
                    .filter(|(_, tok)| owner_filter.is_none_or(|o| tok.owner == o))
                    .map(|(_, tok)| {
                        let pricing_mode = if tok.ask_mode == ASK_MODE_CURVE_PLUS {
                            "curve_plus"
                        } else {
                            "fixed"
                        };
                        let fixed_price = if tok.listed && tok.ask_mode == ASK_MODE_FIXED {
                            tok.ask_price
                        } else {
                            0
                        };
                        let curve_premium = if tok.listed && tok.ask_mode == ASK_MODE_CURVE_PLUS {
                            tok.ask_price
                        } else {
                            0
                        };
                        let eff_price = effective_ask_price(rel, tok).unwrap_or(0);
                        Json::obj([
                            ("releaseId", num(tok.release_id)),
                            ("serial", num(tok.serial)),
                            ("owner", Json::from(hex(&tok.owner.0))),
                            ("seed", Json::from(format!("0x{}", hex(&tok.seed)))),
                            ("mintHeight", num(tok.mint_height)),
                            ("mintPrice", Json::from(tok.mint_price.to_string())),
                            ("revealed", Json::Bool(tok.revealed)),
                            ("revealHeight", num(tok.reveal_height)),
                            ("listed", Json::Bool(tok.listed)),
                            ("pricingMode", Json::from(pricing_mode)),
                            ("fixedPrice", Json::from(fixed_price.to_string())),
                            ("curvePremium", Json::from(curve_premium.to_string())),
                            ("effectivePrice", Json::from(eff_price.to_string())),
                            ("curveBid", Json::from(curve_bid.to_string())),
                            ("listedAtHeight", num(tok.ask_height)),
                            ("askFeeBps", num(tok.ask_fee_bps)),
                        ])
                    })
                    .collect();
                Some(Json::obj([
                    ("t", Json::from("artTokens")),
                    ("height", num(chain.head.height)),
                    ("releaseId", num(release_id)),
                    ("activeSupply", num(rel.active_supply)),
                    ("curveBid", Json::from(curve_bid.to_string())),
                    ("tokens", Json::Arr(tokens)),
                ]))
            }
            "artDependency" => {
                let dep_id = u32::try_from(request.get("depId")?.as_int()?).ok()?;
                let Some(dep) = chain.kernel.art_dependencies.get(&dep_id) else {
                    return refused("art/no-such-dependency");
                };
                Some(art_dependency_json(&chain, dep))
            }
            // The gateway's own counts since it started (`Counters`): no proof covers them, and
            // they say nothing of any account. What tells a pause at this gateway from one of the
            // chain (`client/scripts/feed-probe.mjs`): a `streamed` that stops while `height` moves.
            "stats" => Some(self.stats(&chain)),
            _ => None,
        }
    }

    /// The answer to `stats`: the counters, read once each, and the height of the state served.
    pub fn stats(&self, chain: &Chain) -> Json {
        let load = |c: &AtomicU64| num(c.load(Ordering::Relaxed));
        Json::obj([
            ("t", Json::from("stats")),
            ("height", num(chain.head.height)),
            ("submitted", load(&self.counters.submitted)),
            ("throttled", load(&self.counters.throttled)),
            ("streamed", load(&self.counters.streamed)),
            ("streamedBytes", load(&self.counters.streamed_bytes)),
        ])
    }

    fn connection(self: Arc<Self>, stream: TcpStream, _ticket: Ticket) {
        let _ = stream.set_nodelay(true);
        let Ok(read) = stream.try_clone() else { return };
        let out = Arc::new(Mutex::new(stream));
        let subscription = Arc::new(Mutex::new(Subscription::default()));
        let (sender, receiver) = mpsc::channel::<Arc<Published>>();
        self.subscribers.lock().unwrap().push(sender);
        let alive = Arc::new(AtomicBool::new(true));
        {
            let (out, subscription, hub, alive) = (
                out.clone(),
                subscription.clone(),
                self.clone(),
                alive.clone(),
            );
            let _ = thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn(move || loop {
                    if !alive.load(Ordering::Relaxed) {
                        break;
                    }
                    let published = match receiver.recv_timeout(Duration::from_secs(1)) {
                        Ok(published) => published,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let sub = subscription.lock().unwrap().clone();
                    if !sub.on {
                        continue;
                    }
                    let line = block_message(&published, &sub).canonical();
                    hub.counters.streamed.fetch_add(1, Ordering::Relaxed);
                    hub.counters
                        .streamed_bytes
                        .fetch_add(line.len() as u64 + 1, Ordering::Relaxed);
                    if !send_line(&out, line) {
                        break;
                    }
                });
        }
        let mut quotas = Quotas::new(Instant::now());
        let mut reader = BufReader::new(FirstLine {
            stream: read,
            until: Some(Instant::now() + TCP_FIRST_LINE_TIMEOUT),
        });
        let mut first_line = true;
        // Requests the socket already delivered are held here so a submit is answered before
        // the reads queued ahead of it: a burst of reads can never put a tap behind it.
        let mut pending: VecDeque<Json> = VecDeque::new();
        'outer: loop {
            // A blocking read may have filled BufReader with more than one request. Drain its
            // complete lines before choosing the next ask, even when one is already pending.
            loop {
                let next = {
                    let buf = reader.buffer();
                    buf.iter().position(|&b| b == b'\n').map(|end| {
                        let text = std::str::from_utf8(&buf[..end]).unwrap_or("");
                        (end + 1, Json::parse(text).ok())
                    })
                };
                match next {
                    Some((consumed, parsed)) => {
                        reader.consume(consumed);
                        if let Some(request) = parsed {
                            pending.push_back(request);
                        }
                    }
                    None => break,
                }
            }
            let index = pending
                .iter()
                .position(is_submission)
                .or_else(|| (!pending.is_empty()).then_some(0));
            let Some(index) = index else {
                // No complete request was buffered, so wait for the next line. The pre-first-line
                // idle deadline ends here: a subscriber whose first line was `sub` may then wait
                // silently for blocks for as long as the connection lives.
                let mut line = String::new();
                let read_line = reader
                    .by_ref()
                    .take(MAX_LINE as u64 + 1)
                    .read_line(&mut line);
                if first_line {
                    first_line = false;
                    reader.get_mut().clear();
                }
                let Ok(n) = read_line else {
                    break;
                };
                if n == 0 || line.len() > MAX_LINE {
                    break;
                }
                match Json::parse(&line) {
                    Ok(request) => pending.push_back(request),
                    Err(_) => continue 'outer,
                }
                continue;
            };
            let Some(request) = pending.remove(index) else {
                continue;
            };
            if let Some(reply) = self.answer(&request, &subscription, &mut quotas, Instant::now()) {
                if !send_line(&out, reply.canonical()) {
                    break;
                }
            }
        }
        alive.store(false, Ordering::Relaxed);
    }
}

fn send_line(out: &Mutex<TcpStream>, mut line: String) -> bool {
    line.push('\n');
    out.lock().unwrap().write_all(line.as_bytes()).is_ok()
}

fn custody_event(tx: &[u8], account: AccountId, change: mine_kernel::custody::Change) -> Json {
    use mine_kernel::custody::Change;
    let (kind, proposal) = match change {
        Change::Created => ("created", None),
        Change::Proposed(id) => ("proposed", Some(id)),
        Change::Approved(id) => ("approved", Some(id)),
        Change::ApprovalWithdrawn(id) => ("approval-withdrawn", Some(id)),
        Change::Vetoed(id) => ("cancel-vote", Some(id)),
        Change::Canceled(id) => ("canceled", Some(id)),
        Change::Rotated(id) => ("rotated", Some(id)),
        Change::Sent(id, ..) => ("sent", Some(id)),
        Change::Staked(id, ..) => ("staked", Some(id)),
        Change::Unstaked(id, ..) => ("unstaked", Some(id)),
        Change::FeesClaimed(id, ..) => ("fees-claimed", Some(id)),
    };
    let mut fields = vec![
        ("kind", Json::from(kind)),
        ("account", Json::from(hex(&account.0))),
        ("tx", Json::from(hex(tx))),
    ];
    if let Some(id) = proposal {
        fields.extend([
            ("slot", num(id.slot as u8)),
            ("nonce", Json::from(id.nonce.to_string())),
            ("proposal", Json::from(hex(&id.digest))),
        ]);
    }
    if let Change::Sent(_, to, amount) = change {
        fields.extend([
            ("to", Json::from(hex(&to.0))),
            ("amount", Json::from(amount.to_string())),
        ]);
    }
    Json::obj(fields)
}

/// The message a subscriber is sent for a finalized block.
pub fn block_message(p: &Published, sub: &Subscription) -> Json {
    let bytes = p.block.encode();
    let txs = p.outcome.receipts.iter().map(|r| {
        Json::arr([
            Json::from(hex(r.id.as_ref())),
            Json::Bool(r.ok),
            Json::from(r.why.as_str()),
        ])
    });
    let mut events = Vec::new();
    let mut handoff = None;
    let mut custody = Vec::new();
    let mut admin = Vec::new();
    for note in &p.outcome.notes {
        match note {
            Note::Table(event) => {
                let table = event.table();
                if table.is_none() || sub.table.is_none() || table == sub.table {
                    events.push(Json::arr([
                        table.map(num).unwrap_or(Json::Int(-1)),
                        event.to_json(),
                    ]));
                }
            }
            Note::Custody {
                tx,
                account,
                change,
            } => {
                custody.push(custody_event(tx.as_ref(), *account, *change));
            }
            Note::Kernel(mine_kernel::Effect::CustodyRelease {
                epoch,
                account,
                amount,
            }) => {
                custody.push(Json::obj([
                    ("kind", Json::from("released")),
                    ("account", Json::from(hex(&account.0))),
                    ("epoch", Json::from(epoch.to_string())),
                    ("amount", Json::from(amount.to_string())),
                ]));
            }
            Note::Admin { id, event } => {
                use mine_node::admin::Event;
                let kind = match event {
                    Event::Proposed => "proposed",
                    Event::Queued => "queued",
                    Event::EmergencyQueued => "emergencyQueued",
                    Event::EmergencyPaused => "emergencyPaused",
                    Event::KeysRotated => "keysRotated",
                    Event::Executed => "executed",
                    Event::Cancelled => "cancelled",
                    Event::Expired => "expired",
                    Event::Refused => "refused",
                };
                admin.push(Json::obj([
                    ("id", Json::from(hex(id))),
                    ("kind", Json::from(kind)),
                ]));
            }
            Note::Registry(RegEvent::HandoffStored { .. }) => {
                handoff = p
                    .chain
                    .registry
                    .term()
                    .handoff
                    .as_ref()
                    .map(|h| hex(&h.encode()));
            }
            _ => {}
        }
    }
    let mut pairs = vec![
        ("t", Json::from("block")),
        ("height", num(p.block.height)),
        ("term", num(p.block.term)),
        ("view", num(p.block.view)),
        ("digest", Json::from(hex(p.digest.as_ref()))),
        ("timestamp", num(p.block.timestamp)),
        ("clock", Json::Int(p.chain.tables.clock)),
        ("root", Json::from(hex(&p.block.state_root))),
        ("size", num(bytes.len())),
        ("txs", Json::Arr(txs.collect())),
        ("events", Json::Arr(events)),
    ];
    if !admin.is_empty() {
        pairs.push(("admin", Json::Arr(admin)));
    }
    if !custody.is_empty() {
        pairs.push(("custody", Json::Arr(custody)));
    }
    if let Some(certificate) = &p.certificate {
        pairs.push(("certificate", Json::from(hex(certificate))));
    }
    if let Some(handoff) = handoff {
        pairs.push(("handoff", Json::from(handoff)));
    }
    if sub.full {
        pairs.push(("block", Json::from(hex(&bytes))));
    }
    if sub.presence {
        pairs.push(("presence", Json::Arr(crate::casino::presence_events(p))));
    }
    if let Some(id) = sub.table {
        if let Some(table) = p.chain.tables.table(id) {
            pairs.push(("table", table.view(sub.seat, p.chain.tables.clock)));
        }
        if sub.proofs {
            // The table's whole state as the root commits to it, with its proof; when the table
            // is gone, the proof that it is.
            let key = table_key(id);
            let (leaf, proof) = p.chain.prove(&key);
            pairs.push(("leafKey", Json::from(hex(&key))));
            pairs.push((
                "leaf",
                leaf.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null),
            ));
            pairs.push(("proof", Json::from(hex(&proof.encode()))));
        }
    }
    if !sub.watch.is_empty() {
        let watched = sub.watch.iter().map(|key| {
            let (leaf, proof) = p.chain.prove(key);
            Json::obj([
                ("key", Json::from(hex(key))),
                (
                    "leaf",
                    leaf.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null),
                ),
                ("proof", Json::from(hex(&proof.encode()))),
            ])
        });
        pairs.push(("watched", Json::Arr(watched.collect())));
    }
    Json::obj(pairs)
}

/// The group key type, named here so that clients need not reach into the library for it.
pub type GroupKey =
    <MinSig as commonware_cryptography::bls12381::primitives::variant::Variant>::Public;

fn ve_staking_json(s: &mine_kernel::State, who: Option<AccountId>) -> Json {
    let mut pools = Vec::new();
    for token in mine_kernel::StakeToken::ALL {
        let vp = s.ve_pools.get(&token).copied().unwrap_or_default();
        let mut live_weight: u128 = 0;
        let mut eligible_weight: u128 = 0;
        let mut holders: u64 = 0;
        for ((t, _), lock) in &s.ve_locks {
            if *t == token && lock.amount > 0 {
                holders += 1;
                let w = mine_kernel::staking::ve_weight_at(lock, s.time_ms, s.params.max_months);
                live_weight = live_weight.saturating_add(w);
                if lock.eligible_epoch <= s.epoch {
                    eligible_weight = eligible_weight.saturating_add(w);
                }
            }
        }
        pools.push(Json::obj([
            ("token", Json::from(token.as_str())),
            ("totalLocked", Json::from(vp.total_locked.to_string())),
            ("pendingFees", Json::from(vp.pending_fees.to_string())),
            ("settledFees", Json::from(vp.settled_fees.to_string())),
            ("claimedFees", Json::from(vp.claimed_fees.to_string())),
            ("lastSettledEpoch", num(vp.last_settled_epoch)),
            (
                "lastTotalWeight",
                Json::from(vp.last_total_weight.to_string()),
            ),
            ("liveTotalWeight", Json::from(live_weight.to_string())),
            (
                "eligibleTotalWeight",
                Json::from(eligible_weight.to_string()),
            ),
            ("holders", num(holders)),
        ]));
    }
    let locks = who.map(|id| {
        Json::Arr(
            mine_kernel::StakeToken::ALL
                .iter()
                .filter_map(|&token| {
                    let lock = s.ve_locks.get(&(token, id))?;
                    let weight =
                        mine_kernel::staking::ve_weight_at(lock, s.time_ms, s.params.max_months);
                    let claimable = mine_kernel::staking::pending_claimable(s, token, id);
                    Some(Json::obj([
                        ("token", Json::from(token.as_str())),
                        ("amount", Json::from(lock.amount.to_string())),
                        ("unlockMs", num(lock.unlock_ms)),
                        ("autoExtend", Json::Bool(lock.auto_extend)),
                        ("eligibleEpoch", num(lock.eligible_epoch)),
                        ("claimableMine", Json::from(claimable.to_string())),
                        ("weight", Json::from(weight.to_string())),
                    ]))
                })
                .collect(),
        )
    });
    let mut pairs = vec![
        ("t", Json::from("veStaking")),
        ("height", num(s.height)),
        ("epoch", num(s.epoch)),
        ("timeMs", num(s.time_ms)),
        ("maxMonths", Json::from(u32::from(s.params.max_months))),
        ("monthDays", num(s.params.month_days)),
        ("pools", Json::Arr(pools)),
    ];
    if let Some(account_locks) = locks {
        pairs.push(("locks", account_locks));
    }
    Json::obj(pairs)
}
