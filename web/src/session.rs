//! One account's session with a chain it reaches through a gateway it does not trust.
//!
//! The session holds the account's key and a light client. It signs what the account sends, and
//! it turns every message a gateway streams into what is proven and what is only said:
//!
//! - a block is taken only with its finality certificate under the key the handoffs give its
//!   height, or as the parent of such a block ([`Light`]);
//! - the account's balance and nonce are read from the account's own leaf, whose key is computed
//!   here, proven under the block's certified root;
//! - the table's round, stage, seats, scores and penalties are read from the table's leaf, whose
//!   key is computed here from the table's number, proven the same way;
//! - whether the chain took a transaction of this account is decided from that state, not from
//!   the gateway's receipt, wherever the state can show it (see [`Verdict`]);
//! - the seat's secret opens **only the round the proven leaf says is open**, one round at a
//!   time, never past the game's count ([`Gate`]). A link opens every link before it, so a seat
//!   that opened the round a gateway named could be made to give away rounds not yet played;
//! - when the table is proven gone, what the seat is owed is worked out from the last proven
//!   leaf by the table layer's own arithmetic, and set beside the proven change in the balance.
//!
//! What a gateway can still do is withhold: not tell the seat it was seated, drop its
//! transactions, stop the stream. That costs the seat a missed opening or a heat, never a wrong
//! balance, and a second gateway ends it.
//!
//! Nothing here reads a clock or draws a random number. The key's 32 bytes come from the device.
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::Action;
use mine_core::{hex, keccak256, parse_hex, payouts, Hash, Json};
use mine_gateway::{
    agent::{proven_leaf, receipt},
    light::{Anchor, Light, LightError, Seen},
};
use mine_kernel::{rules::rake_of, AccountId, Asset, GameId, Lobby, TxBody};
use mine_node::{
    exec::{account_key, keys_key},
    kcodec,
    types::{dec, key_of, Block, Call, Key, Tx, TX_NAMESPACE},
};
use mine_table::{
    chain_root, entropy::MAX_LINKS, link_at, seal_and_reveal, settle_places, Commit, PlayCall,
    MAX_SEALED,
};
use std::collections::BTreeMap;

pub mod art;
pub mod island;
pub mod mining;

/// The namespace a seat's secret is derived under: the key signs the heat's number, and the
/// signature with the address is hashed. The agent in `mine-gateway` derives its secret the same
/// way, so a key and a heat's number give one secret on every device.
pub const SECRET_NAMESPACE: &[u8] = b"DRAUPNIR_SEAT_SECRET";

/// The namespace a seal's salt is derived under: the key signs the table's number and the
/// engine's phase index, and the signature with the address is hashed. So the salt of a phase is
/// the same after a reload, and nobody without the key can make it or test a guess against a seal.
pub const SEAL_NAMESPACE: &[u8] = b"DRAUPNIR_SEAL_SALT";

/// A browser transaction may land for at most this many blocks after the verified top: what an
/// owner signs (an authorisation, a revocation, a transfer, a stake) and a miner's claims.
pub const TX_LIFE_BLOCKS: u64 = 100;

/// What the key that signs play signs may land for at most this many blocks after the verified
/// top: a bet, an act, a buy-in, a trade, a tip. A play transaction that never lands holds the
/// table until its last height is proven passed, so its life is short (6 to 12 s at 0.2 to 0.4 s
/// a block). The chain takes any last height at or above the block's (`Tx::live_at`): this is
/// the session's choice, not a rule of the chain.
pub const PLAY_LIFE_BLOCKS: u64 = 30;

/// What this account has sealed in one sealed phase, until the phase is revealed or lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealing {
    /// The table.
    pub table: u64,
    /// The engine's phase index the seal is for.
    pub phase: u64,
    /// Every action sealed so far in the phase, in order: the last seal covers them all.
    pub actions: Vec<Action>,
    /// Every list this device sealed in the phase, the last one last. The chain may have taken an
    /// earlier seal than the last (a tap whose seal missed the close): the reveal is of the list
    /// whose hash the proven leaf holds.
    earlier: Vec<Vec<Action>>,
    /// The height of each reveal sent, at most two.
    reveals: Vec<u64>,
    /// Whether a proven leaf has shown this seat's seal taken.
    held: bool,
    /// Whether the phase was seen revealed (true) or withheld (false), once known.
    outcome: Option<bool>,
}

impl Sealing {
    /// What a device keeps to reveal after a reload: the table, the phase and the actions. The
    /// salt is made again from the key.
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("table", Json::from(self.table.to_string())),
            ("phase", Json::Int(self.phase as i64)),
            (
                "actions",
                Json::Arr(self.actions.iter().map(Action::to_json).collect()),
            ),
        ])
    }

    /// `to_json` read back.
    pub fn from_json(j: &Json) -> Option<Sealing> {
        Some(Sealing {
            table: text(j, "table").parse().ok()?,
            phase: u64::try_from(j.get("phase")?.as_int()?).ok()?,
            actions: j
                .get("actions")?
                .as_arr()?
                .iter()
                .map(|a| Action::from_json(a).ok())
                .collect::<Option<Vec<_>>>()?,
            earlier: Vec::new(),
            reveals: Vec::new(),
            held: false,
            outcome: None,
        })
    }
}

/// The most blocks kept while they wait for a descendant's certificate.
const MAX_HELD: usize = 256;

/// The key of a held buy-in's leaf: `kh`, the lobby's tier and room, the account. The node's own
/// function is private to it; `the_hold_leafs_key_is_the_chains` holds this one to the chain.
pub fn hold_key(lobby: &Lobby, account: &Key) -> Vec<u8> {
    let mut k = b"kh".to_vec();
    k.push(lobby.tier);
    k.extend_from_slice(&lobby.room.to_be_bytes());
    k.extend_from_slice(account);
    k
}

/// The key of the table layer's counters: its clock, and how many tables it has seated, settled
/// and released buy-ins from (`mine_table::Tables::leaf`, under the node's `T`).
pub const TABLE_COUNTERS: &[u8] = b"Tg";

/// How many tables the table layer has seated, from its counters' leaf: the fifth of its
/// counts, after the clock and the last block's time.
fn seated_count(leaf: &[u8]) -> Option<u64> {
    Some(u64::from_be_bytes(leaf.get(48..56)?.try_into().ok()?))
}

/// Which round a seat opens next. It moves only on what a proven leaf says, one round at a
/// time: the first round seen is where it starts, and it never opens more times than the game
/// has openings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    next: Option<u32>,
    first: u32,
    openings: u32,
}

impl Default for Gate {
    fn default() -> Gate {
        Gate {
            next: None,
            first: 0,
            openings: MAX_LINKS,
        }
    }
}

impl Gate {
    /// The heat opens at most `openings` times.
    pub fn limit(&mut self, openings: u32) {
        self.openings = self.openings.min(openings);
    }

    /// The proven leaf says the table is in round `current`. The first round seen is where the
    /// seat starts; after that it follows the table one round at a time.
    pub fn observe(&mut self, current: u32) {
        match self.next {
            None => {
                self.next = Some(current);
                self.first = current;
            }
            Some(next) if current == next + 1 => self.next = Some(current),
            Some(_) => {}
        }
    }

    /// Whether to open `round` now, the proven table being in round `current` with that round's
    /// window open. True once for a round.
    pub fn take(&mut self, round: u32, current: u32) -> bool {
        let expected = self.next == Some(round) && round == current;
        if !expected || round - self.first >= self.openings {
            return false;
        }
        self.next = Some(round + 1);
        true
    }
}

/// What a session was refused, or refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The anchor's bytes are not an anchor.
    BadAnchor,
    /// The key's bytes are not a key.
    BadKey,
    /// The message is not shaped as a gateway's message of that kind.
    BadMessage(&'static str),
    /// The light client refused it.
    Light(LightError),
    /// The session is not at a table, or the table's leaf has not been proven yet.
    NotSeated,
    /// The action is not JSON an engine would read.
    BadAction,
    /// The chain has no such tier.
    NoSuchTier,
    /// The game seals some of its phases, and no proven leaf of the latest final block shows the
    /// phase in play taking actions: the move is not sent, in the clear or at all.
    NotOpen,
    /// The game would refuse the action when the seals open, for this reason: it is not sealed,
    /// and what the seat had sealed stands.
    Refused(String),
}

impl Error {
    /// The error as a short text for a page.
    pub fn text(&self) -> String {
        match self {
            Error::BadAnchor => "the anchor is not one".into(),
            Error::BadKey => "the key is not one".into(),
            Error::BadMessage(what) => format!("the gateway's {what} is not shaped as one"),
            Error::Light(e) => format!("the light client refused it: {e:?}"),
            Error::NotSeated => "no proven seat at a table".into(),
            Error::BadAction => "the action is not well formed".into(),
            Error::NoSuchTier => "the chain has no such tier".into(),
            Error::NotOpen => "not taking actions now".into(),
            Error::Refused(why) => why.clone(),
        }
    }
}

/// A signed transaction, ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// Its id: the hash of its bytes.
    pub id: String,
    /// What it is: `enter`, `act`, `open`, `leave`, `transfer`, `swap`, `stake` or `unstake`.
    pub kind: &'static str,
    /// An action's sequence number, or an opening's round.
    pub number: u64,
    /// The last height at which the transaction may land.
    pub until: Option<u64>,
    /// For an action sent as a seal: the engine's phase index it is sealed in.
    pub sealed: Option<u64>,
}

#[derive(Clone, Copy)]
struct TxValidity {
    nonce: u64,
    until: Option<u64>,
}

impl Signed {
    /// As JSON for the page.
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("tx", Json::from(hex(&self.bytes))),
            ("id", Json::from(self.id.as_str())),
            ("kind", Json::from(self.kind)),
            ("number", Json::Int(self.number as i64)),
            (
                "until",
                self.until.map_or(Json::Null, |h| Json::Int(h as i64)),
            ),
            (
                "sealed",
                self.sealed.map_or(Json::Null, |p| Json::Int(p as i64)),
            ),
        ])
    }
}

/// How a transaction of this account fared in a finalized block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// The transaction's id, computed from the certified block's own bytes.
    pub id: String,
    /// What it is.
    pub kind: &'static str,
    /// Whether the chain took it. None when neither the state nor a receipt says.
    pub ok: Option<bool>,
    /// The refusal's code, as the gateway's receipt gives it.
    pub why: String,
    /// Whether `ok` was decided from proven state. False: it is the gateway's receipt, or
    /// unknown. The transaction being in the block is proven either way.
    pub proven: bool,
}

