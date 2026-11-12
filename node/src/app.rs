//! The application consensus drives. One task owns all of it: it builds blocks, checks other
//! validators' blocks by executing them, hands finalized blocks to the gateway, and plays this
//! validator's part in a key ceremony and in the handoff that follows.
//!
//! It serves every term's consensus engine through one mailbox: a request names its term in its
//! round's epoch.
use crate::{
    ceremony::{HandoffBook, Party, Wire},
    dkg,
    exec::{Chain, Checks, Note, Outcome},
    types::{
        dec, key_of, seed_id, Block, Call, Digest, Key, Lane, Scheme, Seed, Tx, CHAIN_LANE,
        CONSENSUS_NAMESPACE,
    },
};
use bytes::Bytes;
use commonware_actor::Feedback;
use commonware_codec::Encode;
use commonware_consensus::{
    simplex::{
        scheme::bls12381_threshold::vrf::Seedable,
        types::{Activity, Context},
        Plan,
    },
    Automaton, CertifiableAutomaton, Relay, Reporter,
};
use commonware_cryptography::{
    bls12381::primitives::group::Share,
    ed25519::{self, PublicKey},
    Hasher, Sha256, Signer as _,
};
use commonware_macros::select;
use commonware_p2p::{Receiver, Recipients, Sender};
use commonware_runtime::{Clock, Spawner};
use commonware_utils::channel::{mpsc, oneshot};
use mine_table::{Delay as _, HashDelay, SeedId};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tracing::{debug, info, warn};

const WIRE_BLOCK: u8 = 0;
const WIRE_REQUEST: u8 = 1;
/// How far ahead of this validator's clock a block's timestamp may be.
const CLOCK_SLACK_MS: u64 = 500;
/// A block further ahead of this validator's clock than this is refused outright.
const CLOCK_REFUSE_MS: u64 = 5_000;
const MAX_MEMPOOL_PER_SIGNER: usize = 64;
/// Blocks an uncounted transaction stays in the mempool before it is dropped.
const UNCOUNTED_LIFE: u64 = 100;
/// Heights of blocks kept below the finalized one, to serve a validator that fell behind: ten
/// minutes at 200 ms. A validator behind by more than this cannot catch up (no state sync). It was
/// 16, and on the devnet a validator stopped for a minute never caught up again.
const KEPT_BLOCKS: u64 = 3_000;

/// What the application is sent.
pub enum Msg {
    /// Consensus asks for a block.
    Propose {
        /// Where the block goes.
        context: Context<Digest, PublicKey>,
        /// Where the digest is sent.
        response: oneshot::Sender<Digest>,
    },
    /// Consensus asks whether a block is valid.
    Verify {
        /// Where the block was proposed.
        context: Context<Digest, PublicKey>,
        /// The block's digest.
        payload: Digest,
        /// Where the verdict is sent.
        response: oneshot::Sender<bool>,
    },
    /// Consensus asks for a block to be sent to the others.
    Broadcast {
        /// The block's digest.
        payload: Digest,
    },
    /// Something consensus saw.
    Report(Box<Activity<Scheme, Digest>>),
    /// A block or a request for one, from a peer.
    Wire {
        /// The peer.
        from: PublicKey,
        /// The message.
        bytes: Bytes,
    },
    /// A transaction from a peer (`gossip` false) or from this validator's gateway.
    Tx {
        /// The transaction's bytes.
        bytes: Vec<u8>,
        /// Whether to pass it on.
        gossip: bool,
    },
    /// A ceremony message from a peer.
    Ceremony {
        /// The peer.
        from: PublicKey,
        /// The message.
        bytes: Bytes,
    },
}

/// The handle consensus, the network pumps and the gateway hold.
#[derive(Clone)]
pub struct Mailbox(pub mpsc::UnboundedSender<Msg>);

impl Mailbox {
    /// Hand in a transaction from a client.
    pub fn submit(&self, bytes: Vec<u8>) -> bool {
        self.0
            .send(Msg::Tx {
                bytes,
                gossip: true,
            })
            .is_ok()
    }
}

impl Automaton for Mailbox {
    type Digest = Digest;
    type Context = Context<Digest, PublicKey>;

    async fn propose(&mut self, context: Self::Context) -> oneshot::Receiver<Digest> {
        let (response, receiver) = oneshot::channel();
        let _ = self.0.send(Msg::Propose { context, response });
        receiver
    }

    async fn verify(&mut self, context: Self::Context, payload: Digest) -> oneshot::Receiver<bool> {
        let (response, receiver) = oneshot::channel();
        let _ = self.0.send(Msg::Verify {
            context,
            payload,
            response,
        });
        receiver
    }
}

impl CertifiableAutomaton for Mailbox {}

impl Relay for Mailbox {
    type Digest = Digest;
    type PublicKey = PublicKey;
    type Plan = Plan<PublicKey>;

    fn broadcast(&mut self, payload: Digest, _: Self::Plan) -> Feedback {
        let _ = self.0.send(Msg::Broadcast { payload });
        Feedback::Ok
    }
}

impl Reporter for Mailbox {
    type Activity = Activity<Scheme, Digest>;

