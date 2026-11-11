//! The application consensus drives: it builds blocks, checks other validators' blocks by
//! executing them, and hands finalized blocks to the gateway. One task owns all of it.
use crate::{
    gateway::{Hub, Published},
    state::{Event, Params, State},
    types::{genesis_digest, Address, Block, Digest, Scheme, Seed, Tx},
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
use commonware_cryptography::ed25519::PublicKey;
use commonware_macros::select;
use commonware_p2p::{Receiver, Recipients, Sender};
use commonware_runtime::{Clock, Spawner};
use commonware_utils::channel::{mpsc, oneshot};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tracing::{debug, info, warn};

const WIRE_BLOCK: u8 = 0;
const WIRE_REQUEST: u8 = 1;
/// How far ahead of this validator's clock a block's timestamp may be.
const CLOCK_SLACK_MS: u64 = 500;
const MAX_MEMPOOL_PER_ACCOUNT: usize = 64;

pub enum Msg {
    Propose { context: Context<Digest, PublicKey>, response: oneshot::Sender<Digest> },
    Verify { context: Context<Digest, PublicKey>, payload: Digest, response: oneshot::Sender<bool> },
    Broadcast { payload: Digest },
    Report(Box<Activity<Scheme, Digest>>),
    Wire { from: PublicKey, bytes: Bytes },
    /// A transaction from a peer (`gossip` false) or from this validator's gateway.
    Tx { bytes: Vec<u8>, gossip: bool },
}

#[derive(Clone)]
pub struct Mailbox(pub mpsc::UnboundedSender<Msg>);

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
        let _ = self.0.send(Msg::Verify { context, payload, response });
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

pub struct Config {
    pub scheme: Scheme,
    pub params: Params,
    pub genesis: State,
    /// The least time between a block's timestamp and its child's.
    pub block_interval: Duration,
    pub hub: Arc<Hub>,
}

struct Executed {
    block: Arc<Block>,
    state: Arc<State>,
    events: Arc<Vec<Event>>,
}

pub struct App<E: Clock + Spawner, BS: Sender<PublicKey = PublicKey>, TS: Sender<PublicKey = PublicKey>> {
    context: E,
    config: Config,
    inbox: mpsc::UnboundedReceiver<Msg>,
    block_sender: BS,
    tx_sender: TS,
    blocks: BTreeMap<Digest, Arc<Block>>,
    executed: BTreeMap<Digest, Executed>,
    genesis: Arc<State>,
    seeds: BTreeMap<u64, Seed>,
    mempool: BTreeMap<Address, BTreeMap<u64, Tx>>,
    proposal: Option<(Context<Digest, PublicKey>, oneshot::Sender<Digest>)>,
    verifying: Vec<(Context<Digest, PublicKey>, Digest, oneshot::Sender<bool>)>,
    /// Finalized digests whose blocks are not all executed yet, oldest first.
    finalizing: Vec<(Digest, Vec<u8>)>,
    finalized: Digest,
    finalized_height: u64,
    requested: BTreeMap<Digest, SystemTime>,
}

fn now_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl<E: Clock + Spawner, BS: Sender<PublicKey = PublicKey>, TS: Sender<PublicKey = PublicKey>> App<E, BS, TS> {
    pub fn new(context: E, config: Config, block_sender: BS, tx_sender: TS) -> (Self, Mailbox) {
        let (sender, inbox) = mpsc::unbounded_channel();
        let genesis = Arc::new(config.genesis.clone());
        let app = Self {
            context,
            config,
            inbox,
            block_sender,
            tx_sender,
            blocks: BTreeMap::new(),
            executed: BTreeMap::new(),
            genesis,
            seeds: BTreeMap::new(),
            mempool: BTreeMap::new(),
            proposal: None,
            verifying: Vec::new(),
            finalizing: Vec::new(),
            finalized: genesis_digest(),
            finalized_height: 0,
            requested: BTreeMap::new(),
        };
        (app, Mailbox(sender))
    }

    pub async fn run(mut self) {
        loop {
            select! {
                msg = self.inbox.recv() => {
                    let Some(msg) = msg else { break };
                    self.on(msg);
                },
                _ = self.context.sleep(Duration::from_millis(5)) => {},
            }
            self.retry();
        }
    }

    fn on(&mut self, msg: Msg) {
        match msg {
            Msg::Propose { context, response } => self.proposal = Some((context, response)),
            Msg::Verify { context, payload, response } => self.verifying.push((context, payload, response)),
            Msg::Broadcast { payload } => {
                if let Some(block) = self.blocks.get(&payload) {
                    let mut wire = vec![WIRE_BLOCK];
                    wire.extend_from_slice(&block.encode());
                    let _ = self.block_sender.send(Recipients::All, Bytes::from(wire), true);
                }
            }
            Msg::Report(activity) => self.report(*activity),
            Msg::Wire { from, bytes } => self.wire(from, &bytes),
            Msg::Tx { bytes, gossip } => {
                if let Some(tx) = Tx::decode(&bytes) {
                    if self.admit(tx) && gossip {
                        let _ = self.tx_sender.send(Recipients::All, Bytes::from(bytes), false);
                    }
                }
            }
        }
    }

    fn admit(&mut self, tx: Tx) -> bool {
        let Some(next) = self.finalized_state().accounts.get(&tx.signer).map(|a| a.nonce) else { return false };
        if tx.nonce < next || !tx.verify() {
            return false;
        }
        let queue = self.mempool.entry(tx.signer).or_default();
        if queue.len() >= MAX_MEMPOOL_PER_ACCOUNT || queue.contains_key(&tx.nonce) {
            return false;
        }
        queue.insert(tx.nonce, tx);
        true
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
                let Some(digest) = crate::types::dec::<Digest>(rest) else { return };
                if let Some(block) = self.blocks.get(&digest) {
                    let mut wire = vec![WIRE_BLOCK];
                    wire.extend_from_slice(&block.encode());
                    let _ = self.block_sender.send(Recipients::One(from), Bytes::from(wire), false);
                }
            }
            _ => {}
        }
    }

    fn report(&mut self, activity: Activity<Scheme, Digest>) {
        match activity {
            Activity::Notarization(n) => {
                let seed = n.seed();
                self.seeds.insert(seed.round.view().get(), seed);
            }
            Activity::Nullification(n) => {
                if let Some(certificate) = n.certificate.get() {
                    self.seeds.insert(n.round.view().get(), Seed::new(n.round, certificate.seed_signature));
                }
            }
            Activity::Finalization(f) => {
                let seed = f.seed();
                self.seeds.insert(seed.round.view().get(), seed);
                self.finalizing.push((f.proposal.payload, f.encode().to_vec()));
            }
            _ => {}
        }
    }

    fn finalized_state(&self) -> Arc<State> {
        self.state_of(&self.finalized).unwrap_or_else(|| self.genesis.clone())
    }

    fn state_of(&self, digest: &Digest) -> Option<Arc<State>> {
        if *digest == genesis_digest() {
            return Some(self.genesis.clone());
        }
        self.executed.get(digest).map(|e| e.state.clone())
    }

    fn request(&mut self, digest: Digest) {
        let now = self.context.current();
        let due = self.requested.get(&digest).is_none_or(|at| now.duration_since(*at).unwrap_or_default() > Duration::from_millis(200));
        if due {
            self.requested.insert(digest, now);
            let mut wire = vec![WIRE_REQUEST];
            wire.extend_from_slice(&digest.encode());
            let _ = self.block_sender.send(Recipients::All, Bytes::from(wire), false);
        }
    }

    /// The state after `digest`, executing its ancestors if they are here. None while a block is missing.
    fn ensure(&mut self, digest: Digest) -> Result<Option<Arc<State>>, String> {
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
            let mut next = (*state).clone();
            let events = next.execute(&self.config.params, &block)?;
            if next.root() != block.state_root {
                return Err(format!("state root differs at height {}", block.height));
            }
            state = Arc::new(next);
            self.executed.insert(block.digest(), Executed { block, state: state.clone(), events: Arc::new(events) });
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
        if self.executed.contains_key(&payload) {
            let block = &self.executed[&payload].block;
            return Some(block.view == context.round.view().get() && block.parent == context.parent.1);
        }
        let Some(block) = self.blocks.get(&payload).cloned() else {
            self.request(payload);
            return None;
        };
        if block.view != context.round.view().get() || block.parent != context.parent.1 || block.parent_view != context.parent.0.get() {
            return Some(false);
        }
        if block.timestamp > now_ms(self.context.current()) + CLOCK_SLACK_MS {
            return None;
        }
        let parent = match self.ensure(block.parent) {
            Ok(Some(parent)) => parent,
            Ok(None) => return None,
            Err(why) => {
                warn!(why, "the parent chain does not execute");
                return Some(false);
            }
        };
        if block.timestamp < parent.timestamp + self.config.block_interval.as_millis() as u64 && parent.height > 0 {
            return Some(false);
        }
        for seed in &block.seeds {
            let known = self.seeds.get(&seed.round.view().get()) == Some(seed);
            if !known && !seed.verify(&self.config.scheme) {
                return Some(false);
            }
        }
        if !block.txs.iter().all(|tx| self.mempool.get(&tx.signer).and_then(|q| q.get(&tx.nonce)) == Some(tx) || tx.verify()) {
            return Some(false);
        }
        let mut next = (*parent).clone();
        let events = match next.execute(&self.config.params, &block) {
            Ok(events) => events,
            Err(why) => {
                warn!(why, "the block does not execute");
                return Some(false);
            }
        };
        if next.root() != block.state_root {
            warn!(height = block.height, "the state root differs");
            return Some(false);
        }
        self.executed.insert(payload, Executed { block, state: Arc::new(next), events: Arc::new(events) });
        Some(true)
    }

    fn try_propose(&mut self) {
        let Some((context, response)) = self.proposal.take() else { return };
        if response.is_closed() {
            return;
        }
        let view = context.round.view().get();
        let (parent_view, parent_digest) = (context.parent.0.get(), context.parent.1);
        let parent = match self.ensure(parent_digest) {
            Ok(Some(parent)) => parent,
            Ok(None) => {
                self.proposal = Some((context, response));
                return;
            }
            Err(why) => {
                warn!(why, "cannot build on the parent");
                return;
            }
        };
        let now = now_ms(self.context.current());
        let earliest = if parent.height == 0 { 0 } else { parent.timestamp + self.config.block_interval.as_millis() as u64 };
        let first = parent_view.max(1);
        let seeds: Option<Vec<Seed>> = (first..view).map(|v| self.seeds.get(&v).cloned()).collect();
        let (Some(seeds), true) = (seeds, now >= earliest) else {
            self.proposal = Some((context, response));
            return;
        };
        let mut txs = Vec::new();
        for (who, queue) in &self.mempool {
            let Some(account) = parent.accounts.get(who) else { continue };
            let mut nonce = account.nonce;
            while let Some(tx) = queue.get(&nonce) {
                if txs.len() >= crate::state::MAX_TXS_PER_BLOCK || nonce - account.nonce >= crate::state::MAX_TXS_PER_ACCOUNT as u64 {
                    break;
                }
                txs.push(tx.clone());
                nonce += 1;
            }
        }
        let mut block = Block { parent: parent_digest, height: parent.height + 1, view, parent_view, timestamp: now.max(parent.timestamp + 1), seeds, state_root: [0; 32], txs };
        let mut next = (*parent).clone();
        let events = match next.execute(&self.config.params, &block) {
            Ok(events) => events,
            Err(why) => {
                warn!(why, "my own block does not execute");
                return;
            }
        };
        block.state_root = next.root();
        let digest = block.digest();
        let block = Arc::new(block);
        self.blocks.insert(digest, block.clone());
        self.executed.insert(digest, Executed { block, state: Arc::new(next), events: Arc::new(events) });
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
            while at != self.finalized && at != genesis_digest() {
                let Some(done) = self.executed.get(&at) else { break };
                if done.block.height <= self.finalized_height {
                    break;
                }
                chain.push(at);
                at = done.block.parent;
            }
            for at in chain.into_iter().rev() {
                let done = &self.executed[&at];
                let tip = at == digest;
                self.config.hub.publish(Published {
                    block: done.block.clone(),
                    digest: at,
                    // Ancestors are final through the tip's certificate and carry none of their own.
                    certificate: tip.then(|| certificate.clone()),
                    state: done.state.clone(),
                    events: done.events.clone(),
                });
                self.finalized = at;
                self.finalized_height = done.block.height;
                if done.block.height % 50 == 0 {
                    info!(height = done.block.height, view = done.block.view, "finalized");
                }
            }
            self.prune();
        }
    }

    fn prune(&mut self) {
        let state = self.finalized_state();
        self.mempool.retain(|who, queue| {
            let next = state.accounts.get(who).map_or(u64::MAX, |a| a.nonce);
            queue.retain(|nonce, _| *nonce >= next);
            !queue.is_empty()
        });
        let floor = self.finalized_height;
        let finalized = self.finalized;
        self.executed.retain(|digest, done| done.block.height > floor || *digest == finalized);
        let view = state.view;
        self.seeds.retain(|v, _| *v + 64 >= view);
    }
}

/// Forward the block channel into the inbox.
pub fn pump_blocks<E: Spawner, R: Receiver<PublicKey = PublicKey>>(context: E, mut receiver: R, mailbox: Mailbox) {
    context.spawn(move |_| async move {
        while let Ok((from, bytes)) = receiver.recv().await {
            if mailbox.0.send(Msg::Wire { from, bytes: bytes.into() }).is_err() {
                break;
            }
        }
    });
}

/// Forward the transaction channel into the inbox.
pub fn pump_txs<E: Spawner, R: Receiver<PublicKey = PublicKey>>(context: E, mut receiver: R, mailbox: Mailbox) {
    context.spawn(move |_| async move {
        while let Ok((_, bytes)) = receiver.recv().await {
            let bytes: Bytes = bytes.into();
            if mailbox.0.send(Msg::Tx { bytes: bytes.to_vec(), gossip: false }).is_err() {
                break;
            }
        }
    });
}