impl Verdict {
    fn to_json(&self) -> Json {
        Json::obj([
            ("id", Json::from(self.id.as_str())),
            ("kind", Json::from(self.kind)),
            ("ok", self.ok.map(Json::Bool).unwrap_or(Json::Null)),
            ("why", Json::from(self.why.as_str())),
            ("proven", Json::Bool(self.proven)),
        ])
    }
}

/// The first fields of an account's leaf, as proven.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct AccountHead {
    /// Whether the account exists.
    pub exists: bool,
    /// Its next nonce.
    pub nonce: u64,
    /// Its MINE.
    pub mine: u128,
    /// Its bound MINE.
    pub bound: u128,
    /// The part of `bound` that is a grant's: it buys a seat at the lowest tier and nothing else.
    /// Today all of `bound`: mined MINE is ordinary MINE (decision 150).
    pub grant: u128,
    /// Of `mine`, what landed from mining shares whose hour is not final: a failed check takes
    /// it back.
    pub unchecked: u128,
    /// What of `mine` the account can spend now, anywhere ordinary MINE is spent: all of it but
    /// the unchecked part past what it may have in play (decision 75).
    pub spendable: u128,
    /// Its Embers.
    pub embers: u128,
    /// Its rake credits.
    pub credits: u128,
    /// The mined MINE its checks have passed. Zero: it has never passed one, and its first
    /// minute may be proven at once (decision 138).
    pub checked: u128,
    /// All the house seats have won from it, and all it has won from them, at public tables:
    /// its line against the house (`docs/build/SOCIAL.md`, 2.1), as `(lost, won)`. None where the
    /// whole leaf does not read: then nothing is said, rather than a proven zero.
    pub pool: Option<(u128, u128)>,
}

impl AccountHead {
    fn to_json(self, height: u64) -> Json {
        let mut out = Json::obj([
            ("height", Json::Int(height as i64)),
            ("exists", Json::Bool(self.exists)),
            ("nonce", Json::Int(self.nonce as i64)),
            ("mine", Json::from(self.mine.to_string())),
            ("bound", Json::from(self.bound.to_string())),
            ("grant", Json::from(self.grant.to_string())),
            ("unchecked", Json::from(self.unchecked.to_string())),
            ("spendable", Json::from(self.spendable.to_string())),
            ("embers", Json::from(self.embers.to_string())),
            ("credits", Json::from(self.credits.to_string())),
            ("checked", Json::from(self.checked.to_string())),
        ]);
        if let (Json::Obj(fields), Some((lost, won))) = (&mut out, self.pool) {
            fields.insert("lostToPool".into(), Json::from(lost.to_string()));
            fields.insert("wonFromPool".into(), Json::from(won.to_string()));
        }
        out
    }
}

/// The rake's three parts, from the description the light client checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rake {
    burn: u32,
    places: u32,
    stakers: u32,
}

/// A buy-in this session sent and has not yet seen seated or released.
#[derive(Clone, Copy, Debug)]
struct Entering {
    lobby: Lobby,
    secret: Hash,
    /// The nonce the buy-in was signed with: the heat's number, so a refused transaction can
    /// be told from a newer buy-in's.
    nonce: u64,
    /// The last height it may land at, if its signer set one.
    until: Option<u64>,
    /// The last block that proved the buy-in held, and the table layer's count of tables
    /// seated so far as that block proved it.
    held_at: Option<(u64, u64)>,
}

/// The table this session follows.
#[derive(Clone, Debug)]
struct Following {
    id: u64,
    /// The seat's secret, once a buy-in or a resume gave one.
    secret: Option<Hash>,
    gate: Gate,
    /// The seat this account holds, by the last proven leaf.
    seat: Option<usize>,
    /// The last proven leaf, its height, and its running hash of actions.
    leaf: Option<(u64, Json)>,
    /// Links this session has sent, by round.
    opened: BTreeMap<u32, Hash>,
    /// Whether the settlement has been reported.
    settled: bool,
}

/// What a session makes of one finalized block.
#[derive(Clone, Debug, Default)]
pub struct Checked {
    /// The block's height, from its own certified bytes.
    pub height: u64,
    /// Its time.
    pub timestamp: u64,
    /// This account's transactions in it, with how each fared.
    pub mine: Vec<Verdict>,
    /// The account as proven under this block's root, if the message proved it.
    pub account: Option<AccountHead>,
    /// The followed table as proven under this block's root. `Some(None)`: proven absent.
    pub table: Option<Option<Json>>,
    /// The seat this account holds at it.
    pub seat: Option<usize>,
    /// The gateway's view for the seat, passed on only if it agrees with the proven leaf.
    pub view: Option<Json>,
    /// Why the gateway's view was not passed on.
    pub view_refused: Option<String>,
    /// The table layer's events as the gateway told them. Not proven: they drive what is shown
    /// between proven states, never what is believed about money or rounds.
    pub events: Vec<Json>,
    /// The sequence number of this seat's last action the table has counted, from the leaf.
    pub last_seq: Option<u64>,
    /// A buy-in that waited for a seat was released: its hold is proven gone in a block in
    /// which no table was seated. Never set on a gateway's word or on a balance that rose.
    pub released: bool,
    /// The heat's end, when the table is proven gone.
    pub settled: Option<Json>,
    /// Transactions the session wants sent now: the opening of the round the leaf proves open,
    /// and the reveal of what this seat sealed when the leaf proves the reveal window open.
    pub submit: Vec<Signed>,
    /// What became of this seat's seal, once the leaf proves it: `(phase, true)` revealed in
    /// time, `(phase, false)` withheld (the window closed with no reveal from this seat).
    pub sealed: Option<(u64, bool)>,
    /// What in the message did not hold: a proof that failed, receipts that do not match the
    /// block. Empty when all of it did.
    pub faults: Vec<String>,
    /// The market and the account's stake as proven under this block's root, when the message
    /// proved them (`island`).
    pub island: Option<Json>,
    /// The account's owners and session keys as proven under this block's root, when the
    /// session watches its ring and the message proved it ([`ring_json`]).
    pub ring: Option<Json>,
}

impl Checked {
    /// As JSON for the page.
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("height", Json::Int(self.height as i64)),
            ("timestamp", Json::Int(self.timestamp as i64)),
            (
                "mine",
                Json::Arr(self.mine.iter().map(Verdict::to_json).collect()),
            ),
            (
                "account",
                self.account
                    .map(|a| a.to_json(self.height))
                    .unwrap_or(Json::Null),
            ),
            (
                "table",
                match &self.table {
                    None => Json::Null,
                    Some(None) => Json::obj([("present", Json::Bool(false))]),
                    Some(Some(leaf)) => Json::obj([
                        ("present", Json::Bool(true)),
                        (
                            "summary",
                            leaf.get("summary").cloned().unwrap_or(Json::Null),
                        ),
                        (
                            "scores",
                            leaf_scores(leaf)
                                .map(|s| Json::arr(s.iter().copied()))
                                .unwrap_or(Json::Null),
                        ),
                    ]),
                },
            ),
            ("seat", self.seat.map(Json::from).unwrap_or(Json::Null)),
            (
                "lastSeq",
                self.last_seq
                    .map(|s| Json::Int(s as i64))
                    .unwrap_or(Json::Null),
            ),
            ("released", Json::Bool(self.released)),
            ("view", self.view.clone().unwrap_or(Json::Null)),
            (
                "viewRefused",
                self.view_refused
                    .as_deref()
                    .map(Json::from)
                    .unwrap_or(Json::Null),
            ),
            ("events", Json::Arr(self.events.clone())),
            ("settled", self.settled.clone().unwrap_or(Json::Null)),
            (
                "submit",
                Json::Arr(self.submit.iter().map(Signed::to_json).collect()),
            ),
            (
                "sealed",
                self.sealed.map_or(Json::Null, |(phase, revealed)| {
                    Json::obj([
                        ("phase", Json::Int(phase as i64)),
                        ("revealed", Json::Bool(revealed)),
                    ])
                }),
            ),
            (
                "faults",
                Json::Arr(self.faults.iter().map(|f| Json::from(f.as_str())).collect()),
            ),
            ("island", self.island.clone().unwrap_or(Json::Null)),
            ("ring", self.ring.clone().unwrap_or(Json::Null)),
        ])
    }
}

/// What became of a block message.
#[derive(Clone, Debug)]
pub enum Taken {
    /// The block came with no certificate: it is kept until a descendant's arrives.
    Held,
    /// These blocks are final, oldest first.
    Final(Vec<Checked>),
}

/// What signs for the account: its key, or something outside the session that holds the key, such
/// as the Android app's native store (`docs/build/ANDROID.md`). Both sign the same bytes under the
/// same namespaces, so a session signs alike whichever it has.
pub enum Signer {
    /// The key itself, held in the session.
    Key(Box<ed25519::PrivateKey>),
    /// A function that signs `message` under `namespace` with the account's key and returns the
    /// 64-byte signature, or none if it refuses.
    External(SignFn),
}

/// What signs outside the session: the namespace and the message in, the signature or a refusal out.
pub type SignFn = Box<dyn Fn(&[u8], &[u8]) -> Option<[u8; 64]>>;

impl Signer {
    fn sign(&self, namespace: &[u8], message: &[u8]) -> [u8; 64] {
        match self {
            Signer::Key(key) => {
                let mut out = [0u8; 64];
                out.copy_from_slice(key.sign(namespace, message).as_ref());
                out
            }
            // A refusal signs nothing: a zero signature, which every gateway turns away.
            Signer::External(sign) => sign(namespace, message).unwrap_or([0u8; 64]),
        }
    }
}