    fn report(&mut self, activity: Self::Activity) -> Feedback {
        let _ = self.0.send(Msg::Report(Box::new(activity)));
        Feedback::Ok
    }
}

/// A finalized block as the gateway is handed it.
pub struct Published {
    /// The block.
    pub block: Arc<Block>,
    /// Its digest.
    pub digest: Digest,
    /// Its finality certificate, encoded. A block finalized through a descendant carries none.
    pub certificate: Option<Vec<u8>>,
    /// The state after it.
    pub chain: Arc<Chain>,
    /// What it did.
    pub outcome: Arc<Outcome>,
}

/// Where finalized blocks go: the gateway.
pub trait Sink: Send + Sync + 'static {
    /// A block is final.
    fn publish(&self, published: Published);
}

/// A term's consensus is to start.
pub struct Switch {
    /// The term.
    pub term: u64,
    /// The scheme this validator takes part with: a signer if it holds a share.
    pub scheme: Scheme,
    /// The digest the term builds on: the last block of the term before.
    pub floor: Digest,
    /// The term's validators.
    pub set: Vec<Key>,
}

/// What the application is started with.
pub struct Config {
    /// This validator's identity key.
    pub key: ed25519::PrivateKey,
    /// Its share of the first term's key.
    pub share: Share,
    /// The state before the first block.
    pub genesis: Chain,
    /// The least time between a block's timestamp and its child's.
    pub block_interval: Duration,
    /// The gateway.
    pub sink: Arc<dyn Sink>,
    /// Where a term's start is announced.
    pub switch: mpsc::UnboundedSender<Switch>,
}

struct Executed {
    block: Arc<Block>,
    chain: Arc<Chain>,
    outcome: Arc<Outcome>,
}

struct AppChecks<'a> {
    chain_id: [u8; 32],
    seeds: &'a BTreeMap<SeedId, Seed>,
    schemes: &'a BTreeMap<u64, Scheme>,
    verified: &'a BTreeSet<Digest>,
}

impl Checks for AppChecks<'_> {
    fn seed(&self, seed: &Seed) -> bool {
        let id = seed_id(seed);
        if self.seeds.get(&id) == Some(seed) {
            return true;
        }
        self.schemes
            .get(&id.term)
            .is_some_and(|scheme| seed.verify(scheme))
    }

    fn tx(&self, tx: &Tx) -> bool {
        self.verified.contains(&tx.id()) || tx.verify(&self.chain_id)
    }
}

/// The digest term 0 builds on.
pub fn genesis_digest(chain_id: &[u8; 32]) -> Digest {
    Sha256::hash(&[b"draupnir genesis", chain_id])
}

/// The application.
pub struct App<
    E: Clock + Spawner,
    BS: Sender<PublicKey = PublicKey>,
    TS: Sender<PublicKey = PublicKey>,
    CS: Sender<PublicKey = PublicKey>,
> {
    context: E,
    config: Config,
    me: Key,
    mailbox: Mailbox,
    inbox: mpsc::UnboundedReceiver<Msg>,
    block_sender: BS,
    tx_sender: TS,
    ceremony_sender: CS,
    blocks: BTreeMap<Digest, Arc<Block>>,
    executed: BTreeMap<Digest, Executed>,
    genesis: Arc<Chain>,
    genesis_digest: Digest,
    seeds: BTreeMap<SeedId, Seed>,
    schemes: BTreeMap<u64, Scheme>,
    shares: BTreeMap<u64, Share>,
    /// Counted transactions by signer and kind of nonce, then by nonce.
    counted: BTreeMap<(Key, bool), BTreeMap<u64, Tx>>,
    /// Uncounted transactions by id, with the finalized height they arrived at.
    uncounted: BTreeMap<Digest, (Tx, u64)>,
    verified: BTreeSet<Digest>,
    /// The proposal each term's engine waits for: one at a time for each.
    proposals: BTreeMap<u64, (Context<Digest, PublicKey>, oneshot::Sender<Digest>)>,
    verifying: Vec<(Context<Digest, PublicKey>, Digest, oneshot::Sender<bool>)>,
    /// Finalized digests whose blocks are not all executed yet, oldest first.
    finalizing: Vec<(Digest, Vec<u8>)>,
    finalized: Digest,
    finalized_height: u64,
    requested: BTreeMap<Digest, SystemTime>,
    party: Option<Party>,
    /// The open ceremony's finalized logs as of the last finalized block.
    ceremony_logs: BTreeMap<Key, Vec<u8>>,
    log_sent: bool,
    book: Option<HandoffBook>,
    handoff_sent: bool,
    /// Rounds waiting for the delay, with the height they were first seen at.
    delays: BTreeMap<(u64, u32), (u64, bool)>,
    switched: u64,
}

/// Whether a block's timestamp can be voted for at local time `now`: yes if it is no more than
/// the slack ahead, not yet (none) if it is a little further ahead and the clock may catch up,
/// and never if it is more than five seconds ahead.
///
/// This is where a timestamp's upper bound is enforced. Execution cannot bound it against the
/// parent's time, because a chain that halted for an hour must be able to go on; so a block
/// from the future is refused by every honest validator's vote, and needs a quorum to pass.
pub fn timestamp_verdict(timestamp: u64, now: u64) -> Option<bool> {
    if timestamp <= now.saturating_add(CLOCK_SLACK_MS) {
        Some(true)
    } else if timestamp <= now.saturating_add(CLOCK_REFUSE_MS) {
        None
    } else {
        Some(false)
    }
}