/// One account's session.
pub struct Session {
    /// What signs play, mining and trades: the account's key, or a session key once
    /// [`Session::use_session_key`] has been called.
    key: Signer,
    /// The account's key, once a session key signs in its place. It signs what only the
    /// account's key may: a session key's authorisation and revocation, a transfer, a stake.
    owner: Option<Signer>,
    /// The session key's public half, if one signs.
    session: Option<Key>,
    /// Whether the session holds no key of the account: its one key is a session key.
    detached: bool,
    address: Key,
    light: Light,
    rake: Option<Rake>,
    tiers: Vec<u128>,
    entering: Option<Entering>,
    table: Option<Following>,
    /// The account as last proven, with the height.
    account: Option<(u64, AccountHead)>,
    /// The newest height a checked block was made for: a certificate for an older one was
    /// already reported, or can only be a replay of one.
    reported: u64,
    held: BTreeMap<String, (Block, Json)>,
    seq: u64,
    /// What this seat has sealed in the sealed phase in play.
    sealing: Option<Sealing>,
    /// Proofs of a leaf that held.
    pub proofs: u64,
    /// Proofs that did not hold, and blocks or certificates that did not verify.
    pub bad: u64,
    /// The market and the stake (`island`).
    island: island::Island,
    /// The chain's genesis time, the house's limits, the hour's and the day's length, from the
    /// rules this session checked: the only clock origin, limits and clock units a casino figure
    /// shown as proven is worked out with.
    pub casino_rules: Option<(u64, mine_kernel::HouseParams, u64, u64)>,
    /// What one tap of a passkey may grant a session key a day, in lowest buy-ins: its spend and
    /// its tips (`promptLimitBuyIns`, `promptTipsBuyIns`), from the rules this session checked.
    pub prompt_buy_ins: Option<(u128, u128)>,
    /// Whether every block's message is to prove the account's ring ([`Session::watch_ring`]).
    ring_watched: bool,
    /// Latest cryptographically proven active kernel `rules_version` (from `kg`).
    pub rules_version: u32,
    /// Height at which `rules_version` was last proven.
    rules_version_height: u64,
}

impl Session {
    /// Records a cryptographically proven `rules_version` from the globals leaf (`kg`) at `height`.
    pub fn note_rules_version(&mut self, height: u64, version: u32) {
        if version >= mine_kernel::state::INITIAL_RULES_VERSION
            && height >= self.rules_version_height
        {
            self.rules_version = version;
            self.rules_version_height = height;
        }
    }
}

/// An account's ring, from its leaf as proven (`None`: proven absent), as JSON: `exists`,
/// `keys` (each session key with its terms, nonce and what it has spent today) and `owners`
/// (as a gateway's `account` answer gives them). `None` if the leaf is not a ring.
pub fn ring_json(leaf: Option<&[u8]>) -> Option<Json> {
    let ring = match leaf {
        None => None,
        Some(bytes) => Some(kcodec::read_keys(bytes)?),
    };
    let keys = ring.iter().flat_map(|ring| &ring.keys).map(|k| {
        Json::obj([
            ("key", Json::from(hex(&k.key.0))),
            ("scope", Json::Int(i64::from(k.scope))),
            ("limit", Json::from(k.limit.to_string())),
            ("tips", Json::from(k.tips.to_string())),
            ("expires", Json::Int(k.expires as i64)),
            ("nonce", Json::Int(k.nonce as i64)),
            ("spent", Json::from(k.spent.to_string())),
            ("tipped", Json::from(k.tipped.to_string())),
        ])
    });
    Some(Json::obj([
        ("exists", Json::Bool(ring.is_some())),
        ("keys", Json::Arr(keys.collect())),
        ("owners", mine_node::wallet::owners_json(ring.as_ref())),
    ]))
}

/// The genesis time, the house's limits, the A2 hour's length (`house.hourMs`, falling back to
/// `epochMs`) and the day's length (`epochMs x dayEpochs`) from a checked description's parameters.
fn casino_rules(params: &Json) -> Option<(u64, mine_kernel::HouseParams, u64, u64)> {
    let num = |j: &Json, k: &str| -> Option<u128> {
        let v = j.get(k)?;
        v.as_str()
            .and_then(|t| t.parse().ok())
            .or_else(|| v.as_int().and_then(|i| u128::try_from(i).ok()))
    };
    let genesis_ms = u64::try_from(num(params, "genesisMs")?).ok()?;
    let h = params.get("house")?;
    let bps = |k: &str| num(h, k).and_then(|v| u32::try_from(v).ok());
    let mut p = mine_kernel::HouseParams::settled();
    p.allocation = num(h, "allocation")?;
    if let Some(lp) = num(h, "lpTarget") {
        p.lp_target = lp;
    }
    p.tier2_from = num(h, "tier2From")?;
    p.tier3_from = num(h, "tier3From")?;
    p.floor = num(h, "floor")?;
    p.k_min = num(h, "kMin")?;
    p.book_bps = bps("bookBps")?;
    p.long_book_bps = bps("longBookBps")?;
    p.casino_hour_bps = bps("casinoHourBps")?;
    p.table_hour_bps = bps("tableHourBps")?;
    p.table_open_bps = bps("tableOpenBps")?;
    p.open_bps = bps("openBps")?;
    p.min_stake = num(h, "minStake")?;
    let epoch_ms = u64::try_from(num(params, "epochMs")?).ok()?;
    p.hour_ms = num(h, "hourMs")
        .and_then(|v| u64::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(epoch_ms);
    let day_epochs = u64::try_from(num(params, "dayEpochs")?).ok()?;
    let day_ms = epoch_ms.checked_mul(day_epochs).filter(|d| *d > 0)?;
    Some((genesis_ms, p, p.hour_ms, day_ms))
}

fn text<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or("")
}

fn int(json: &Json, key: &str) -> i64 {
    json.get(key).and_then(Json::as_int).unwrap_or(0)
}

fn ints(json: Option<&Json>) -> Option<Vec<i64>> {
    json?.as_arr()?.iter().map(Json::as_int).collect()
}

/// The engine's scores, from a table's proven leaf, for a game whose state names them.
fn leaf_scores(leaf: &Json) -> Option<Vec<i64>> {
    ints(leaf.get("heat")?.get("state")?.get("scores"))
}

fn leaf_seats(leaf: &Json) -> Vec<Key> {
    leaf.get("summary")
        .and_then(|s| s.get("seats"))
        .and_then(Json::as_arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|k| k.as_str().and_then(parse_hex)?.try_into().ok())
        .collect()
}

/// Whether an action's canonical JSON is a reveal of a seal.
fn is_reveal(action: &str) -> bool {
    Json::parse(action)
        .ok()
        .is_some_and(|j| j.get("type").and_then(Json::as_str) == Some("reveal"))
}

fn leaf_root(leaf: &Json) -> Option<Hash> {
    parse_hex(text(leaf, "actionsRoot"))?.try_into().ok()
}

/// Whether the gateway's view for `seat` agrees with the table's proven leaf, in everything the
/// leaf holds. The view is the engine's projection of the heat's state for one seat; the leaf
/// commits to the whole state. For roulette every part of the view that changes during a heat is
/// in the leaf, so a view that passes shows the proven hands, felt, pockets and result.
pub fn check_view(leaf: &Json, view: &Json, seat: Option<usize>) -> Result<(), String> {
    let summary = leaf.get("summary").ok_or("the leaf has no summary")?;
    let seats = leaf_seats(leaf);
    if text(view, "heat") != text(summary, "table") {
        return Err("the view is of another table".into());
    }
    let me = view.get("me").and_then(Json::as_int).map(|s| s as usize);
    if me != seat {
        return Err("the view is for another seat".into());
    }
    let shown = view.get("seats").and_then(Json::as_arr).unwrap_or(&[]);
    if shown.len() != seats.len() {
        return Err("the view seats another number".into());
    }
    let scores = leaf_scores(leaf);
    for (index, s) in shown.iter().enumerate() {
        if text(s, "name") != hex(&seats[index][..6]) {
            return Err(format!("seat {index} is shown as someone else"));
        }
        if let Some(scores) = &scores {
            if s.get("score").and_then(Json::as_int) != scores.get(index).copied() {
                return Err(format!("seat {index} is shown another score"));
            }
        }
    }
    // Everything else in the view is a function of the proven heat and the clock: the game's
    // own check runs its view on the proven state and compares (mine_table::games::check_view).
    let id = summary.get("game").and_then(Json::as_int).unwrap_or(-1);
    let game = u32::try_from(id)
        .ok()
        .and_then(|id| mine_table::games::game(mine_table::GameId(id)))
        .ok_or("the leaf's game is not in this build")?;
    let heat = leaf.get("heat").ok_or("the leaf holds no heat")?;
    (game.check_view)(heat, view, seat)?;
    Ok(())
}

/// The public half of an ed25519 key's 32 bytes: the address of the account it is, or the name
/// a session key is authorised by.
pub fn public_of(secret: &[u8]) -> Option<Key> {
    let key = (secret.len() == 32)
        .then(|| dec::<ed25519::PrivateKey>(secret))
        .flatten()?;
    Some(key_of(&key.public_key()))
}

impl Session {
    /// A session for the account whose key is `key`, on the chain `anchor` names.
    pub fn new(anchor: &[u8], key: &[u8]) -> Result<Session, Error> {
        let anchor = Anchor::decode(anchor).ok_or(Error::BadAnchor)?;
        let key = (key.len() == 32)
            .then(|| dec::<ed25519::PrivateKey>(key))
            .flatten()
            .ok_or(Error::BadKey)?;
        Ok(Session::with_signer(
            &anchor,
            key_of(&key.public_key()),
            Signer::Key(Box::new(key)),
        ))
    }

    /// A session for the account `address`, whose signatures `signer` makes. The key never
    /// enters the session.
    pub fn external(anchor: &[u8], address: Key, signer: Signer) -> Result<Session, Error> {
        let anchor = Anchor::decode(anchor).ok_or(Error::BadAnchor)?;
        Ok(Session::with_signer(&anchor, address, signer))
    }

    fn with_signer(anchor: &Anchor, address: Key, key: Signer) -> Session {
        Session {
            address,
            key,
            owner: None,
            session: None,
            detached: false,
            light: Light::from_anchor(anchor),
            rake: None,
            tiers: Vec::new(),
            entering: None,
            table: None,
            account: None,
            reported: 0,
            held: BTreeMap::new(),
            seq: 0,
            sealing: None,
            proofs: 0,
            bad: 0,
            island: island::Island::default(),
            casino_rules: None,
            prompt_buy_ins: None,
            ring_watched: false,
            rules_version: mine_kernel::state::INITIAL_RULES_VERSION,
            rules_version_height: 0,
        }
    }

    /// A session for the account `address`, which this device holds no key of: an account
    /// named by a passkey, or one this device is an added owner of. `session_key` signs play,
    /// mining and trades from the start, as a session key, and the chain refuses it until an
    /// owner has authorised it. What only an owner may sign is signed outside the session, by
    /// a prompt or by a key the page is handed ([`Session::owner_tx`]).
    pub fn for_account(anchor: &[u8], address: Key, session_key: &[u8]) -> Result<Session, Error> {
        let anchor = Anchor::decode(anchor).ok_or(Error::BadAnchor)?;
        let key = (session_key.len() == 32)
            .then(|| dec::<ed25519::PrivateKey>(session_key))
            .flatten()
            .ok_or(Error::BadKey)?;
        let public = key_of(&key.public_key());
        if public == address {
            return Err(Error::BadKey);
        }
        let mut session = Session::with_signer(&anchor, address, Signer::Key(Box::new(key)));
        session.session = Some(public);
        session.detached = true;
        Ok(session)
    }

    /// The bytes an owner signs to send `call` for this account at the account's `nonce`, and
    /// the WebAuthn challenge a passkey signs for them.
    pub fn owner_message(
        &self,
        nonce: u64,
        call: &Call,
        until: Option<u64>,
    ) -> (Vec<u8>, [u8; 32]) {
        let chain = self.light.chain_id();
        let bytes = Tx::owner_bytes_until(&chain, &self.address, nonce, until, call);
        let challenge = mine_node::wallet::challenge(&bytes);
        (bytes, challenge)
    }

    /// A transaction for this account carrying an owner's proof and its signature, made
    /// outside the session.
    pub fn owner_tx(
        &self,
        nonce: u64,
        call: Call,
        proof: mine_node::wallet::Proof,
        signature: Vec<u8>,
        kind: &'static str,
        until: Option<u64>,
    ) -> Signed {
        let tx = Tx {
            signer: self.address,
            session: None,
            owner: Some(proof),
            nonce,
            until,
            call,
            signature,
        };
        Signed {
            bytes: tx.encode(),
            id: hex(tx.id().as_ref()),
            kind,
            number: nonce,
            until,
            sealed: None,
        }
    }

    /// A transaction for this account signed by a plain key that is one of its owners, under
    /// the owner's namespace: a secret phrase's key, an exported key.
    pub fn owner_tx_by_key(
        &self,
        nonce: u64,
        call: Call,
        secret: &[u8],
        kind: &'static str,
        until: Option<u64>,
    ) -> Result<Signed, Error> {
        let key = (secret.len() == 32)
            .then(|| dec::<ed25519::PrivateKey>(secret))
            .flatten()
            .ok_or(Error::BadKey)?;
        let chain = self.light.chain_id();
        let signature = key.sign(
            mine_node::wallet::OWNER_NAMESPACE,
            &Tx::owner_bytes_until(&chain, &self.address, nonce, until, &call),
        );
        let tx = Tx {
            signer: self.address,
            session: None,
            owner: Some(mine_node::wallet::Proof::Key {
                pk: key_of(&key.public_key()),
            }),
            nonce,
            until,
            call,
            signature: signature.as_ref().to_vec(),
        };
        Ok(Signed {
            bytes: tx.encode(),
            id: hex(tx.id().as_ref()),
            kind,
            number: nonce,
            until,
            sealed: None,
        })
    }

    /// Whether this device holds no key of the account ([`Session::for_account`]).
    pub fn detached(&self) -> bool {
        self.detached
    }

    /// A call signed by the account's own key, as its owner, in the ordinary form: what a
    /// session whose account is a key on this device, or behind the app's bridge, sends for
    /// anything only an owner may.
    pub fn sign_as_owner(
        &self,
        nonce: u64,
        call: Call,
        kind: &'static str,
        until: Option<u64>,
    ) -> Signed {
        let owner = self.owner.as_ref().unwrap_or(&self.key);
        self.sign_with_until(owner, None, TxValidity { nonce, until }, call, kind, nonce)
    }

    /// The account: the key's public half.
    pub fn address(&self) -> Key {
        self.address
    }

    /// The light client.
    pub fn light(&self) -> &Light {
        &self.light
    }

    /// The last height for an owner's transaction signed at the current verified top.
    pub fn valid_until(&self) -> Option<u64> {
        self.until_after(TX_LIFE_BLOCKS)
    }

    /// The last height for a play transaction signed at the current verified top.
    pub fn play_until(&self) -> Option<u64> {
        self.until_after(PLAY_LIFE_BLOCKS)
    }

    fn until_after(&self, life: u64) -> Option<u64> {
        self.light
            .height()
            .map(|height| height.saturating_add(life))
    }

    /// The account as last proven, with the height it was proven at.
    pub fn account(&self) -> Option<(u64, AccountHead)> {
        self.account
    }

    /// The table the session follows.
    pub fn table(&self) -> Option<u64> {
        self.table.as_ref().map(|t| t.id)
    }

    /// Have every block's message prove the account's ring too, so that what a session key
    /// may sign, and at which nonce, is known at the top without a read (`Checked::ring`).
    /// Resubscribe after changing it.
    pub fn watch_ring(&mut self, on: bool) {
        self.ring_watched = on;
    }

    /// The leaves a subscription should have proven with every block: the account's, its ring's
    /// if watched, and the hold of a buy-in that is waiting for a seat.
    pub fn watch(&self) -> Vec<Vec<u8>> {
        let mut keys = vec![account_key(&self.address)];
        if self.ring_watched {
            keys.push(keys_key(&self.address));
        }
        if let Some(e) = &self.entering {
            keys.push(hold_key(&e.lobby, &self.address));
            keys.push(TABLE_COUNTERS.to_vec());
        }
        keys.extend(self.island_keys());
        keys
    }