/// Whether a block may be voted for, by its time alone: it must come at least `interval` after
/// its parent (`parent` is none for the first block), and it must pass [`timestamp_verdict`]
/// against local time. Every block a validator votes on passes through this, including one it
/// had already executed as the ancestor of another.
pub fn vote_verdict(timestamp: u64, parent: Option<u64>, interval: u64, now: u64) -> Option<bool> {
    if parent.is_some_and(|parent| timestamp < parent.saturating_add(interval)) {
        return Some(false);
    }
    timestamp_verdict(timestamp, now)
}

fn now_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn pk(key: &Key) -> Option<PublicKey> {
    dec::<PublicKey>(key)
}

impl<
        E: Clock + Spawner,
        BS: Sender<PublicKey = PublicKey>,
        TS: Sender<PublicKey = PublicKey>,
        CS: Sender<PublicKey = PublicKey>,
    > App<E, BS, TS, CS>
{
    /// The application and the mailbox it is reached by.
    pub fn new(
        context: E,
        config: Config,
        block_sender: BS,
        tx_sender: TS,
        ceremony_sender: CS,
    ) -> (Self, Mailbox) {
        let (sender, inbox) = mpsc::unbounded_channel();
        let mailbox = Mailbox(sender);
        let genesis = Arc::new(config.genesis.clone());
        let genesis_digest = genesis_digest(&genesis.config.chain_id);
        let me = key_of(&config.key.public_key());
        let set =
            dkg::set_of(&genesis.registry.term().set).expect("the first term's set is of keys");
        let sharing = genesis
            .sharing(0)
            .expect("the genesis holds the first term's output");
        let scheme = Scheme::signer(CONSENSUS_NAMESPACE, set, sharing, config.share.clone())
            .expect("the share belongs to a validator of the first term");
        let app = Self {
            context,
            me,
            mailbox: mailbox.clone(),
            inbox,
            block_sender,
            tx_sender,
            ceremony_sender,
            blocks: BTreeMap::new(),
            executed: BTreeMap::new(),
            genesis_digest,
            seeds: BTreeMap::new(),
            schemes: BTreeMap::from([(0, scheme)]),
            shares: BTreeMap::from([(0, config.share.clone())]),
            counted: BTreeMap::new(),
            uncounted: BTreeMap::new(),
            verified: BTreeSet::new(),
            proposals: BTreeMap::new(),
            verifying: Vec::new(),
            finalizing: Vec::new(),
            finalized: genesis_digest,
            finalized_height: genesis.head.height,
            requested: BTreeMap::new(),
            party: None,
            ceremony_logs: BTreeMap::new(),
            log_sent: false,
            book: None,
            handoff_sent: false,
            delays: BTreeMap::new(),
            switched: 0,
            genesis,
            config,
        };
        (app, mailbox)
    }

    /// The first term's scheme, for the engine the validator starts with.
    pub fn first_scheme(&self) -> Scheme {
        self.schemes[&0].clone()
    }

    /// Run until the mailbox closes.
    pub async fn run(mut self) {
        loop {
            select! {
                msg = self.inbox.recv() => {
                    let Some(msg) = msg else { break };
                    self.on(msg);
                    // Take what else has arrived before working: a burst of transactions is one step.
                    while let Ok(msg) = self.inbox.try_recv() {
                        self.on(msg);
                    }
                },
                _ = self.context.sleep(Duration::from_millis(5)) => {},
            }
            self.retry();
        }
    }

    fn on(&mut self, msg: Msg) {
        match msg {
            Msg::Propose { context, response } => {
                self.proposals
                    .insert(context.round.epoch().get(), (context, response));
            }
            Msg::Verify {
                context,
                payload,
                response,
            } => self.verifying.push((context, payload, response)),
            Msg::Broadcast { payload } => {
                if let Some(block) = self.blocks.get(&payload) {
                    let mut wire = vec![WIRE_BLOCK];
                    wire.extend_from_slice(&block.encode());
                    let _ = self
                        .block_sender
                        .send(Recipients::All, Bytes::from(wire), true);
                }
            }
            Msg::Report(activity) => self.report(*activity),
            Msg::Wire { from, bytes } => self.wire(from, &bytes),
            Msg::Tx { bytes, gossip } => {
                if let Some(tx) = Tx::decode(&bytes) {
                    if self.admit(tx) && gossip {
                        let _ = self
                            .tx_sender
                            .send(Recipients::All, Bytes::from(bytes), false);
                    }
                }
            }
            Msg::Ceremony { from, bytes } => {
                if let Some(wire) = Wire::decode(&bytes) {
                    self.ceremony_wire(key_of(&from), wire);
                }
            }
        }
    }

    fn admit(&mut self, tx: Tx) -> bool {
        let id = tx.id();
        if self.verified.contains(&id) || !tx.verify(&self.genesis.config.chain_id) {
            return false;
        }
        if tx.call.counted() {
            let state = self.finalized_state();
            if tx.nonce < state.next_nonce(&tx.signer, &tx.call) {
                return false;
            }
            let account = matches!(tx.call, Call::Kernel(_) | Call::Enter { .. });
            let queue = self.counted.entry((tx.signer, account)).or_default();
            if queue.len() >= MAX_MEMPOOL_PER_SIGNER || queue.contains_key(&tx.nonce) {
                return false;
            }
            queue.insert(tx.nonce, tx);
        } else {
            if tx.nonce != 0 {
                return false;
            }
            self.uncounted.insert(id, (tx, self.finalized_height));
        }
        if self.verified.len() > 200_000 {
            self.verified.clear();
        }
        self.verified.insert(id);
        true
    }

    /// Sign a call with this validator's identity key and put it in the mempool and on the wire.
    fn send_own(&mut self, call: Call) {
        let state = self.finalized_state();
        let nonce = if call.counted() {
            state.next_nonce(&self.me, &call)
        } else {
            0
        };
        let tx = Tx::sign(&state.config.chain_id, &self.config.key, nonce, call);
        let bytes = tx.encode();
        if self.admit(tx) {
            let _ = self
                .tx_sender
                .send(Recipients::All, Bytes::from(bytes), false);
        }
    }

    fn wire(&mut self, from: PublicKey, bytes: &[u8]) {
        match bytes.split_first() {
            Some((&WIRE_BLOCK, rest)) => {
                if let Some(block) = Block::decode(rest) {
                    let digest = block.digest();
                    self.requested.remove(&digest);
                    self.blocks.entry(digest).or_insert_with(|| Arc::new(block));
                }
            }
            Some((&WIRE_REQUEST, rest)) => {
                let Some(digest) = dec::<Digest>(rest) else {
                    return;
                };
                if let Some(block) = self.blocks.get(&digest) {
                    let mut wire = vec![WIRE_BLOCK];
                    wire.extend_from_slice(&block.encode());
                    let _ = self
                        .block_sender
                        .send(Recipients::One(from), Bytes::from(wire), false);
                }
            }
            _ => {}
        }
    }

    fn report(&mut self, activity: Activity<Scheme, Digest>) {
        match activity {
            Activity::Notarization(n) => {
                let seed = n.seed();
                self.seeds.insert(seed_id(&seed), seed);
            }
            Activity::Nullification(n) => {
                if let Some(certificate) = n.certificate.get() {
                    let seed = Seed::new(n.round, certificate.seed_signature);
                    self.seeds.insert(seed_id(&seed), seed);
                }
            }
            Activity::Finalization(f) => {
                let seed = f.seed();
                self.seeds.insert(seed_id(&seed), seed);
                self.finalizing
                    .push((f.proposal.payload, f.encode().to_vec()));
            }
            _ => {}
        }
    }

    fn finalized_state(&self) -> Arc<Chain> {
        self.state_of(&self.finalized)
            .unwrap_or_else(|| self.genesis.clone())
    }

    fn state_of(&self, digest: &Digest) -> Option<Arc<Chain>> {
        if *digest == self.genesis_digest {
            return Some(self.genesis.clone());
        }
        self.executed.get(digest).map(|e| e.chain.clone())
    }

    fn request(&mut self, digest: Digest) {
        let now = self.context.current();
        let due = self.requested.get(&digest).is_none_or(|at| {
            now.duration_since(*at).unwrap_or_default() > Duration::from_millis(200)
        });
        if due {
            self.requested.insert(digest, now);
            let mut wire = vec![WIRE_REQUEST];
            wire.extend_from_slice(&digest.encode());
            let _ = self
                .block_sender
                .send(Recipients::All, Bytes::from(wire), false);
        }
    }

    /// The scheme of a term, made from the state's ceremony output if this validator has none.
    fn ensure_scheme(&mut self, term: u64, chain: &Chain) {
        if self.schemes.contains_key(&term) {
            return;
        }
        let Some(sharing) = chain.sharing(term) else {
            return;
        };
        let Some(set) = chain
            .registry
            .terms
            .iter()
            .find(|t| t.number == term)
            .and_then(|t| dkg::set_of(&t.set))
        else {
            return;
        };
        let scheme = match self.shares.get(&term) {
            Some(share) => Scheme::signer(
                CONSENSUS_NAMESPACE,
                set.clone(),
                sharing.clone(),
                share.clone(),
            ),
            None => None,
        };
        let scheme = scheme.unwrap_or_else(|| Scheme::verifier(CONSENSUS_NAMESPACE, set, sharing));
        self.schemes.insert(term, scheme);
    }

    fn run_block(&mut self, parent: &Chain, block: &Block) -> Result<(Chain, Outcome), String> {
        for term in parent
            .registry
            .terms
            .iter()
            .map(|t| t.number)
            .collect::<Vec<_>>()
        {
            self.ensure_scheme(term, parent);
        }
        let checks = AppChecks {
            chain_id: parent.config.chain_id,
            seeds: &self.seeds,
            schemes: &self.schemes,
            verified: &self.verified,
        };
        let began = std::time::Instant::now();
        let result = parent.execute(block, &checks);
        let took = began.elapsed();
        if took > Duration::from_millis(100) {
            warn!(
                height = block.height,
                txs = block.txs.len(),
                ms = took.as_millis() as u64,
                "a block was slow to execute"
            );
        }
        result
    }

    /// The state after `digest`, executing its ancestors if they are here. None while a block is missing.
    fn ensure(&mut self, digest: Digest) -> Result<Option<Arc<Chain>>, String> {
        let mut chain = Vec::new();
        let mut at = digest;
        let mut state = loop {
            if let Some(state) = self.state_of(&at) {
                break state;
            }
            let Some(block) = self.blocks.get(&at).cloned() else {
                self.request(at);
                return Ok(None);
            };
            at = block.parent;
            chain.push(block);
        };
        for block in chain.into_iter().rev() {
            let (next, outcome) = self.run_block(&state, &block)?;
            if next.root() != block.state_root {
                return Err(format!("state root differs at height {}", block.height));
            }
            state = Arc::new(next);
            self.executed.insert(
                block.digest(),
                Executed {
                    block,
                    chain: state.clone(),
                    outcome: Arc::new(outcome),
                },
            );
        }
        Ok(Some(state))
    }

    fn retry(&mut self) {
        self.try_propose();
        let pending = std::mem::take(&mut self.verifying);
        for (context, payload, response) in pending {
            if response.is_closed() {
                continue;
            }
            match self.check(&context, payload) {
                Some(verdict) => {
                    if !verdict {
                        warn!(view = context.round.view().get(), "refused a block");
                    }
                    let _ = response.send(verdict);
                }
                None => self.verifying.push((context, payload, response)),
            }
        }
        self.finalize();
    }

    /// Whether `payload` is a valid block in `context`. None while that cannot be decided yet.
    fn check(&mut self, context: &Context<Digest, PublicKey>, payload: Digest) -> Option<bool> {
        let (term, view) = (context.round.epoch().get(), context.round.view().get());
        let fits = |block: &Block| {
            block.term == term
                && block.view == view
                && block.parent == context.parent.1
                && block.parent_view == context.parent.0.get()
                && block.leader == key_of(&context.leader)
        };
        // One path for every block, whether or not it was already run as another block's
        // ancestor: having run says its state follows, not that it may be voted for now.
        let ran = self.executed.get(&payload).map(|done| done.block.clone());
        let Some(block) = ran.clone().or_else(|| self.blocks.get(&payload).cloned()) else {
            self.request(payload);
            return None;
        };
        if !fits(&block) {
            return Some(false);
        }
        let parent = match self.ensure(block.parent) {
            Ok(Some(parent)) => parent,
            Ok(None) => return None,
            Err(why) => {
                warn!(why, "the parent chain does not execute");
                return Some(false);
            }
        };
        let first = parent.head.height == self.genesis.head.height;
        let interval = self.config.block_interval.as_millis() as u64;
        match vote_verdict(
            block.timestamp,
            (!first).then_some(parent.head.time_ms),
            interval,
            now_ms(self.context.current()),
        ) {
            Some(true) => {}
            other => return other,
        }
        if ran.is_some() {
            return Some(true);
        }
        match self.run_block(&parent, &block) {
            Ok((next, outcome)) if next.root() == block.state_root => {
                self.executed.insert(
                    payload,
                    Executed {
                        block,
                        chain: Arc::new(next),
                        outcome: Arc::new(outcome),
                    },
                );
                Some(true)
            }
            Ok(_) => {
                warn!(height = block.height, "the state root differs");
                Some(false)
            }
            Err(why) => {
                warn!(why, "the block does not execute");
                Some(false)
            }
        }
    }

    /// The transactions a block on `parent` would carry: each signer's counted ones in order from
    /// its next nonce, then the uncounted, each lane up to its space.
    fn pick(&self, parent: &Chain) -> Vec<Tx> {
        let params = parent.params();
        let (mut general, mut play, mut chain) = (
            params.general_lane as usize,
            params.play_lane as usize,
            CHAIN_LANE,
        );
        let mut room = |tx: &Tx| {
            let left = match tx.call.lane() {
                Lane::General => &mut general,
                Lane::Play => &mut play,
                Lane::Chain => &mut chain,
            };
            if *left == 0 {
                return false;
            }
            *left -= 1;
            true
        };
        let mut txs = Vec::new();
        for ((signer, _), queue) in &self.counted {
            let Some(first) = queue.values().next() else {
                continue;
            };
            let mut nonce = parent.next_nonce(signer, &first.call);
            while let Some(tx) = queue.get(&nonce) {
                if !room(tx) {
                    break;
                }
                txs.push(tx.clone());
                nonce += 1;
            }
        }
        // A seat's actions carry a sequence number the table layer wants rising, so they go in
        // that order; everything else that is uncounted is in no order.
        let mut uncounted: Vec<&Tx> = self.uncounted.values().map(|(tx, _)| tx).collect();
        uncounted.sort_by_key(|tx| match &tx.call {
            Call::Play(mine_table::PlayCall::Act { seq, .. }) => (tx.signer, *seq),
            _ => (tx.signer, 0),
        });
        for tx in uncounted {
            if room(tx) {
                txs.push(tx.clone());
            }
        }
        txs
    }

    fn try_propose(&mut self) {
        for term in self.proposals.keys().copied().collect::<Vec<_>>() {
            if let Some((context, response)) = self.proposals.remove(&term) {
                self.propose(context, response);
            }
        }
    }

    fn propose(&mut self, context: Context<Digest, PublicKey>, response: oneshot::Sender<Digest>) {
        if response.is_closed() {
            return;
        }
        let (term, view) = (context.round.epoch().get(), context.round.view().get());
        let parent = match self.ensure(context.parent.1) {
            Ok(Some(parent)) => parent,
            Ok(None) => {
                self.proposals
                    .insert(context.round.epoch().get(), (context, response));
                return;
            }
            Err(why) => {
                warn!(why, "cannot build on the parent");
                return;
            }
        };
        let height = parent.head.height + 1;
        if parent.term_at(height) != term {
            // The term is over: its engine has nothing more to propose.
            return;
        }
        let now = now_ms(self.context.current());
        let first = parent.head.height == self.genesis.head.height;
        let earliest = if first {
            0
        } else {
            parent.head.time_ms + self.config.block_interval.as_millis() as u64
        };
        let seeds: Option<Vec<Seed>> = parent
            .seeds_wanted(term, view)
            .iter()
            .map(|id| self.seeds.get(id).cloned())
            .collect();
        let (Some(seeds), true) = (seeds, now >= earliest) else {
            self.proposals
                .insert(context.round.epoch().get(), (context, response));
            return;
        };
        let mut block = Block {
            parent: context.parent.1,
            height,
            term,
            view,
            parent_view: context.parent.0.get(),
            timestamp: now.max(parent.head.time_ms + 1),
            leader: self.me,
            seeds,
            state_root: [0; 32],
            txs: self.pick(&parent),
        };
        let (next, outcome) = match self.run_block(&parent, &block) {
            Ok(done) => done,
            Err(why) => {
                // The last block of a term waits for its handoff; anything else is a fault here.
                debug!(why, height, "my own block does not execute yet");
                self.proposals
                    .insert(context.round.epoch().get(), (context, response));
                return;
            }
        };
        block.state_root = next.root();
        let digest = block.digest();
        let block = Arc::new(block);
        self.blocks.insert(digest, block.clone());
        self.executed.insert(
            digest,
            Executed {
                block,
                chain: Arc::new(next),
                outcome: Arc::new(outcome),
            },
        );
        debug!(view, "proposed");
        let _ = response.send(digest);
    }

    fn finalize(&mut self) {
        while let Some((digest, certificate)) = self.finalizing.first().cloned() {
            match self.ensure(digest) {
                Ok(Some(_)) => {}
                Ok(None) => return,
                Err(why) => panic!("a finalized block does not execute here: {why}"),
            }
            self.finalizing.remove(0);
            let mut chain = Vec::new();
            let mut at = digest;
            while at != self.finalized && at != self.genesis_digest {
                let Some(done) = self.executed.get(&at) else {
                    break;
                };
                if done.block.height <= self.finalized_height {
                    break;
                }
                chain.push(at);
                at = done.block.parent;
            }
            for at in chain.into_iter().rev() {
                let done = &self.executed[&at];
                let (block, state, outcome) =
                    (done.block.clone(), done.chain.clone(), done.outcome.clone());
                let before = self.finalized_state();
                self.config.sink.publish(Published {
                    block: block.clone(),
                    digest: at,
                    // Ancestors are final through the tip's certificate and carry none of their own.
                    certificate: (at == digest).then(|| certificate.clone()),
                    chain: state.clone(),
                    outcome: outcome.clone(),
                });
                self.finalized = at;
                self.finalized_height = block.height;
                if block.height.is_multiple_of(50) {
                    info!(
                        height = block.height,
                        term = block.term,
                        view = block.view,
                        "finalized"
                    );
                }
                self.after_final(&before, &block, &state, &outcome, at);
            }
            self.prune();
        }
    }

    fn prune(&mut self) {
        let state = self.finalized_state();
        self.counted.retain(|(signer, _), queue| {
            let next = queue
                .values()
                .next()
                .map(|tx| state.next_nonce(signer, &tx.call));
            if let Some(next) = next {
                queue.retain(|nonce, _| *nonce >= next);
            }
            !queue.is_empty()
        });
        let floor = self.finalized_height;
        self.uncounted
            .retain(|_, (_, at)| *at + UNCOUNTED_LIFE > floor);
        let finalized = self.finalized;
        self.executed
            .retain(|digest, done| done.block.height > floor || *digest == finalized);
        self.blocks
            .retain(|digest, block| block.height + KEPT_BLOCKS > floor || *digest == finalized);
        if self.seeds.len() > 256 {
            let cut = *self
                .seeds
                .keys()
                .nth(self.seeds.len() - 256)
                .expect("more than 256 seeds");
            self.seeds = self.seeds.split_off(&cut);
        }
    }

    /// This validator's duties after a block is final: drop what the block carried from the
    /// mempool, answer the delay, deal and sign in a ceremony, and start the next term.
    fn after_final(
        &mut self,
        before: &Chain,
        block: &Block,
        state: &Arc<Chain>,
        outcome: &Outcome,
        digest: Digest,
    ) {
        for tx in &block.txs {
            if !tx.call.counted() {
                self.uncounted.remove(&tx.id());
            }
        }
        self.delay_duty(state);
        self.ceremony_duty(before, block, state, outcome);
        self.handoff_duty(state);
        // The block that ends a term: the next term's engine starts on it.
        let latest = state.registry.term().clone();
        if latest.start_height == block.height + 1 && self.switched < latest.number {
            self.switched = latest.number;
            self.ensure_scheme(latest.number, state);
            if let Some(scheme) = self.schemes.get(&latest.number).cloned() {
                info!(
                    term = latest.number,
                    height = block.height,
                    signer = self.shares.contains_key(&latest.number),
                    "the term ends; the next begins"
                );
                let _ = self.config.switch.send(Switch {
                    term: latest.number,
                    scheme,
                    floor: digest,
                    set: latest.set.clone(),
                });
            }
            self.book = None;
            self.handoff_sent = false;
        }
    }

    /// Compute the delay for rounds that wait for one. The validator a round falls to computes
    /// at once; the others only if the round still waits ten blocks later.
    fn delay_duty(&mut self, state: &Chain) {
        let wanted = state.tables.delays_wanted();
        let live: BTreeSet<(u64, u32)> = wanted.iter().map(|(t, r, _)| (*t, *r)).collect();
        self.delays.retain(|k, _| live.contains(k));
        let set = &state.registry.term_at(state.head.height).set;
        for (table, round, input) in wanted {
            let (seen, started) = *self
                .delays
                .entry((table, round))
                .or_insert((state.head.height, false));
            let mine = set.get(((table + round as u64) % set.len().max(1) as u64) as usize)
                == Some(&self.me);
            if started || !(mine || state.head.height >= seen + 10) {
                continue;
            }
            self.delays.insert((table, round), (seen, true));
            let steps = state.config.node.delay_steps;
            let (key, chain_id, mailbox) = (
                self.config.key.clone(),
                state.config.chain_id,
                self.mailbox.clone(),
            );
            std::thread::spawn(move || {
                let out = HashDelay { steps }.eval(&input);
                let tx = Tx::sign(
                    &chain_id,
                    &key,
                    0,
                    Call::Delay {
                        table,
                        round,
                        value: out.value,
                        proof: out.proof,
                    },
                );
                mailbox.submit(tx.encode());
            });
        }
    }

    fn send_ceremony(&mut self, to: Option<&Key>, wire: &Wire) {
        let recipients = match to.and_then(pk) {
            Some(to) => Recipients::One(to),
            None if to.is_some() => return,
            None => Recipients::All,
        };
        let _ = self
            .ceremony_sender
            .send(recipients, Bytes::from(wire.encode()), true);
    }

    fn ceremony_wire(&mut self, from: Key, wire: Wire) {
        match &wire {
            Wire::Dealing { .. } | Wire::Ack { .. } => {
                let reply = self
                    .party
                    .as_mut()
                    .and_then(|party| party.receive(&from, &wire));
                match reply {
                    // This validator's acknowledgement of its own dealing never touches the
                    // network, which delivers nothing to oneself.
                    Some(reply) if from == self.me => {
                        if let Some(party) = self.party.as_mut() {
                            party.receive(&from, &reply);
                        }
                    }
                    Some(reply) => self.send_ceremony(Some(&from), &reply),
                    None => {}
                }
            }
            Wire::HandoffSig { .. } => {
                if let Some(book) = self.book.as_mut() {
                    book.receive(&from, &wire);
                }
            }
        }
    }

    fn ceremony_duty(&mut self, before: &Chain, block: &Block, state: &Chain, outcome: &Outcome) {
        if let Some(c) = &state.ceremony {
            let fresh = self.party.as_ref().is_none_or(|p| p.round() != c.round);
            if fresh {
                self.party = None;
                self.log_sent = false;
                if c.dealers.contains(&self.me) || c.players.contains(&self.me) {
                    if let Some(info) = state.ceremony_info() {
                        let share = match c.kind {
                            mine_registry::registry::Kind::Reshare => {
                                self.shares.get(&state.head.term).cloned()
                            }
                            _ => None,
                        };
                        info!(round = c.round, "a key ceremony opened; dealing");
                        self.party = Some(Party::join(
                            &state.config.chain_id,
                            c.round,
                            info,
                            &self.config.key,
                            share,
                            &c.dealers,
                            &c.players,
                        ));
                    }
                }
            }
            self.ceremony_logs = c.logs.clone();
            // Dealings are sent when the round opens and again every ten blocks until this
            // dealer's log is in, so a peer that was a block behind still gets its dealing.
            let since = state.head.height - c.opened;
            let dealings: Vec<(Key, Wire)> = match &self.party {
                Some(party) if party.dealing() && since.is_multiple_of(10) => {
                    party.dealings().to_vec()
                }
                _ => Vec::new(),
            };
            for (to, wire) in dealings {
                if to == self.me {
                    let me = self.me;
                    self.ceremony_wire(me, wire);
                } else {
                    self.send_ceremony(Some(&to), &wire);
                }
            }
            // This dealer closes its part when every player has acknowledged, or halfway to the
            // deadline with whoever has.
            let halfway = c.opened + (c.deadline - c.opened) / 2;
            let close = self
                .party
                .as_ref()
                .is_some_and(|p| p.all_acked() || (p.dealing() && state.head.height >= halfway));
            let mine_in = c.logs.contains_key(&self.me);
            if (close || self.log_sent) && !mine_in && (since.is_multiple_of(5) || !self.log_sent) {
                if let Some(log) = self.party.as_mut().and_then(Party::log) {
                    self.log_sent = true;
                    self.send_own(Call::DealerLog {
                        round: c.round,
                        log,
                    });
                }
            }
            return;
        }
        // The ceremony this validator was in has concluded in this block.
        let Some(party) = self.party.take() else {
            return;
        };
        let closed = outcome
            .notes
            .iter()
            .any(|n| matches!(n, Note::CeremonyClosed { round, .. } if *round == party.round()));
        if !closed || before.ceremony.is_none() {
            return;
        }
        let mut logs = std::mem::take(&mut self.ceremony_logs);
        for (tx, receipt) in block.txs.iter().zip(&outcome.receipts) {
            if let (Call::DealerLog { round, log }, true) = (&tx.call, receipt.ok) {
                if *round == party.round() {
                    logs.insert(tx.signer, log.clone());
                }
            }
        }
        let latest = state.registry.term();
        match party.finish(&logs) {
            Some((output, share))
                if latest.number > state.head.term
                    && dkg::group_key(output.public()) == latest.key =>
            {
                info!(
                    term = latest.number,
                    "the ceremony gave this validator its share of the new key"
                );
                self.shares.insert(latest.number, share);
            }
            Some(_) => info!("the ceremony's key was not taken up"),
            None => warn!("the ceremony gave this validator no share"),
        }
    }

    fn handoff_duty(&mut self, state: &Chain) {
        let latest = state.registry.term();
        if latest.number <= state.head.term || latest.handoff.is_some() {
            return;
        }
        if self.book.as_ref().is_none_or(|b| b.term() != latest.number) {
            let Some(old) = state.sharing(state.head.term) else {
                return;
            };
            self.book = Some(HandoffBook::new(
                state.config.chain_id,
                latest.number,
                latest.start_height - 1,
                latest.key.clone(),
                latest.set.clone(),
                old,
            ));
            self.handoff_sent = false;
        }
        let Some(book) = self.book.as_mut() else {
            return;
        };
        // Sign, and say so again every few blocks until the handoff is stored.
        let wire = book.sign(&self.config.key, self.shares.get(&state.head.term));
        let me = self.me;
        book.receive(&me, &wire);
        if state.head.height.is_multiple_of(3) || !self.handoff_sent {
            self.send_ceremony(None, &wire);
        }
        let old_key = state.registry.term_at(state.head.height).key.clone();
        let done = self
            .book
            .as_ref()
            .and_then(|b| b.assemble(state.head.term, &old_key));
        if let Some(handoff) = done {
            if !self.handoff_sent || state.head.height.is_multiple_of(5) {
                self.handoff_sent = true;
                info!(
                    term = latest.number,
                    "the handoff is signed; sending it to the chain"
                );
                self.send_own(Call::Handoff(handoff.encode()));
            }
        }
    }
}