    /// Check a gateway's description of the chain against the anchor, and keep the figures a
    /// settlement is worked out with. Returns the rules.
    pub fn describe<'a>(&mut self, description: &'a Json) -> Result<&'a Json, Error> {
        let rules = self.light.description(description).map_err(Error::Light)?;
        let params = rules
            .get("params")
            .ok_or(Error::BadMessage("description"))?;
        let bps = |json: &Json, key: &str| json.get(key).and_then(Json::as_int).map(|b| b as u32);
        let frozen = params
            .get("frozen")
            .ok_or(Error::BadMessage("description"))?;
        self.rake = Some(Rake {
            burn: bps(frozen, "rakeBurnBps").ok_or(Error::BadMessage("description"))?,
            places: bps(params, "rakePlacesBps").ok_or(Error::BadMessage("description"))?,
            stakers: bps(params, "rakeStakersBps").ok_or(Error::BadMessage("description"))?,
        });
        self.island.fee_bps = bps(frozen, "swapFeeBps");
        self.casino_rules = casino_rules(params);
        let buy_ins = |k: &str| -> Option<u128> {
            let v = params.get(k)?;
            v.as_int()
                .and_then(|i| u128::try_from(i).ok())
                .or_else(|| v.as_str()?.parse().ok())
        };
        self.prompt_buy_ins = buy_ins("promptLimitBuyIns").zip(buy_ins("promptTipsBuyIns"));
        self.tiers = params
            .get("tiers")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .filter_map(|t| t.as_str()?.parse().ok())
            .collect();
        Ok(rules)
    }

    /// The buy-in of a tier, once the description has been checked.
    pub fn buy_in(&self, tier: u8) -> Option<u128> {
        self.tiers.get(tier as usize).copied()
    }

    /// Take a handoff. Returns the term the client now holds the key of.
    pub fn handoff(&mut self, bytes: &[u8]) -> Result<u64, Error> {
        self.light.handoff(bytes).map_err(Error::Light)
    }

    /// Sign with the key that signs play: the session key if there is one. It may land for
    /// [`PLAY_LIFE_BLOCKS`].
    fn sign(&self, nonce: u64, call: Call, kind: &'static str, number: u64) -> Signed {
        self.sign_with_until(
            &self.key,
            self.session,
            TxValidity {
                nonce,
                until: self.play_until(),
            },
            call,
            kind,
            number,
        )
    }

    /// Sign with the key that signs play, to land for [`TX_LIFE_BLOCKS`]: a miner's claims.
    fn sign_long(&self, nonce: u64, call: Call, kind: &'static str, number: u64) -> Signed {
        self.sign_with(&self.key, self.session, nonce, call, kind, number)
    }

    /// Sign with the account's own key, whatever signs play.
    pub(crate) fn sign_owner(
        &self,
        nonce: u64,
        call: Call,
        kind: &'static str,
        number: u64,
    ) -> Signed {
        let owner = self.owner.as_ref().unwrap_or(&self.key);
        let session = if self.owner.is_some() {
            None
        } else {
            self.session
        };
        self.sign_with(owner, session, nonce, call, kind, number)
    }

    fn sign_with(
        &self,
        key: &Signer,
        session: Option<Key>,
        nonce: u64,
        call: Call,
        kind: &'static str,
        number: u64,
    ) -> Signed {
        self.sign_with_until(
            key,
            session,
            TxValidity {
                nonce,
                until: self.valid_until(),
            },
            call,
            kind,
            number,
        )
    }

    fn sign_with_until(
        &self,
        key: &Signer,
        session: Option<Key>,
        validity: TxValidity,
        call: Call,
        kind: &'static str,
        number: u64,
    ) -> Signed {
        let TxValidity { nonce, until } = validity;
        let chain = self.light.chain_id();
        let signature = key.sign(
            TX_NAMESPACE,
            &Tx::signed_bytes_until(&chain, &self.address, session.as_ref(), nonce, until, &call),
        );
        let tx = Tx {
            signer: self.address,
            session,
            owner: None,
            nonce,
            until,
            call,
            signature: signature.to_vec(),
        };
        Signed {
            bytes: tx.encode(),
            id: hex(tx.id().as_ref()),
            kind,
            number,
            until,
            sealed: None,
        }
    }

    /// From here on a session key signs play, mining and trades, and the key the session was
    /// made with signs only what the account's own key must (`docs/build/KEYS.md`). `secret`
    /// is the session key's 32 bytes; its public half is returned. Calling it again replaces
    /// the session key. The chain refuses what the key signs until the account authorises it.
    pub fn use_session_key(&mut self, secret: &[u8]) -> Result<Key, Error> {
        let key = (secret.len() == 32)
            .then(|| dec::<ed25519::PrivateKey>(secret))
            .flatten()
            .ok_or(Error::BadKey)?;
        let public = key_of(&key.public_key());
        if public == self.address {
            return Err(Error::BadKey);
        }
        let was = core::mem::replace(&mut self.key, Signer::Key(Box::new(key)));
        // A session that holds no key of the account only changes its session key.
        if self.owner.is_none() && !self.detached {
            self.owner = Some(was);
        }
        self.session = Some(public);
        Ok(public)
    }

    /// The account's own key signs everything again: the session key is put down, as when the
    /// chain says it has expired or been revoked. False if no session key was in use.
    pub fn use_account_key(&mut self) -> bool {
        match self.owner.take() {
            Some(owner) => {
                self.key = owner;
                self.session = None;
                true
            }
            None => false,
        }
    }

    /// The session key that signs play, if one does.
    pub fn session_key(&self) -> Option<Key> {
        self.session
    }

    /// Authorise a session key for this account, or give one it has new terms. Signed by the
    /// account's own key, with the account's nonce.
    pub fn authorise(&self, grant: mine_kernel::KeyGrant, nonce: u64) -> Signed {
        let body = TxBody::Authorise {
            by: mine_kernel::Authority::AccountKey,
            grant,
        };
        self.sign_owner(nonce, Call::Kernel(body), "authorise", nonce)
    }

    /// Revoke a session key of this account. Signed by the account's own key.
    pub fn revoke_key(&self, key: Key, nonce: u64) -> Signed {
        let body = TxBody::RevokeKey {
            by: mine_kernel::Authority::AccountKey,
            key: AccountId(key),
        };
        self.sign_owner(nonce, Call::Kernel(body), "revoke", nonce)
    }

    /// A tip: MINE to another account, carrying the heat's number, signed by the key that
    /// signs play. A session key's tips are held to its daily allowance.
    pub fn tip(&mut self, to: Key, amount: u128, heat: u64, nonce: u64) -> Signed {
        let body = TxBody::Transfer {
            to: AccountId(to),
            asset: Asset::Mine,
            amount,
            tag: heat,
        };
        self.sign(nonce, Call::Kernel(body), "tip", nonce)
    }

    /// The salt of this account's seals at `table` in phase `phase`.
    fn salt(&self, table: u64, phase: u64) -> Hash {
        let mut message = table.to_be_bytes().to_vec();
        message.extend_from_slice(&phase.to_be_bytes());
        let mut input = self.key.sign(SEAL_NAMESPACE, &message).to_vec();
        input.extend_from_slice(&self.address);
        keccak256(&input)
    }

    /// The phase in play, as the followed table's leaf proven under the **latest** final block
    /// shows it: the engine's phase index and whether the phase is sealed. None if there is no
    /// such leaf, if it is older than the newest block this session holds final, or if the
    /// table is not taking actions.
    fn phase_now(&self) -> Option<(u64, bool)> {
        let table = self.table.as_ref()?;
        table.seat?;
        let (height, leaf) = table.leaf.as_ref()?;
        if Some(*height) != self.light.height() {
            return None;
        }
        let summary = leaf.get("summary")?;
        if text(summary.get("stage")?, "t") != "play"
            || summary.get("acting")?.as_bool() != Some(true)
        {
            return None;
        }
        let heat = leaf.get("heat")?;
        let game = mine_table::games::game(GameId(u32::try_from(int(summary, "game")).ok()?))?;
        let phase = u64::try_from(heat.get("phaseIndex")?.as_int()?).ok()?;
        Some((phase, (game.sealed_now)(heat)))
    }

    /// Whether the followed table's game seals any of its phases, by its last proven leaf. A
    /// table with no proven leaf yet counts as one that does.
    fn seals_phases(&self) -> bool {
        self.table
            .as_ref()
            .and_then(|t| t.leaf.as_ref())
            .and_then(|(_, leaf)| leaf.get("summary"))
            .and_then(|s| u32::try_from(int(s, "game")).ok())
            .and_then(|g| mine_table::games::game(GameId(g)))
            .is_none_or(|g| g.sealed_phases)
    }

    /// What this account has sealed and not yet seen revealed, for the device to keep.
    pub fn sealing(&self) -> Option<&Sealing> {
        self.sealing.as_ref().filter(|s| s.outcome.is_none())
    }

    /// Take up what this account sealed before a reload (`Sealing::to_json`), so that it is
    /// revealed when the window opens. Ignored for another table than the one followed.
    pub fn restore_sealing(&mut self, sealing: Sealing) {
        if self.table.as_ref().is_some_and(|t| t.id == sealing.table) {
            self.sealing = Some(sealing);
        }
    }

    /// The secret of the heat this account buys into with nonce `heat`.
    fn secret(&self, heat: u64) -> Hash {
        let mut input = self
            .key
            .sign(SECRET_NAMESPACE, &heat.to_be_bytes())
            .to_vec();
        input.extend_from_slice(&self.address);
        keccak256(&input)
    }

    /// A buy-in at a tier's public lobby, with the account's nonce `nonce`. The seat's secret is
    /// made from the key and that nonce, so the device can make it again after a reload. The
    /// buy-in pins the hash of the rules the anchor names.
    pub fn enter(&mut self, tier: u8, nonce: u64) -> Signed {
        self.enter_game(tier, nonce, None)
    }

    /// A buy-in, as `enter`, that asks for one game: the lobby is the (tier, game) pair, and the
    /// account is seated only at a table of that game.
    pub fn enter_game(&mut self, tier: u8, nonce: u64, game: Option<GameId>) -> Signed {
        let secret = self.secret(nonce);
        let lobby = Lobby { tier, room: 0 };
        self.table = None;
        self.seq = 0;
        let commit = Commit {
            rounds: chain_root(&secret),
            cards: chain_root(&keccak256(&secret)),
        };
        let call = Call::Enter {
            lobby,
            commit,
            pinned: self.light.rules_hash(),
            game,
        };
        let signed = self.sign(nonce, call, "enter", nonce);
        self.entering = Some(Entering {
            lobby,
            secret,
            nonce,
            until: signed.until,
            held_at: None,
        });
        signed
    }

    /// Take up a heat this account bought into with nonce `heat` before the page was loaded.
    pub fn resume(&mut self, tier: u8, heat: u64) {
        self.entering = Some(Entering {
            lobby: Lobby { tier, room: 0 },
            secret: self.secret(heat),
            nonce: heat,
            until: None,
            held_at: None,
        });
    }

    /// Leave a lobby before being seated.
    pub fn leave(&mut self, tier: u8, nonce: u64) -> Signed {
        let lobby = Lobby { tier, room: 0 };
        self.sign(nonce, Call::Kernel(TxBody::Leave { lobby }), "leave", nonce)
    }

    /// A casino book (`docs/build/HOUSE-API.md`, "Calls"): signed by what signs play, a session
    /// key with the play scope included.
    pub fn house_bet(
        &mut self,
        game: mine_kernel::GameId,
        bets: Vec<mine_house::Bet>,
        nonce: u64,
    ) -> Signed {
        let call = Call::HouseBet(mine_house::HouseBet {
            game,
            bets,
            hand: None,
        });
        self.sign(nonce, call, "houseBet", nonce)
    }

    /// A casino book that joins the account's open hand (call 23; Ridge: a bet placed between
    /// rolls of a hand in progress), signed as a book is: counted, and priced against a session
    /// key's day on the day it lands.
    pub fn house_join(
        &mut self,
        game: mine_kernel::GameId,
        hand: u64,
        bets: Vec<mine_house::Bet>,
        nonce: u64,
    ) -> Signed {
        let call = Call::HouseBet(mine_house::HouseBet {
            game,
            bets,
            hand: Some(hand),
        });
        self.sign(nonce, call, "houseJoin", nonce)
    }

    /// A choice in an open casino round (`houseAct`, call 21): signed by what signs play, nonce 0,
    /// the round's step making each choice its own transaction.
    pub fn house_act(&mut self, round: u64, step: u32, action: u8) -> Signed {
        let call = Call::HouseAct(mine_house::HouseAct {
            round,
            step,
            action,
        });
        self.sign(0, call, "houseAct", round)
    }

    /// Take the MINE the house's reward index has accrued to this account's EDGE.
    pub fn house_claim(&mut self, nonce: u64) -> Signed {
        self.sign(nonce, Call::Kernel(TxBody::HouseClaim), "houseClaim", nonce)
    }

    /// Give ordinary MINE to the Hearth (`docs/build/HOUSE-API.md`, "The Hearth"). A gift, as a
    /// tip is: a session key with the tip scope may send it inside its allowance.
    pub fn hearth_give(&mut self, amount: u128, nonce: u64) -> Signed {
        self.sign(
            nonce,
            Call::Kernel(TxBody::HearthGive { amount }),
            "hearthGive",
            nonce,
        )
    }

    /// Take from the Hearth what this account's day allows.
    pub fn hearth_take(&mut self, nonce: u64) -> Signed {
        self.sign(nonce, Call::Kernel(TxBody::HearthTake), "hearthTake", nonce)
    }

    /// Leave light for the day's close (`docs/build/SOCIAL-LAYER.md`): ordinary MINE into the
    /// pool each close shares over the accounts whose day was truly against the house. A gift,
    /// as giving to the Hearth is: a session key with the tip scope may send it inside its
    /// allowance.
    pub fn hearth_leave(&mut self, amount: u128, nonce: u64) -> Signed {
        self.sign(
            nonce,
            Call::Kernel(TxBody::HearthLeave { amount }),
            "hearthLeave",
            nonce,
        )
    }

    /// A gift of glow to an account present at the same casino game: free, nonce 0; `seq` makes
    /// two gifts two transactions.
    pub fn house_glow(&mut self, to: Key, game: mine_kernel::GameId, seq: u64) -> Signed {
        let call = Call::HouseGlow(mine_house::HouseGlow {
            to: AccountId(to),
            game,
            seq,
        });
        self.sign(0, call, "houseGlow", seq)
    }

    /// A tip at a casino game: a transfer of MINE tagged with the game
    /// (`mine_house::state::tip_tag`), inside a session key's tip allowance.
    pub fn house_tip(
        &mut self,
        to: Key,
        game: mine_kernel::GameId,
        amount: u128,
        nonce: u64,
    ) -> Signed {
        let body = TxBody::Transfer {
            to: AccountId(to),
            asset: Asset::Mine,
            amount,
            tag: mine_house::state::tip_tag(game),
        };
        self.sign(nonce, Call::Kernel(body), "houseTip", nonce)
    }

    /// Move MINE to another account. The account's own key signs: a session key sends only
    /// tips ([`Session::tip`]).
    pub fn transfer(&mut self, to: Key, amount: u128, nonce: u64) -> Signed {
        let body = TxBody::Transfer {
            to: AccountId(to),
            asset: Asset::Mine,
            amount,
            tag: 0,
        };
        self.sign_owner(nonce, Call::Kernel(body), "transfer", nonce)
    }

    /// Follow table `id`: the session then expects every block message to prove that table's
    /// leaf. The number may come from a gateway's word, so it decides little: the seat is taken
    /// only from the leaf, and while a proven leaf seats this account at a table whose heat has
    /// not ended, the session stays there whatever it is told. Leaving would drop the seat's
    /// secret and its place in the rounds, and the seat would miss every opening left.
    /// A secret the session holds is never dropped by a change of table: it goes with it.
    /// Returns whether the session now follows `id`.
    pub fn follow(&mut self, id: u64) -> bool {
        let held = match &self.table {
            Some(t) if t.id == id => return true,
            Some(t) if t.seat.is_some() && !t.settled => return false,
            Some(t) => t.secret,
            None => None,
        };
        self.table = Some(Following {
            id,
            secret: self.entering.map(|e| e.secret).or(held),
            gate: Gate::default(),
            seat: None,
            leaf: None,
            opened: BTreeMap::new(),
            settled: false,
        });
        true
    }

    /// An action at the table, as the game's JSON. Refused unless a proven leaf seats this
    /// account at the followed table.
    pub fn act(&mut self, action: &str) -> Result<Signed, Error> {
        let table = self.table.as_ref().ok_or(Error::NotSeated)?;
        table.seat.ok_or(Error::NotSeated)?;
        let parsed = Json::parse(action)
            .ok()
            .and_then(|j| mine_core::Action::from_json(&j).ok())
            .ok_or(Error::BadAction)?;
        let (id, seat) = (table.id, table.seat.ok_or(Error::NotSeated)?);
        // Fail closed. In a game that seals phases, an action goes out in the clear only when the
        // leaf of the latest final block proves the phase in play open; without such a leaf it
        // is not sent at all, because a phase that is sealed by now would show it to everyone.
        let now = self.phase_now();
        if now.is_none() && self.seals_phases() {
            return Err(Error::NotOpen);
        }
        // In a sealed phase the action does not go out: a seal of every action of the phase so
        // far does, and replaces the last one. The actions are revealed when the window opens.
        if let Some((phase, true)) = now {
            let (mut actions, mut earlier) = match &self.sealing {
                Some(s) if s.table == id && s.phase == phase => {
                    let mut earlier = s.earlier.clone();
                    earlier.push(s.actions.clone());
                    (s.actions.clone(), earlier)
                }
                _ => (Vec::new(), Vec::new()),
            };
            // A bounded record: a phase has at most a handful of taps that matter.
            if earlier.len() > 32 {
                earlier.remove(0);
            }
            actions.push(parsed);
            // What goes under the seal is the game's own short form of the round's actions (a
            // skill table's is the choice, once more for each spark): the engine is handed the
            // list when the seals open, so a change of mind or an undo need not be in it.
            let proven = self.table.as_ref().and_then(|t| t.leaf.as_ref());
            let game = proven
                .and_then(|(_, leaf)| leaf.get("summary"))
                .and_then(|s| u32::try_from(int(s, "game")).ok())
                .and_then(|g| mine_table::games::game(GameId(g)));
            if let (Some(game), Some(heat)) = (game, proven.and_then(|(_, leaf)| leaf.get("heat")))
            {
                actions = (game.sealed_list)(heat, seat, &actions).map_err(Error::Refused)?;
            }
            if actions.is_empty() || actions.len() > MAX_SEALED {
                return Err(Error::BadAction);
            }
            let salt = self.salt(id, phase);
            let (seal, _) = seal_and_reveal(id, phase as usize, seat, &salt, &actions);
            self.sealing = Some(Sealing {
                table: id,
                phase,
                actions,
                earlier,
                reveals: Vec::new(),
                held: false,
                outcome: None,
            });
            self.seq += 1;
            let call = Call::Play(PlayCall::Act {
                table: id,
                seq: self.seq,
                action: seal.to_json().canonical(),
            });
            let mut signed = self.sign(0, call, "act", self.seq);
            signed.sealed = Some(phase);
            return Ok(signed);
        }
        self.seq += 1;
        let call = Call::Play(PlayCall::Act {
            table: id,
            seq: self.seq,
            action: parsed.to_json().canonical(),
        });
        Ok(self.sign(0, call, "act", self.seq))
    }

    /// Take a block message as a gateway streamed it.
    pub fn block(&mut self, message: &Json) -> Result<Taken, Error> {
        if let Some(handoff) = message
            .get("handoff")
            .and_then(Json::as_str)
            .and_then(parse_hex)
        {
            // A handoff that does not follow is not an error of the block: the block's own
            // certificate decides whether the client holds the key for it.
            let _ = self.light.handoff(&handoff);
        }
        let bytes = message
            .get("block")
            .and_then(Json::as_str)
            .and_then(parse_hex)
            .ok_or(Error::BadMessage("block"))?;
        let certificate = message
            .get("certificate")
            .and_then(Json::as_str)
            .and_then(parse_hex);
        let block = Block::decode(&bytes).ok_or(Error::BadMessage("block"))?;
        let digest = hex(block.digest().as_ref());
        let seen = match self.light.block(&bytes, certificate.as_deref()) {
            Ok(seen) => seen,
            Err(e) => {
                self.bad += 1;
                return Err(Error::Light(e));
            }
        };
        if self.held.len() >= MAX_HELD {
            self.held.pop_first();
        }
        self.held.insert(digest.clone(), (block, message.clone()));
        let Seen::Final(heights) = seen else {
            return Ok(Taken::Held);
        };
        // The certified block and every held ancestor the light client made final with it,
        // found by walking the parents: the same walk the light client made.
        let mut chain = Vec::new();
        let mut at = digest;
        while let Some((block, message)) = self.held.remove(&at) {
            if !heights.contains(&block.height) {
                break;
            }
            at = hex(block.parent.as_ref());
            chain.push((block, message));
        }
        let newest = chain.first().map_or(0, |(b, _)| b.height);
        self.held.retain(|_, (b, _)| b.height > newest);
        chain.reverse();
        let chain: Vec<_> = chain
            .into_iter()
            .filter(|(block, _)| block.height > self.reported)
            .collect();
        let blocks: Vec<_> = chain
            .into_iter()
            .map(|(block, message)| self.check(&block, &message))
            .collect();
        self.reported = blocks
            .iter()
            .map(|block| block.height)
            .max()
            .unwrap_or(self.reported);
        Ok(Taken::Final(blocks))
    }

    /// A leaf the message says it proves under this block's root, by the key the session
    /// computed. `None`: the message does not carry it. `Some(Err)`: what it carries is not a
    /// proof of it.
    fn watched(
        &mut self,
        height: u64,
        key: &[u8],
        message: &Json,
    ) -> Option<Result<Option<Vec<u8>>, ()>> {
        let entry = message
            .get("watched")
            .and_then(Json::as_arr)?
            .iter()
            .find(|w| parse_hex(text(w, "key")).as_deref() == Some(key))?;
        let leaf = entry.get("leaf").and_then(Json::as_str).and_then(parse_hex);
        let proven = parse_hex(text(entry, "proof")).ok_or(()).and_then(|proof| {
            self.light
                .read(height, key, leaf.as_deref(), &proof)
                .map_err(|_| ())
        });
        match proven {
            Ok(()) => {
                self.proofs += 1;
                Some(Ok(leaf))
            }
            Err(()) => {
                self.bad += 1;
                Some(Err(()))
            }
        }
    }

    /// Everything the session makes of one final block. The height is the block's own.
    fn check(&mut self, block: &Block, message: &Json) -> Checked {
        let height = block.height;
        let mut out = Checked {
            height,
            timestamp: block.timestamp,
            events: message
                .get("events")
                .and_then(Json::as_arr)
                .map(<[Json]>::to_vec)
                .unwrap_or_default(),
            ..Checked::default()
        };

        // The gateway's receipts, used only if there is one for each transaction of the block
        // and each names the transaction at its place.
        let said = message.get("txs").and_then(Json::as_arr).unwrap_or(&[]);
        let ids: Vec<String> = block.txs.iter().map(|tx| hex(tx.id().as_ref())).collect();
        let receipts: Option<Vec<(bool, String)>> = (said.len() == ids.len())
            .then(|| {
                said.iter()
                    .zip(&ids)
                    .map(|(r, id)| {
                        let (got, ok, why) = receipt(r)?;
                        (got == id).then(|| (ok, why.to_string()))
                    })
                    .collect()
            })
            .flatten();
        if receipts.is_none() && !ids.is_empty() {
            out.faults
                .push("the receipts are not the block's transactions".into());
        }

        // The account, proven.
        let before = self.account;
        match self.watched(height, &account_key(&self.address), message) {
            Some(Ok(leaf)) => {
                // "Bound" is a grant's MINE, which buys a seat at the lowest tier and nothing
                // else. Mined MINE is ordinary MINE, in `mine`, checked or not (decision 150).
                let read = |leaf: &[u8]| {
                    let (nonce, mine, bound, embers, credits) = kcodec::read_account_head(leaf)?;
                    let (fresh, in_play, checked) = kcodec::read_account_unchecked(leaf)?;
                    let pool =
                        kcodec::read_account(leaf).map(|a| (a.lost_to_pool, a.won_from_pool));
                    Some(AccountHead {
                        exists: true,
                        nonce,
                        mine,
                        bound,
                        grant: bound,
                        unchecked: fresh,
                        spendable: kcodec::spendable(mine, fresh, in_play, checked),
                        embers,
                        credits,
                        checked,
                        pool,
                    })
                };
                let head = match leaf.as_deref().map(read) {
                    // Proven absent: nothing won or lost against the house.
                    None => Some(AccountHead {
                        pool: Some((0, 0)),
                        ..AccountHead::default()
                    }),
                    Some(head) => head,
                };
                match head {
                    Some(head) => {
                        out.account = Some(head);
                        self.account = Some((height, head));
                    }
                    None => out.faults.push("the account's leaf does not read".into()),
                }
            }
            Some(Err(())) => out.faults.push("the account's proof does not hold".into()),
            None => {}
        }

        // The ring, proven: what each session key may sign, and its nonce, at this block.
        if self.ring_watched {
            match self.watched(height, &keys_key(&self.address), message) {
                Some(Ok(leaf)) => match ring_json(leaf.as_deref()) {
                    Some(ring) => out.ring = Some(ring),
                    None => out.faults.push("the ring's leaf does not read".into()),
                },
                Some(Err(())) => out.faults.push("the ring's proof does not hold".into()),
                None => {}
            }
        }

        // The market and the stake, proven; and both as the block before proved them.
        let stake_before = self.island_check(height, message, &mut out);
        let account_moved = before
            .filter(|(h, _)| h + 1 == height)
            .map(|(_, a)| a)
            .zip(out.account);
        let stake_moved = stake_before.zip(self.island_stake_at(height));
        let alone = block
            .txs
            .iter()
            .filter(|t| t.signer == self.address)
            .count()
            == 1;

        // The hold of a buy-in that waits for a seat, proven.
        let hold = self.entering.and_then(|e| {
            match self.watched(height, &hold_key(&e.lobby, &self.address), message) {
                Some(Ok(leaf)) => Some(leaf.is_some()),
                Some(Err(())) => {
                    out.faults.push("the hold's proof does not hold".into());
                    None
                }
                None => None,
            }
        });

        // The table, proven. The key is computed from the table's number and the height is the
        // block's own (`proven_leaf`).
        let previous = self.table.as_ref().and_then(|t| t.leaf.clone());
        if let Some(id) = self.table.as_ref().map(|t| t.id) {
            match proven_leaf(&self.light, height, id, message) {
                Ok(Some(leaf)) => {
                    self.proofs += 1;
                    out.table = Some(leaf);
                }
                Ok(None) => {}
                Err(_) => {
                    self.bad += 1;
                    out.faults.push("the table's proof does not hold".into());
                }
            }
        }
        if let (Some(Some(leaf)), Some(table)) = (&out.table, self.table.as_mut()) {
            let seats = leaf_seats(leaf);
            table.seat = seats.iter().position(|k| *k == self.address);
            out.seat = table.seat;
            if let Some(seat) = table.seat {
                // The seat is taken: the buy-in is no longer waiting.
                self.entering = None;
                let last_seq = leaf
                    .get("seatState")
                    .and_then(Json::as_arr)
                    .and_then(|s| s.get(seat))
                    .and_then(|s| text(s, "lastSeq").parse::<u64>().ok())
                    .unwrap_or(0);
                self.seq = self.seq.max(last_seq);
                out.last_seq = Some(last_seq);
            }
        }

        // A waiting buy-in that was released. A hold leaves the state in three ways: its lobby
        // seats it, the lobby releases it, or the account leaves. Only seating counts a table
        // seated. So a hold proven present in the block before and proven absent in this one,
        // with the table layer's count of seated tables proven the same in both, was not
        // seated: the buy-in went back. Nothing else is taken for a release: not a balance
        // that rose (a transfer does that), not a gateway's event. If a table was seated in
        // this block the hold's going proves nothing either way, and nothing is said. This
        // runs after the table's leaf was read, and never while a table is followed: the
        // seat's secret is not let go while the account may be seated.
        let counted =
            self.entering
                .and_then(|_| match self.watched(height, TABLE_COUNTERS, message) {
                    Some(Ok(Some(leaf))) => seated_count(&leaf),
                    Some(Err(())) => {
                        out.faults
                            .push("the table counters' proof does not hold".into());
                        None
                    }
                    _ => None,
                });
        if let (Some(e), Some(held), Some(seated)) = (self.entering.as_mut(), hold, counted) {
            if held {
                e.held_at = Some((height, seated));
            } else if self.table.is_none() && e.held_at == Some((height - 1, seated)) {
                out.released = true;
                self.entering = None;
            } else {
                e.held_at = None;
            }
        }
        // A buy-in that can never land now: its last height has passed and this block proves
        // no hold for it. Nothing waits for a seat, so nothing keeps watching for one.
        if hold == Some(false)
            && self
                .entering
                .is_some_and(|e| e.until.is_some_and(|u| height > u))
        {
            self.entering = None;
        }

        // This account's transactions in the block, each with how it fared.
        let acts_proven = self.acts_proven(block, &receipts, previous.as_ref(), &out, height);
        for (index, tx) in block.txs.iter().enumerate() {
            if tx.signer != self.address {
                continue;
            }
            let said = receipts.as_ref().map(|r| r[index].clone());
            let (kind, ok, proven) = match &tx.call {
                Call::Enter { .. } => match hold {
                    Some(held) => ("enter", Some(held), true),
                    None => ("enter", said.as_ref().map(|s| s.0), false),
                },
                Call::Kernel(TxBody::Leave { .. }) => match hold {
                    Some(held) => ("leave", Some(!held), true),
                    None => ("leave", said.as_ref().map(|s| s.0), false),
                },
                Call::Play(PlayCall::Open { round, link, .. }) => {
                    let opened = out
                        .table
                        .as_ref()
                        .and_then(|t| t.as_ref())
                        .zip(out.seat)
                        .and_then(|(leaf, seat)| {
                            leaf.get("openedNow")?.as_arr()?.get(seat)?.as_str()
                        })
                        .is_some_and(|l| l == hex(link));
                    let ours = self
                        .table
                        .as_ref()
                        .is_some_and(|t| t.opened.get(round) == Some(link));
                    if opened && ours {
                        ("open", Some(true), true)
                    } else {
                        ("open", said.as_ref().map(|s| s.0), false)
                    }
                }
                Call::Play(PlayCall::Act { action, .. }) => {
                    let kind = if is_reveal(action) { "reveal" } else { "act" };
                    (kind, said.as_ref().map(|s| s.0), acts_proven)
                }
                Call::Kernel(body) => island::verdict(
                    body,
                    alone,
                    account_moved,
                    stake_moved,
                    self.island_position_moved(height),
                    said.as_ref().map(|s| s.0),
                ),
                // A claim and an answer: whether they took is read from the account's claims
                // leaf, by the miner (`mining`), not here.
                Call::Claim { .. } => ("claim", said.as_ref().map(|s| s.0), false),
                Call::Answer { .. } => ("answer", said.as_ref().map(|s| s.0), false),
                Call::First { .. } => ("first", said.as_ref().map(|s| s.0), false),
                _ => ("transfer", said.as_ref().map(|s| s.0), false),
            };
            // A buy-in this block refused is no longer waiting for a seat: the hold's leaf is
            // proven absent in the block that carried it.
            if kind == "enter"
                && ok == Some(false)
                && proven
                && self.entering.is_some_and(|e| e.nonce == tx.nonce)
            {
                self.entering = None;
            }
            out.mine.push(Verdict {
                id: ids[index].clone(),
                kind,
                ok,
                why: match (ok, said) {
                    (Some(false), Some((false, why))) => why,
                    // The chain took the swap into its batch and nothing moved: the batch's
                    // price gave less than the least the swap named.
                    (Some(false), _) if kind == "swap" && proven => "market/least-not-met".into(),
                    _ => String::new(),
                },
                proven,
            });
        }

        // What the proven leaf lets the seat do and see.
        match out.table.clone() {
            Some(Some(leaf)) => self.seated(&leaf, message, &mut out),
            Some(None) => self.gone(before, &mut out),
            None => {}
        }
        if self.table.is_none()
            && out
                .mine
                .iter()
                .any(|v| v.kind == "leave" && v.ok == Some(true) && v.proven)
        {
            self.entering = None;
        }
        out
    }

    /// Whether the gateway's receipts for this block's actions at the followed table are the
    /// chain's. The leaf keeps a running hash of every action the table took, in order: folding
    /// the actions the receipts call taken onto the last proven leaf's hash must give this
    /// leaf's. If it does, each of those receipts is proven; if not, none is.
    fn acts_proven(
        &self,
        block: &Block,
        receipts: &Option<Vec<(bool, String)>>,
        previous: Option<&(u64, Json)>,
        out: &Checked,
        height: u64,
    ) -> bool {
        let (Some(table), Some(receipts)) = (self.table.as_ref(), receipts) else {
            return false;
        };
        let (Some((before, old)), Some(Some(new))) = (previous, &out.table) else {
            return false;
        };
        if before + 1 != height {
            return false;
        }
        let (Some(mut root), Some(want)) = (leaf_root(old), leaf_root(new)) else {
            return false;
        };
        let seats = leaf_seats(new);
        for (tx, (ok, _)) in block.txs.iter().zip(receipts) {
            let Call::Play(PlayCall::Act {
                table: at, action, ..
            }) = &tx.call
            else {
                continue;
            };
            if *at != table.id || !ok {
                continue;
            }
            let Some(seat) = seats.iter().position(|k| *k == tx.signer) else {
                return false;
            };
            let Some(parsed) = Json::parse(action)
                .ok()
                .and_then(|j| mine_core::Action::from_json(&j).ok())
            else {
                return false;
            };
            let mut data = root.to_vec();
            data.extend_from_slice(&(seat as u32).to_be_bytes());
            data.extend_from_slice(parsed.to_json().canonical().as_bytes());
            root = keccak256(&data);
        }
        root == want
    }

    /// The table's leaf is proven present: open the round it proves open, and pass on the
    /// gateway's view if it agrees with the leaf.
    fn seated(&mut self, leaf: &Json, message: &Json, out: &mut Checked) {
        let Some(table) = self.table.as_mut() else {
            return;
        };
        table.leaf = Some((out.height, leaf.clone()));
        let summary = leaf.get("summary").unwrap_or(&Json::Null);
        let current = int(summary, "round") as u32;
        if let Some(game) = mine_table::games::game(GameId(int(summary, "game") as u32)) {
            table.gate.limit(game.openings);
        }
        table.gate.observe(current);
        let stage = summary.get("stage").unwrap_or(&Json::Null);
        let mut open = None;
        if let (Some(_), Some(secret), "opening") = (table.seat, table.secret, text(stage, "t")) {
            let round = int(stage, "round") as u32;
            if table.gate.take(round, current) {
                if let Some(link) = link_at(&secret, round) {
                    table.opened.insert(round, link);
                    open = Some((table.id, round, link));
                }
            }
        }
        let seat = table.seat;
        let id = table.id;
        // The gateway's events of this table are not proven, and a board shows the luck its
        // phase cues name (the pocket the wheel lands on, the dice, the turned cards). A phase
        // event whose cues name a result the proven heat does not hold is the gateway's own: it
        // is not passed on, and is a fault.
        if let (Some(game), Some(heat)) = (
            mine_table::games::game(GameId(int(summary, "game") as u32)),
            leaf.get("heat"),
        ) {
            let before = out.events.len();
            out.events.retain(|event| {
                let what = event.as_arr().and_then(|e| e.get(1));
                let ours = what
                    .is_some_and(|w| text(w, "t") == "heat" && text(w, "table") == id.to_string());
                !ours
                    || what
                        .and_then(|w| w.get("what"))
                        .is_some_and(|h| (game.cues_hold)(heat, h))
            });
            if out.events.len() != before {
                out.faults
                    .push("a gateway's event showed luck the table does not hold".into());
            }
        }
        if let Some((table, round, link)) = open {
            let call = Call::Play(PlayCall::Open { table, round, link });
            out.submit
                .push(self.sign(0, call, "open", u64::from(round)));
        }
        if let Some(seat) = seat {
            self.reveal(id, seat, leaf, out);
        }
        if let Some(view) = message.get("table").and_then(|t| t.get("view")) {
            if !view.is_null() {
                match check_view(leaf, view, seat) {
                    Ok(()) => out.view = Some(self.sealed_view(leaf, view, seat)),
                    Err(why) => {
                        out.faults.push(format!("the view was not shown: {why}"));
                        out.view_refused = Some(why);
                    }
                }
            }
        }
    }

    /// The seal this seat holds, against the proven leaf: reveal it when the leaf proves the
    /// reveal window open (once, and once more two blocks later if the leaf still shows it
    /// unrevealed), and say what became of it once the leaf proves that.
    fn reveal(&mut self, id: u64, seat: usize, leaf: &Json, out: &mut Checked) {
        let Some(sealing) = self
            .sealing
            .as_ref()
            .filter(|s| s.table == id && s.outcome.is_none())
        else {
            return;
        };
        let summary = leaf.get("summary").unwrap_or(&Json::Null);
        let stage = text(summary.get("stage").unwrap_or(&Json::Null), "t");
        let phase = leaf
            .get("heat")
            .and_then(|h| h.get("phaseIndex"))
            .and_then(Json::as_int)
            .and_then(|p| u64::try_from(p).ok());
        let mine = leaf
            .get("seals")
            .and_then(Json::as_arr)
            .and_then(|seals| seals.iter().find(|s| int(s, "seat") as usize == seat));
        let revealed = mine.is_some_and(|s| s.get("actions").is_some_and(|a| !a.is_null()));
        let phase_now = phase == Some(sealing.phase);
        let held = sealing.held || (phase_now && mine.is_some());
        if phase_now && revealed {
            out.sealed = Some((sealing.phase, true));
        } else if phase_now && stage == "reveal" && mine.is_some() {
            let due = match sealing.reveals.as_slice() {
                [] => true,
                [first] => out.height >= first + 2,
                _ => false,
            };
            if due {
                let salt = self.salt(id, sealing.phase);
                // The list under the seal the chain took: the last one sealed, or an earlier one
                // when the last seal missed the close.
                let taken = mine.and_then(|s| s.get("hash")).and_then(Json::as_str);
                let hash_of = |list: &[Action]| {
                    let (seal, _) = seal_and_reveal(id, sealing.phase as usize, seat, &salt, list);
                    seal.str("hash").map(str::to_string)
                };
                let list = std::iter::once(&sealing.actions)
                    .chain(sealing.earlier.iter().rev())
                    .find(|l| taken.is_some() && hash_of(l).as_deref() == taken)
                    .unwrap_or(&sealing.actions)
                    .clone();
                let (_, reveal) = seal_and_reveal(id, sealing.phase as usize, seat, &salt, &list);
                self.seq += 1;
                let call = Call::Play(PlayCall::Act {
                    table: id,
                    seq: self.seq,
                    action: reveal.to_json().canonical(),
                });
                let signed = self.sign(0, call, "reveal", self.seq);
                out.submit.push(signed);
                if let Some(s) = self.sealing.as_mut() {
                    s.reveals.push(out.height);
                }
            }
        } else if phase.is_some_and(|p| p > sealing.phase)
            || (phase_now && stage != "play" && stage != "reveal")
        {
            // The engine has gone past the phase, or the window closed, and no proven leaf
            // showed this seat's actions: they were withheld. A seal never seen taken is not
            // this seat's to report: its transaction says how it fared.
            if held {
                out.sealed = Some((sealing.phase, false));
            } else if let Some(s) = self.sealing.as_mut() {
                s.outcome = Some(false);
            }
        }
        if let Some(s) = self.sealing.as_mut() {
            s.held = held;
            if let Some((_, outcome)) = out.sealed {
                s.outcome = Some(outcome);
            }
        }
    }

    /// The view a seat is shown during a sealed phase: the game's view of the proven state with
    /// this seat's own sealed actions applied and the seats the leaf proves sealed marked, made on
    /// this device. Outside a sealed phase the checked view as it is.
    fn sealed_view(&self, leaf: &Json, view: &Json, seat: Option<usize>) -> Json {
        let (Some(seat), Some(summary), Some(heat)) = (seat, leaf.get("summary"), leaf.get("heat"))
        else {
            return view.clone();
        };
        let Some(game) = u32::try_from(int(summary, "game"))
            .ok()
            .and_then(|g| mine_table::games::game(GameId(g)))
        else {
            return view.clone();
        };
        if !(game.sealed_now)(heat) {
            return view.clone();
        }
        let phase = heat.get("phaseIndex").and_then(Json::as_int).unwrap_or(-1);
        let actions = self
            .sealing
            .as_ref()
            .filter(|s| text(summary, "table").parse::<u64>().ok() == Some(s.table))
            .filter(|s| s.phase as i64 == phase)
            .map_or(&[][..], |s| s.actions.as_slice());
        let sealed: Vec<usize> = summary
            .get("sealed")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| s.as_int().map(|s| s as usize))
            .collect();
        let Some((table, legal)) = (game.preview)(heat, seat, actions, &sealed) else {
            return view.clone();
        };
        let open = text(summary.get("stage").unwrap_or(&Json::Null), "t") == "play";
        let mut shown = view.clone();
        if let Json::Obj(fields) = &mut shown {
            fields.insert("table".into(), table);
            fields.insert(
                "legal".into(),
                if open { legal } else { Json::Arr(Vec::new()) },
            );
        }
        shown
    }

    /// The table's leaf is proven absent. If the session held a leaf of it, the heat is over:
    /// work out what each seat is owed from that leaf, by the table layer's own arithmetic, and
    /// set it beside what the account's proven balance changed by in this block.
    fn gone(&mut self, before: Option<(u64, AccountHead)>, out: &mut Checked) {
        let rake = self.rake;
        let Some(table) = self.table.as_mut() else {
            return;
        };
        let Some((at, leaf)) = table.leaf.clone() else {
            return;
        };
        if table.settled {
            return;
        }
        table.settled = true;
        // What the block did to the account: proven only if the account was proven in the
        // block before and in this one.
        let change = match (before, out.account) {
            (Some((h, old)), Some(new)) if h + 1 == out.height => {
                let was = old.mine + old.bound;
                let is = new.mine + new.bound;
                Some(if is >= was {
                    (is - was).to_string()
                } else {
                    format!("-{}", was - is)
                })
            }
            _ => None,
        };
        let owed = (at + 1 == out.height)
            .then(|| settlement(&leaf, rake))
            .flatten();
        let seat = table.seat;
        let mut pairs = vec![
            ("table", Json::from(table.id.to_string())),
            ("seat", seat.map(Json::from).unwrap_or(Json::Null)),
            ("change", change.map(Json::from).unwrap_or(Json::Null)),
        ];
        if let Some((scores, penalties, split, keys)) = owed {
            let adjusted: Vec<i64> = scores.iter().zip(&penalties).map(|(s, p)| s - p).collect();
            let places = settle_places(&adjusted, &scores, keys.as_deref());
            pairs.push(("scores", Json::arr(scores.iter().copied())));
            pairs.push(("penalties", Json::arr(penalties.iter().copied())));
            pairs.push((
                "places",
                Json::Arr(
                    places
                        .iter()
                        .map(|g| Json::arr(g.iter().copied()))
                        .collect(),
                ),
            ));
            pairs.push((
                "split",
                Json::Arr(split.iter().map(|a| Json::from(a.to_string())).collect()),
            ));
            pairs.push((
                "owed",
                seat.and_then(|s| split.get(s))
                    .map(|a| Json::from(a.to_string()))
                    .unwrap_or(Json::Null),
            ));
        }
        out.settled = Some(Json::obj(pairs));
    }
}

/// What a table's last proven leaf says each seat is owed when the heat settles: the engine's
/// scores, what missed openings took (the leaf's count, and the round in play if it was missed),
/// and the pool less the rake divided by place. This is `Tables::handle` for a heat that is
/// over, on the leaf alone.
#[allow(clippy::type_complexity)]
fn settlement(
    leaf: &Json,
    rake: Option<Rake>,
) -> Option<(Vec<i64>, Vec<i64>, Vec<u128>, Option<Vec<i64>>)> {
    let rake = rake?;
    let summary = leaf.get("summary")?;
    let scores = leaf_scores(leaf)?;
    let mut penalties = ints(summary.get("penalties"))?;
    let base = ints(leaf.get("base"))?;
    let missed: Vec<bool> = leaf
        .get("missedNow")?
        .as_arr()?
        .iter()
        .map(Json::as_bool)
        .collect::<Option<_>>()?;
    let n = scores.len();
    if penalties.len() != n || base.len() != n || missed.len() != n {
        return None;
    }
    let play = mine_table::games::game(GameId(int(summary, "game") as u32))?;
    let worst = play.worst_round;
    for seat in 0..n {
        let gain = scores[seat] - base[seat];
        if missed[seat] && gain > worst {
            penalties[seat] += gain - worst;
        }
    }
    let adjusted: Vec<i64> = scores.iter().zip(&penalties).map(|(s, p)| s - p).collect();
    let pool: u128 = text(summary, "pool").parse().ok()?;
    let taken = rake_of(pool, rake.burn, rake.places, rake.stakers);
    let net = pool - (taken.burned + taken.places + taken.stakers);
    // Seats level on score are ordered by the game's tie-break, read from the proven state.
    let keys = leaf.get("heat").and_then(|digest| (play.tiebreak)(digest));
    let split = payouts(
        &settle_places(&adjusted, &scores, keys.as_deref()),
        &(play.payout)(n).ok()?,
        net,
    );
    Some((scores, penalties, split, keys))
}

#[cfg(test)]
mod house_line_tests {
    use super::*;

    /// The line against the house is said only where the whole leaf was read: a leaf whose head
    /// reads and whose whole does not says nothing, not a proven zero.
    #[test]
    fn the_house_line_is_absent_where_the_leaf_does_not_read() {
        let unread = AccountHead {
            exists: true,
            ..AccountHead::default()
        };
        let j = unread.to_json(7);
        assert!(j.get("lostToPool").is_none() && j.get("wonFromPool").is_none());
        let read = AccountHead {
            pool: Some((3, 5)),
            ..unread
        };
        let j = read.to_json(7);
        assert_eq!(j.get("lostToPool").and_then(Json::as_str), Some("3"));
        assert_eq!(j.get("wonFromPool").and_then(Json::as_str), Some("5"));
    }
}