/// Forward a channel of the network into the inbox.
pub fn pump<E: Spawner, R: Receiver<PublicKey = PublicKey>>(
    context: E,
    mut receiver: R,
    mailbox: Mailbox,
    wrap: fn(PublicKey, Bytes) -> Msg,
) {
    context.spawn(move |_| async move {
        while let Ok((from, bytes)) = receiver.recv().await {
            if mailbox.0.send(wrap(from, bytes.into())).is_err() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{timestamp_verdict, vote_verdict};

    #[test]
    fn a_block_is_voted_for_only_in_its_time_however_it_reached_the_validator() {
        let now = 1_800_000_000_000;
        // Too soon after its parent.
        assert_eq!(vote_verdict(now, Some(now - 100), 200, now), Some(false));
        assert_eq!(vote_verdict(now, Some(now - 200), 200, now), Some(true));
        // From the future, whatever its parent's time.
        assert_eq!(
            vote_verdict(now + 3_600_000, Some(now - 200), 200, now),
            Some(false)
        );
        assert_eq!(vote_verdict(now + 2_000, Some(now - 200), 200, now), None);
        // The first block has no parent to follow.
        assert_eq!(vote_verdict(now, None, 200, now), Some(true));
        assert_eq!(vote_verdict(now + 60_000, None, 200, now), Some(false));
    }

    #[test]
    fn a_block_from_the_future_is_waited_for_briefly_and_then_refused() {
        let now = 1_800_000_000_000;
        assert_eq!(timestamp_verdict(now - 60_000, now), Some(true));
        assert_eq!(timestamp_verdict(now + 500, now), Some(true));
        assert_eq!(timestamp_verdict(now + 501, now), None);
        assert_eq!(timestamp_verdict(now + 5_000, now), None);
        assert_eq!(timestamp_verdict(now + 5_001, now), Some(false));
        assert_eq!(timestamp_verdict(now + 86_400_000, now), Some(false));
        assert_eq!(timestamp_verdict(u64::MAX, u64::MAX - 1), Some(true));
    }
}
