//! Tests of what makes a validator durable: the state as bytes, a snapshot and how it is
//! believed, the disk, the key store, and the application itself stopping, starting again and
//! syncing from a peer. Each test names the rule it holds.
//!
//! The last tests run the consensus application (`app.rs`) for real, several of them in one
//! process on the library's deterministic runtime, with this file standing in for the
//! consensus engine: it asks a leader for a block, has the others verify it, and reports the
//! finalization, signed with the validators' real shares. Messages between applications pass
//! through this file, so a test can stop a validator, start it again on its disk, or answer it
//! with a lie.
use commonware_actor::{Feedback, Unreliable};
use commonware_codec::Encode;
use commonware_consensus::{
    simplex::{
        types::{Activity, Context, Finalization, Finalize, Nullification, Nullify, Proposal},
        Floor,
    },
    types::{Epoch, Round, View},
};
use commonware_cryptography::{
    bls12381::{
        dkg::feldman_desmedt::deal,
        primitives::{sharing::Mode, variant::MinSig},
    },
    ed25519::{self, PublicKey},
    Signer as _,
};
use commonware_macros::select;
use commonware_p2p::{CheckedSender, LimitedSender, Recipients};
use commonware_parallel::Sequential;
use commonware_runtime::{deterministic, Clock, Handle, IoBufs, Runner, Spawner, Supervisor};
use commonware_utils::{
    channel::{mpsc, oneshot},
    non_empty, N3f1,
};
use mine_core::Hash;
use mine_kernel::{AccountId, Asset, Lobby, TxBody, MINE};
use mine_node::{
    app::{self, App, Durable, Mailbox, Msg, Published, Sink, Switch},
    exec::Chain,
    keystore::{read_key_file, KeyStore},
    local::Local,
    sim::{commit_of, lantern_call, secret_of, Sim, TxOnly},
    snapshot::{Snapshot, SnapshotError},
    store::Store,
    sync::{self, KEPT_BLOCKS, SYNC_GAP},
    types::{key_of, Block, Call, Digest, Key, Scheme, Tx},
};
use mine_table::{link_at, PlayCall, Stage};
use rand::{rngs::StdRng, SeedableRng};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

fn local(validators: usize) -> Local {
    Local {
        validators,
        players: 24,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

/// A directory of this test's own under the build's, emptied.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The first term's validators as signers, by identity key.
fn signers(local: &Local) -> BTreeMap<Key, Scheme> {
    let (output, shares) = local.deal();
    let ns = mine_node::types::consensus_namespace_for(&local.genesis().chain_id());
    shares
        .into_iter()
        .map(|(key, share)| {
            let scheme = Scheme::signer(
                &ns,
                local.validator_set(),
                output.public().clone(),
                share,
            )
            .unwrap();
            (key_of(&key), scheme)
        })
        .collect()
}

/// A finalization of `block` by the given signers.
fn certify<'a>(
    signers: impl Iterator<Item = &'a Scheme>,
    block: &Block,
) -> Finalization<Scheme, Digest> {
    let signers: Vec<&Scheme> = signers.collect();
    let round = Round::new(Epoch::new(block.term), View::new(block.view));
    let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
    let votes: Vec<Finalize<Scheme, Digest>> = signers
        .iter()
        .map(|s| Finalize::sign(*s, proposal.clone()).unwrap())
        .collect();
    Finalization::from_finalizes(signers[0], non_empty![@&votes], &Sequential)
        .expect("a quorum certifies")
}

/// Eight players seated at the lowest tier, the heat a few blocks in. Returns the table.
fn seated(sim: &mut Sim, keys: &[ed25519::PrivateKey]) -> u64 {
    let calls = keys.iter().map(|k| (k, sim.enter(k, 0, 0))).collect();
    let txs = sim.sign(calls);
    sim.block(200, txs);
    for _ in 0..400 {
        sim.block(200, Vec::new());
        if let Some(table) = sim.table_of(&keys[0]) {
            return table;
        }
    }
    panic!("nobody was seated");
}

/// What every seat would send next at `table`, as the simulator's own `play_out` does it.
fn heat_calls<'a>(
    chain: &Chain,
    table: u64,
    keys: &'a [ed25519::PrivateKey],
    sent: &mut (Option<u32>, Option<u32>, u64),
) -> Vec<(&'a ed25519::PrivateKey, Call)> {
    const SPOTS: [&str; 4] = ["dozen-1", "dozen-2", "dozen-3", "low"];
    let Some(t) = chain.tables.table(table) else {
        return Vec::new();
    };
    let by_key: BTreeMap<Key, &ed25519::PrivateKey> =
        keys.iter().map(|k| (key_of(&k.public_key()), k)).collect();
    let mut calls = Vec::new();
    match t.stage {
        Stage::Play | Stage::Reveal { .. } => {
            for (seat, s) in t.seats.iter().enumerate() {
                // A lantern on a spot, sealed and then revealed, as the app's Roulette sends them.
                let key = by_key[&s.key.0];
                if let Some(call) = lantern_call(chain, key, 0, table, SPOTS[seat % 4], sent.2 + 1)
                {
                    sent.2 += 1;
                    calls.push((key, call));
                }
            }
        }
        Stage::Opening { round, .. } if sent.1 != Some(round) => {
            sent.1 = Some(round);
            for s in &t.seats {
                let key = by_key[&s.key.0];
                let link = link_at(&secret_of(key, 0), round).unwrap();
                calls.push((key, Call::Play(PlayCall::Open { table, round, link })));
            }
        }
        _ => {}
    }
    calls
}

#[test]
fn the_state_read_back_from_its_bytes_runs_every_block_of_a_heat_to_the_same_root() {
    let mut sim = Sim::new(local(4));
    let genesis = sim.chain.clone();
    let keys: Vec<_> = (0..8).map(|i| sim.local.player_key(i)).collect();
    let table = seated(&mut sim, &keys);

    // A second chain that is thrown away and read back from its own bytes before every block.
    let mut shadow = sim.chain.clone();
    let mut sent = (None, None, 0);
    let (mut blocks, mut opening, mut waiting) = (0, 0, 0);
    while sim.chain.tables.table(table).is_some() {
        let bytes = shadow.state_bytes();
        shadow = genesis
            .restore(&bytes)
            .expect("a state reads back from its bytes");
        assert_eq!(
            shadow.state_bytes(),
            bytes,
            "and writes the same bytes again"
        );
        assert_eq!(shadow.root(), sim.chain.root(), "with the same root");
        assert_eq!(shadow.kernel, sim.chain.kernel, "and the same kernel state");
        match sim.chain.tables.table(table).unwrap().stage {
            Stage::Opening { .. } => opening += 1,
            Stage::Seed { .. } => waiting += 1,
            _ => {}
        }

        let calls = heat_calls(&sim.chain, table, &keys, &mut sent);
        let txs = sim.sign(calls);
        let outcome = sim.block(200, txs);
        let block = sim.last.clone().unwrap();
        let (next, replayed) = shadow
            .execute(&block, &TxOnly(genesis.config.chain_id))
            .expect("the state read back runs the next block");
        assert_eq!(
            next.root(),
            block.state_root,
            "to the root the block carries"
        );
        assert_eq!(replayed, outcome, "doing exactly what the original did");
        shadow = next;
        blocks += 1;
    }
    // The heat was read back in every stage of a round, and settled on both chains.
    assert!(
        blocks > 400 && opening > 6 && waiting > 0,
        "{blocks} {opening} {waiting}"
    );
    assert_eq!(shadow.tables.stats.settled, 1);
    assert_eq!(shadow.root(), sim.chain.root());
    assert_eq!(shadow.kernel, sim.chain.kernel);
}

#[test]
fn a_snapshot_is_believed_only_with_a_certificate_of_its_block_and_the_root_that_block_carries() {
    let mut sim = Sim::new(local(4));
    let genesis = sim.chain.clone();
    let signers = signers(&sim.local);
    let keys: Vec<_> = (0..8).map(|i| sim.local.player_key(i)).collect();
    let table = seated(&mut sim, &keys);
    // Into the heat: bets are down and the first round is waiting to be opened.
    let mut sent = (None, None, 0);
    while !matches!(
        sim.chain.tables.table(table).unwrap().stage,
        Stage::Opening { .. }
    ) {
        let calls = heat_calls(&sim.chain, table, &keys, &mut sent);
        let txs = sim.sign(calls);
        sim.block(200, txs);
    }
    let block = sim.last.clone().unwrap();
    let certificate = certify(signers.values().take(3), &block).encode().to_vec();
    let honest = Snapshot::take(&sim.chain, &block, &certificate);

    // It passes, through its bytes, and gives the state.
    let bytes = honest.encode();
    let verified = Snapshot::decode(&bytes)
        .expect("a snapshot has one byte form")
        .verify(&genesis)
        .unwrap_or_else(|why| panic!("an honest snapshot is believed: {why:?}"));
    assert_eq!(verified.chain.root(), sim.chain.root());
    assert_eq!(verified.block, block);
    assert_eq!(verified.chain.kernel, sim.chain.kernel);
    assert!(Snapshot::decode(&bytes[..bytes.len() - 1]).is_none());

    let refused = |snapshot: Snapshot| snapshot.verify(&genesis).err();

    // One unit of MINE more in one account: the state is not the one the block's root names.
    let mut richer = sim.chain.clone();
    let first = *richer.kernel.accounts.keys().next().unwrap();
    richer.kernel.accounts.get_mut(&first).unwrap().mine += 1;
    let mut lie = honest.clone();
    lie.state = richer.state_bytes();
    assert_eq!(refused(lie), Some(SnapshotError::WrongRoot));

    // A table's engine fed something else: the leaf commits to what the engine holds after.
    let mut lie = honest.clone();
    let bet = b"\"type\":\"dozen-1\"";
    let at = lie
        .state
        .windows(bet.len())
        .position(|w| w == bet)
        .expect("a bet is in the state");
    lie.state[at + bet.len() - 2] = b'2';
    assert_eq!(refused(lie), Some(SnapshotError::WrongRoot));

    // The state of the block before, under this block and its certificate.
    let before = {
        let mut again = Sim::new(local(4));
        let table = seated(&mut again, &keys);
        let mut sent = (None, None, 0);
        while again.chain.head.height + 1 < block.height {
            let calls = heat_calls(&again.chain, table, &keys, &mut sent);
            let txs = again.sign(calls);
            again.block(200, txs);
        }
        again
    };
    let mut lie = honest.clone();
    lie.state = before.chain.state_bytes();
    assert_eq!(refused(lie), Some(SnapshotError::WrongHead));

    // A true certificate, of another block.
    let parent = before.last.clone().unwrap();
    let mut lie = honest.clone();
    lie.certificate = certify(signers.values().take(3), &parent).encode().to_vec();
    assert_eq!(refused(lie), Some(SnapshotError::CertificateForAnother));

    // A certificate of this very block by a quorum of the same validators under another key:
    // one the genesis does not lead to.
    let strangers: Vec<Scheme> = {
        let set = sim.local.validator_set();
        let (output, shares) = deal::<MinSig, PublicKey, N3f1>(
            StdRng::seed_from_u64(43),
            Mode::NonZeroCounter,
            set.clone(),
        )
        .unwrap();
        let ns = mine_node::types::consensus_namespace_for(&sim.chain.config.chain_id);
        shares
            .iter_pairs()
            .map(|(_, share)| {
                Scheme::signer(
                    &ns,
                    set.clone(),
                    output.public().clone(),
                    share.clone(),
                )
                .unwrap()
            })
            .collect()
    };
    let mut lie = honest.clone();
    lie.certificate = certify(strangers.iter().take(3), &block).encode().to_vec();
    assert_eq!(refused(lie), Some(SnapshotError::BadCertificate));

    // Bytes that are no certificate, and a state that is no state.
    let mut lie = honest.clone();
    lie.certificate = vec![1, 2, 3];
    assert_eq!(refused(lie), Some(SnapshotError::Malformed));
    let mut lie = honest.clone();
    lie.state.truncate(lie.state.len() / 2);
    assert_eq!(refused(lie), Some(SnapshotError::BadState));

    // The honest one against another chain's genesis: one that starts at another time.
    let mut other = local(4);
    other.start_ms += 60_000;
    assert_eq!(
        honest.verify(&other.chain()).err(),
        Some(SnapshotError::OtherChain)
    );
}

#[test]
fn a_validator_finds_on_its_disk_what_it_wrote_and_nothing_after_a_torn_record() {
    let dir = scratch("store");
    let mut sim = Sim::new(local(4));
    let mut blocks = Vec::new();
    for _ in 0..12 {
        sim.block(200, Vec::new());
        blocks.push(sim.last.clone().unwrap());
    }
    let cert = |i: usize| vec![i as u8; 40];
    {
        let (mut store, found) = Store::open(&dir, 4).unwrap();
        assert!(found.snapshots.is_empty() && found.blocks.is_empty() && found.finals.is_empty());
        for (i, block) in blocks[..5].iter().enumerate() {
            store.block(block).unwrap();
            store.finalized(&block.digest(), &cert(i)).unwrap();
        }
        store
            .snapshot(blocks[4].height, b"snapshot at the fifth")
            .unwrap();
        for (i, block) in blocks[5..8].iter().enumerate() {
            store.block(block).unwrap();
            store.finalized(&block.digest(), &cert(5 + i)).unwrap();
        }
    }
    let (mut store, found) = Store::open(&dir, 4).unwrap();
    assert_eq!(
        found.snapshots,
        vec![(blocks[4].height, b"snapshot at the fifth".to_vec())]
    );
    assert_eq!(found.blocks, blocks[..8].to_vec());
    let finals: Vec<_> = (0..8).map(|i| (blocks[i].digest(), cert(i))).collect();
    assert_eq!(found.finals, finals);

    // Two more snapshots: the two newest are kept, and the logs that end before the older of
    // them and before the blocks kept for peers are gone.
    store.block(&blocks[8]).unwrap();
    store.snapshot(blocks[8].height, b"at the ninth").unwrap();
    store.block(&blocks[9]).unwrap();
    store.block(&blocks[10]).unwrap();
    store
        .snapshot(blocks[10].height, b"at the eleventh")
        .unwrap();
    store.block(&blocks[11]).unwrap();
    drop(store);
    let (_, found) = Store::open(&dir, 4).unwrap();
    let heights: Vec<u64> = found.snapshots.iter().map(|(h, _)| *h).collect();
    assert_eq!(
        heights,
        vec![blocks[10].height, blocks[8].height],
        "newest first"
    );
    let kept: Vec<u64> = found.blocks.iter().map(|b| b.height).collect();
    assert!(kept.contains(&blocks[11].height) && kept.contains(&blocks[9].height));
    assert!(
        !kept.contains(&blocks[0].height),
        "the first log is gone: {kept:?}"
    );

    // A process that dies while it writes leaves a record cut short. What is before it is
    // read; it and what follows are not.
    let dir = scratch("store-torn");
    {
        let (mut store, _) = Store::open(&dir, 4).unwrap();
        for block in &blocks[..3] {
            store.block(block).unwrap();
        }
    }
    let log = dir.join(format!("log-{:020}.bin", 0));
    let whole = std::fs::read(&log).unwrap();
    let mut torn = whole.clone();
    torn.truncate(whole.len() - 7);
    std::fs::write(&log, &torn).unwrap();
    let (mut store, found) = Store::open(&dir, 4).unwrap();
    assert_eq!(found.blocks, blocks[..2].to_vec());
    // What is written after the restart is in a log of its own, and is found.
    store.block(&blocks[2]).unwrap();
    drop(store);
    let (_, found) = Store::open(&dir, 4).unwrap();
    assert_eq!(found.blocks, blocks[..3].to_vec());
    // A record whose bytes changed on the disk ends the log the same way.
    let mut flipped = whole;
    let middle = flipped.len() / 2;
    flipped[middle] ^= 1;
    std::fs::write(&log, &flipped).unwrap();
    let (_, found) = Store::open(&dir, 4).unwrap();
    assert_eq!(found.blocks, vec![blocks[0].clone(), blocks[2].clone()]);
}

#[test]
fn a_share_on_disk_opens_only_under_its_key_for_its_validator_chain_and_term() {
    let dir = scratch("shares");
    let local = local(4);
    let share = local.share(1);
    let me = key_of(&local.validator_key(1).public_key());
    let chain_id = local.chain().config.chain_id;
    let key = [7u8; 32];
    let store = KeyStore::open(dir.join("shares"), &key, chain_id, me).unwrap();
    store.save(3, &share).unwrap();
    store.save(4, &share).unwrap();
    assert_eq!(store.load(3), Some(share.clone()));

    // The file does not hold the share: not its bytes, and not the same bytes twice.
    let plain = share.encode();
    let file = std::fs::read(dir.join("shares/term-3.share")).unwrap();
    let secret = &plain.as_ref()[plain.len() - 32..];
    assert!(!file.windows(secret.len()).any(|w| w == secret));
    assert_ne!(
        file,
        std::fs::read(dir.join("shares/term-4.share")).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("shares/term-3.share"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "nobody but the owner reads a share file");
    }

    // Another key, another validator, another chain: nothing opens.
    let open = |key: &[u8; 32], chain_id: Hash, me: Key| {
        KeyStore::open(dir.join("shares"), key, chain_id, me).unwrap()
    };
    assert_eq!(open(&[8; 32], chain_id, me).load(3), None);
    assert_eq!(open(&key, [1; 32], me).load(3), None);
    let other = key_of(&local.validator_key(2).public_key());
    assert_eq!(open(&key, chain_id, other).load(3), None);
    let (shares, unreadable) = open(&[8; 32], chain_id, me).load_all();
    assert!(shares.is_empty());
    assert_eq!(unreadable, vec![3, 4]);

    // A term's file put in another term's place, and a file with one bit changed.
    std::fs::copy(
        dir.join("shares/term-3.share"),
        dir.join("shares/term-9.share"),
    )
    .unwrap();
    assert_eq!(store.load(9), None);
    let mut bent = file.clone();
    *bent.last_mut().unwrap() ^= 1;
    std::fs::write(dir.join("shares/term-3.share"), &bent).unwrap();
    assert_eq!(store.load(3), None);
    std::fs::write(dir.join("shares/term-3.share"), &file).unwrap();

    // A term that is over leaves nothing behind.
    store.forget_before(4);
    let (shares, unreadable) = store.load_all();
    assert_eq!(shares.keys().copied().collect::<Vec<_>>(), vec![4]);
    assert_eq!(unreadable, vec![9]);

    // The key file: 32 bytes or 64 hex digits, and an error that names only the file.
    std::fs::write(dir.join("raw.key"), key).unwrap();
    assert_eq!(read_key_file(&dir.join("raw.key")).unwrap(), key);
    std::fs::write(dir.join("hex.key"), format!("{}\n", "07".repeat(32))).unwrap();
    assert_eq!(read_key_file(&dir.join("hex.key")).unwrap(), key);
    std::fs::write(dir.join("bad.key"), "0707 not a key").unwrap();
    let why = read_key_file(&dir.join("bad.key")).unwrap_err().to_string();
    assert!(why.contains("bad.key") && !why.contains("0707"), "{why}");
}

// ---------------------------------------------------------------------------------------------
// The application, several in one process.

type Sent = (u8, PublicKey, Recipients<PublicKey>, Vec<u8>);
/// Messages kept from a validator: who sent each, and its bytes.
type Held = Vec<(PublicKey, Vec<u8>)>;

/// One channel of one validator: what it sends is kept for the test to pass on.
#[derive(Clone)]
struct Channel {
    channel: u8,
    me: PublicKey,
    out: Arc<Mutex<Vec<Sent>>>,
}

struct Checked {
    from: Channel,
    to: Recipients<PublicKey>,
}

impl LimitedSender for Channel {
    type PublicKey = PublicKey;
    type Checked<'a> = Checked;

    fn check(&mut self, to: Recipients<PublicKey>) -> Result<Checked, SystemTime> {
        Ok(Checked {
            from: self.clone(),
            to,
        })
    }
}

impl CheckedSender for Checked {
    type PublicKey = PublicKey;

    fn recipients(&self) -> Vec<PublicKey> {
        match &self.to {
            Recipients::One(to) => vec![to.clone()],
            Recipients::Some(to) => to.clone(),
            Recipients::All => Vec::new(),
        }
    }

    fn send(self, message: impl Into<IoBufs> + Send, _: bool) -> Unreliable<Feedback> {
        let bytes: Vec<u8> = message.into().coalesce().into();
        let Channel { channel, me, out } = self.from;
        out.lock().unwrap().push((channel, me, self.to, bytes));
        Unreliable::new(Feedback::Ok)
    }
}

/// What a validator has published as final: every height's root, and the newest state.
#[derive(Default)]
struct Seen {
    roots: Mutex<Vec<(u64, Hash)>>,
    latest: Mutex<Option<Arc<Chain>>>,
}

impl Sink for Seen {
    fn publish(&self, published: Published) {
        self.roots
            .lock()
            .unwrap()
            .push((published.block.height, published.block.state_root));
        assert_eq!(published.chain.root(), published.block.state_root);
        *self.latest.lock().unwrap() = Some(published.chain);
    }
}

struct Node {
    key: PublicKey,
    mailbox: Mailbox,
    task: Handle<()>,
    seen: Arc<Seen>,
    first: Switch,
    /// Whether it is asked to verify blocks: not while it is catching up.
    votes: bool,
}

impl Node {
    fn height(&self) -> u64 {
        self.seen
            .roots
            .lock()
            .unwrap()
            .last()
            .map_or(0, |(h, _)| *h)
    }
    fn first_height(&self) -> Option<u64> {
        self.seen.roots.lock().unwrap().first().map(|(h, _)| *h)
    }
    fn root_at(&self, height: u64) -> Option<Hash> {
        let roots = self.seen.roots.lock().unwrap();
        roots.iter().find(|(h, _)| *h == height).map(|(_, r)| *r)
    }
    fn state(&self) -> Arc<Chain> {
        self.seen
            .latest
            .lock()
            .unwrap()
            .clone()
            .expect("something was published")
    }
}

struct World {
    context: deterministic::Context,
    local: Local,
    base: PathBuf,
    /// The validators' keys, ascending: the leader of a view is one of these in turn.
    set: Vec<PublicKey>,
    signers: BTreeMap<Key, Scheme>,
    nodes: Vec<Option<Node>>,
    out: Arc<Mutex<Vec<Sent>>>,
    interval: Duration,
    snapshot_blocks: u64,
    runs: u64,
    view: u64,
    parent: (u64, Digest),
    height: u64,
    /// The root at every height, as the leader of its block published it.
    roots: BTreeMap<u64, Hash>,
    /// A validator whose messages of state sync are held back, with what was sent to it.
    liar: Option<(PublicKey, Held)>,
    /// While set, what the other validators say of state sync is lost.
    mute_sync: bool,
}

impl World {
    async fn new(
        context: deterministic::Context,
        name: &str,
        validators: usize,
        interval: Duration,
        snapshot_blocks: u64,
    ) -> World {
        let local = local(validators);
        // The runtime's clock starts at zero, and a block is not built before its time.
        context
            .sleep(Duration::from_millis(local.start_ms + 1_000))
            .await;
        let genesis = local.chain();
        let mut world = World {
            set: local.validator_set().into_iter().collect(),
            signers: signers(&local),
            base: scratch(name),
            nodes: (0..validators).map(|_| None).collect(),
            out: Arc::default(),
            interval,
            snapshot_blocks,
            runs: 0,
            view: 0,
            parent: (0, app::genesis_digest(&genesis.config.chain_id)),
            height: genesis.head.height,
            roots: BTreeMap::new(),
            liar: None,
            mute_sync: false,
            context,
            local,
        };
        for i in 0..validators {
            world.start(i);
        }
        world
    }

    fn dir(&self, i: usize) -> PathBuf {
        self.base.join(format!("v{i}"))
    }

    /// Start validator `i` on whatever its disk holds.
    fn start(&mut self, i: usize) {
        let key = self.local.validator_key(i);
        let me = key.public_key();
        let (store, recovered) = Store::open(self.dir(i).join("chain"), KEPT_BLOCKS).unwrap();
        let seen = Arc::new(Seen::default());
        let (switch, _switches) = mpsc::unbounded_channel();
        // The receiver is leaked so that announcing a term never fails; nothing reads it here.
        std::mem::forget(_switches);
        let channel = |channel| Channel {
            channel,
            me: me.clone(),
            out: self.out.clone(),
        };
        self.runs += 1;
        let context = self
            .context
            .child("validator")
            .with_attribute("run", self.runs);
        let (mut app, mailbox) = App::new(
            context.child("app"),
            app::Config {
                key,
                share: self.local.share(i),
                genesis: self.local.chain(),
                block_interval: self.interval,
                sink: seen.clone(),
                switch,
                durable: Durable {
                    store: Some(store),
                    recovered,
                    keys: None,
                    snapshot_blocks: self.snapshot_blocks,
                    max_snapshot_bytes: sync::MAX_SNAPSHOT_BYTES,
                },
            },
            channel(3),
            channel(4),
            channel(5),
            channel(6),
        );
        let first = app.first_switch();
        let task = context.child("run").spawn(move |_| app.run());
        // As the engine does when it starts from a finalized block: it reports that block's
        // finalization, which carries the seed the next block must name.
        if let Floor::Finalized(finalization) = &first.floor {
            let _ = mailbox.0.send(Msg::Report(Box::new(Activity::Finalization(
                finalization.clone(),
            ))));
        }
        self.nodes[i] = Some(Node {
            key: me,
            mailbox,
            task,
            seen,
            first,
            votes: true,
        });
    }

    /// Stop validator `i` where it stands, as a killed process stops.
    fn stop(&mut self, i: usize) {
        if let Some(node) = self.nodes[i].take() {
            node.task.abort();
        }
    }

    fn node(&self, i: usize) -> &Node {
        self.nodes[i].as_ref().expect("the validator is running")
    }

    fn live(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().flatten()
    }

    /// Pass on what the validators have sent, until they send nothing more.
    async fn deliver(&mut self) {
        for _ in 0..200 {
            let sent = std::mem::take(&mut *self.out.lock().unwrap());
            if sent.is_empty() {
                return;
            }
            for (channel, from, to, bytes) in sent {
                let to: Vec<PublicKey> = match to {
                    Recipients::One(to) => vec![to],
                    Recipients::Some(to) => to,
                    Recipients::All => self.set.iter().filter(|k| **k != from).cloned().collect(),
                };
                for to in to {
                    if channel == 6 {
                        if let Some((liar, held)) = self.liar.as_mut() {
                            // The liar's own words are dropped, and what it is asked is kept
                            // for the test to answer.
                            if from == *liar {
                                continue;
                            }
                            if to == *liar {
                                held.push((from.clone(), bytes.clone()));
                                continue;
                            }
                        }
                        let answer = matches!(
                            sync::Wire::decode(&bytes),
                            Some(sync::Wire::Have { .. } | sync::Wire::Part { .. })
                        );
                        if self.mute_sync && answer {
                            continue;
                        }
                    }
                    let Some(node) = self.nodes.iter().flatten().find(|n| n.key == to) else {
                        continue;
                    };
                    let (from, bytes) = (from.clone(), bytes.clone().into());
                    let msg = match channel {
                        3 => Msg::Wire { from, bytes },
                        4 => Msg::Tx {
                            bytes: bytes.to_vec(),
                            gossip: false,
                        },
                        5 => Msg::Ceremony { from, bytes },
                        _ => Msg::Sync { from, bytes },
                    };
                    let _ = node.mailbox.0.send(msg);
                }
            }
            self.context.sleep(Duration::from_millis(6)).await;
        }
        panic!("the validators never stopped talking");
    }

    fn report(&self, activity: Activity<Scheme, Digest>) {
        for node in self.live() {
            let _ = node.mailbox.0.send(Msg::Report(Box::new(activity.clone())));
        }
    }

    fn quorum(&self) -> Vec<&Scheme> {
        let n = self.set.len();
        let live: Vec<&Scheme> = self
            .live()
            .map(|n| &self.signers[&key_of(&n.key)])
            .collect();
        assert!(
            live.len() >= n - (n - 1) / 3,
            "fewer than a quorum is running"
        );
        live
    }

    async fn answer<T>(&self, response: oneshot::Receiver<T>, what: &str) -> T {
        select! {
            answer = response => answer.unwrap_or_else(|_| panic!("{what}: dropped")),
            _ = self.context.sleep(Duration::from_secs(20)) => panic!(
                "{what}: no answer at height {} in view {}",
                self.height, self.view
            ),
        }
    }

    /// One block, as consensus would make it: the next view's leader proposes (a leader that
    /// is not running has its view skipped by a quorum), the others verify, and a quorum's
    /// finalization is reported to every validator that is running.
    async fn block(&mut self, txs: Vec<Tx>) -> Block {
        let leader = loop {
            self.view += 1;
            let key = self.set[(self.view % self.set.len() as u64) as usize].clone();
            if self.live().any(|n| n.key == key && n.votes) {
                break key;
            }
            let round = Round::new(Epoch::new(0), View::new(self.view));
            let quorum = self.quorum();
            let votes: Vec<Nullify<Scheme>> = quorum
                .iter()
                .map(|s| Nullify::sign::<Digest>(*s, round).unwrap())
                .collect();
            let skipped =
                Nullification::from_nullifies(quorum[0], non_empty![@&votes], &Sequential)
                    .expect("a quorum skips a view");
            self.report(Activity::Nullification(skipped));
        };
        let context = Context {
            round: Round::new(Epoch::new(0), View::new(self.view)),
            leader: leader.clone(),
            parent: (View::new(self.parent.0), self.parent.1),
        };
        let proposer = self.live().find(|n| n.key == leader).unwrap();
        for tx in txs {
            assert!(proposer.mailbox.submit(tx.encode()));
        }
        let (response, digest) = oneshot::channel();
        let _ = proposer.mailbox.0.send(Msg::Propose {
            context: context.clone(),
            response,
        });
        let digest = self.answer(digest, "the leader's block").await;
        let _ = proposer.mailbox.0.send(Msg::Broadcast { payload: digest });
        self.context.sleep(Duration::from_millis(6)).await;
        self.deliver().await;
        let mut verdicts = Vec::new();
        for node in self.live().filter(|n| n.key != leader && n.votes) {
            let (response, verdict) = oneshot::channel();
            let _ = node.mailbox.0.send(Msg::Verify {
                context: context.clone(),
                payload: digest,
                response,
            });
            verdicts.push(verdict);
        }
        for verdict in verdicts {
            assert!(
                self.answer(verdict, "a verdict").await,
                "a validator refused the block"
            );
        }
        // The block itself, from what the leader sent the others.
        let block = self.block_of(&leader, digest).await;
        let finalization = certify(self.quorum().into_iter(), &block);
        self.report(Activity::Finalization(finalization));
        for _ in 0..400 {
            if self
                .live()
                .filter(|n| n.votes)
                .all(|n| n.height() >= block.height)
            {
                break;
            }
            self.context.sleep(Duration::from_millis(5)).await;
            self.deliver().await;
        }
        self.deliver().await;
        let proposer = self.live().find(|n| n.key == leader).unwrap();
        assert_eq!(
            proposer.height(),
            block.height,
            "the leader finalized its own block"
        );
        self.parent = (self.view, digest);
        self.height = block.height;
        self.roots.insert(block.height, block.state_root);
        block
    }

    /// The block a validator proposed, asked of it as a peer would ask.
    async fn block_of(&mut self, leader: &PublicKey, digest: Digest) -> Block {
        let asker = self.set.iter().find(|k| *k != leader).unwrap().clone();
        let mut wire = vec![1u8];
        wire.extend_from_slice(&digest.encode());
        let proposer = self.live().find(|n| n.key == *leader).unwrap();
        let _ = proposer.mailbox.0.send(Msg::Wire {
            from: asker.clone(),
            bytes: wire.into(),
        });
        for _ in 0..200 {
            self.context.sleep(Duration::from_millis(5)).await;
            let mut out = self.out.lock().unwrap();
            let found = out.iter().find_map(|(channel, from, _, bytes)| {
                (*channel == 3 && from == leader && bytes.first() == Some(&0))
                    .then(|| Block::decode(&bytes[1..]))
                    .flatten()
                    .filter(|b| b.digest() == digest)
            });
            if let Some(block) = found {
                // The answer was for this file; the asker gets nothing it did not ask for.
                out.retain(|(channel, from, to, _)| {
                    !(*channel == 3
                        && from == leader
                        && matches!(to, Recipients::One(k) if *k == asker))
                });
                return block;
            }
        }
        panic!("the leader did not send its block");
    }

    /// Blocks with nothing in them, until `height`.
    async fn run_to(&mut self, height: u64) {
        while self.height < height {
            self.block(Vec::new()).await;
        }
    }

    /// Let a validator that is behind fetch what it lacks, until it has finalized the tip.
    async fn catch_up(&mut self, i: usize) {
        for _ in 0..2_000 {
            if self.node(i).height() >= self.height {
                self.nodes[i].as_mut().unwrap().votes = true;
                return;
            }
            self.context.sleep(Duration::from_millis(20)).await;
            self.deliver().await;
        }
        panic!(
            "validator {i} stayed at {} while the chain is at {}",
            self.node(i).height(),
            self.height
        );
    }

    fn sign(&self, chain: &Chain, calls: Vec<(&ed25519::PrivateKey, Call)>) -> Vec<Tx> {
        let mut used: BTreeMap<Key, u64> = BTreeMap::new();
        calls
            .into_iter()
            .map(|(key, call)| {
                let signer = key_of(&key.public_key());
                let nonce = if call.counted() {
                    let n = used
                        .entry(signer)
                        .or_insert_with(|| chain.next_nonce(&signer, None, &call));
                    *n += 1;
                    *n - 1
                } else {
                    0
                };
                if call.requires_until() {
                    let until = chain
                        .head
                        .height
                        .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
                    Tx::sign_until(&chain.config.chain_id, key, nonce, until, call)
                } else {
                    Tx::sign(&chain.config.chain_id, key, nonce, call)
                }
            })
            .collect()
    }
}

#[test]
fn a_validator_that_stops_starts_again_from_its_disk_with_the_state_it_had_in_the_middle_of_a_heat()
{
    deterministic::Runner::default().start(|context| async move {
        // A second a block, so that a heat is some ninety blocks; a snapshot every 25.
        let mut w = World::new(context, "app-restart", 4, Duration::from_secs(1), 25).await;
        let genesis = w.local.chain();
        let keys: Vec<_> = (0..8).map(|i| w.local.player_key(i)).collect();
        let enter: Vec<_> = keys
            .iter()
            .map(|k| {
                let call = Call::Enter {
                    lobby: Lobby { tier: 0, room: 0 },
                    commit: commit_of(&secret_of(k, 0)),
                    pinned: genesis.config.rules_hash,
                    game: None,
                };
                (k, call)
            })
            .collect();
        let txs = w.sign(&genesis, enter);
        w.block(txs).await;
        let table = loop {
            w.block(Vec::new()).await;
            if let Some(table) = w.node(0).state().tables.table_of(&AccountId(key_of(&keys[0].public_key()))) {
                break table;
            }
            assert!(w.height < 40, "nobody was seated");
        };
        let mut sent = (None, None, 0);
        let mut play = |w: &World| {
            let state = w.live().find(|n| n.votes).unwrap().state();
            w.sign(&state, heat_calls(&state, table, &keys, &mut sent))
        };

        // Into the heat, past a snapshot and some blocks after it.
        while w.height < 38 {
            let txs = play(&w);
            w.block(txs).await;
        }
        let stopped_at = w.height;
        assert!(w.node(3).state().tables.table(table).is_some(), "the heat is in play");
        w.stop(3);
        // The chain goes on without it: its views are skipped.
        while w.height < stopped_at + 20 {
            let txs = play(&w);
            w.block(txs).await;
        }

        // It starts again. Before a single message reaches it, it stands where it stopped,
        // with that block's state, and its engine is to start from that block's certificate.
        w.start(3);
        assert_eq!(w.node(3).height(), stopped_at, "it stands where it stopped");
        assert_eq!(w.node(3).root_at(stopped_at), Some(w.roots[&stopped_at]));
        assert!(w.node(3).first_height().unwrap() >= 25, "from a snapshot, not from the first block");
        assert!(
            matches!(&w.node(3).first.floor, Floor::Finalized(f) if f.proposal.round.view().get() > 0),
            "consensus starts from its last finalized block"
        );
        assert!(w.node(3).state().tables.table(table).is_some(), "with the heat it was in");

        // It catches up from its peers and votes again, and the heat settles the same for all.
        w.nodes[3].as_mut().unwrap().votes = false;
        let txs = play(&w);
        w.block(txs).await;
        w.catch_up(3).await;
        while w.node(0).state().tables.table(table).is_some() {
            let txs = play(&w);
            w.block(txs).await;
            assert!(w.height < 600, "the heat did not end");
        }
        assert_eq!(w.node(3).state().tables.stats.settled, 1);
        assert_eq!(w.node(3).state().tables.stats.missed, 0, "no opening was missed");
        for i in 0..4 {
            assert_eq!(w.node(i).root_at(w.height), Some(w.roots[&w.height]), "validator {i}");
        }

        // Every validator stops at once, and every one starts again: the chain goes on from
        // what they have on their disks.
        let all_stopped_at = w.height;
        for i in 0..4 {
            w.stop(i);
        }
        for i in 0..4 {
            w.start(i);
            assert_eq!(w.node(i).height(), all_stopped_at, "validator {i}");
            assert_eq!(w.node(i).root_at(all_stopped_at), Some(w.roots[&all_stopped_at]));
        }
        w.run_to(all_stopped_at + 5).await;
        for i in 0..4 {
            assert_eq!(w.node(i).root_at(w.height), Some(w.roots[&w.height]), "validator {i}");
        }
    });
}

#[test]
fn a_validator_far_behind_takes_a_peers_snapshot_only_after_checking_it_against_the_genesis() {
    deterministic::Runner::default().start(|context| async move {
        let mut w = World::new(context, "app-sync", 4, Duration::from_millis(100), 200).await;
        let genesis = w.local.chain();
        // A transfer early on, so that the state is not the genesis's.
        let (from, to) = (w.local.player_key(0), w.local.player_key(1));
        let pay = Call::Kernel(TxBody::Transfer {
            to: AccountId(key_of(&to.public_key())),
            asset: Asset::Mine,
            amount: 3 * MINE,
            tag: 0,
        });
        let txs = w.sign(&genesis, vec![(&from, pay)]);
        w.block(txs).await;

        // Validator 3 loses everything. The others go on, past what they keep for a peer.
        w.stop(3);
        std::fs::remove_dir_all(w.dir(3)).unwrap();
        w.run_to(SYNC_GAP + 320).await;
        let snapshot_at = w.node(0).height() / 200 * 200;
        assert!(snapshot_at > SYNC_GAP);

        // What validator 0 would send, asked as a peer asks.
        let honest = {
            let asker = w.node(1).key.clone();
            let ask = |w: &World, wire: sync::Wire| {
                let _ = w.node(0).mailbox.0.send(Msg::Sync {
                    from: asker.clone(),
                    bytes: wire.encode().into(),
                });
            };
            let (mut bytes, mut offer) = (Vec::new(), None);
            ask(&w, sync::Wire::Ask { nonce: 77 });
            for _ in 0..500 {
                w.context.sleep(Duration::from_millis(6)).await;
                let sent = std::mem::take(&mut *w.out.lock().unwrap());
                for (_, _, _, message) in sent {
                    match sync::Wire::decode(&message) {
                        Some(sync::Wire::Have { nonce, offer: o }) => {
                            assert_eq!((nonce, o.height), (77, snapshot_at));
                            offer = Some(o);
                        }
                        Some(sync::Wire::Part { bytes: part, .. }) => {
                            bytes.extend_from_slice(&part)
                        }
                        _ => continue,
                    }
                    let index = bytes.len().div_ceil(sync::PART_BYTES) as u32;
                    if offer.as_ref().is_some_and(|o| (bytes.len() as u64) < o.len) {
                        ask(
                            &w,
                            sync::Wire::Get {
                                height: snapshot_at,
                                index,
                            },
                        );
                    }
                }
                if offer.as_ref().is_some_and(|o| o.len == bytes.len() as u64) {
                    break;
                }
            }
            assert_eq!(
                sync::Offer::of(snapshot_at, &bytes),
                offer.unwrap(),
                "validator 0 sent its snapshot"
            );
            bytes
        };
        // Validator 1 lies: a snapshot of that very block, with its true certificate, in which
        // one account has one more MINE. Its parts are what it offers, so only the check
        // against the genesis can tell.
        let lie = {
            let mut snapshot = Snapshot::decode(&honest).unwrap();
            let mut state = genesis.restore(&snapshot.state).unwrap();
            state
                .kernel
                .accounts
                .get_mut(&AccountId(key_of(&to.public_key())))
                .unwrap()
                .mine += MINE;
            snapshot.state = state.state_bytes();
            snapshot.encode()
        };
        let liar = w.node(1).key.clone();
        w.liar = Some((liar.clone(), Vec::new()));
        // For now only the liar is heard: the honest validators' answers are lost.
        w.mute_sync = true;

        // Validator 3 starts on an empty disk, at the first block.
        w.start(3);
        w.nodes[3].as_mut().unwrap().votes = false;
        assert_eq!(w.node(3).height(), 0);
        let tell = |w: &World, wire: sync::Wire| {
            let _ = w.node(3).mailbox.0.send(Msg::Sync {
                from: liar.clone(),
                bytes: wire.encode().into(),
            });
        };
        // An offer it did not ask for starts nothing: the liar is asked for no part.
        let offer = sync::Offer::of(snapshot_at, &lie);
        tell(
            &w,
            sync::Wire::Have {
                nonce: 1,
                offer: offer.clone(),
            },
        );
        for _ in 0..50 {
            w.context.sleep(Duration::from_millis(6)).await;
            w.deliver().await;
        }
        let held = std::mem::take(&mut w.liar.as_mut().unwrap().1);
        assert!(
            !held
                .iter()
                .any(|(_, m)| matches!(sync::Wire::decode(m), Some(sync::Wire::Get { .. }))),
            "nothing was fetched on an offer nobody asked for"
        );

        // It asks. The liar answers the ask, and sends every part it is asked for.
        let (mut asks, mut gets) = (0, 0);
        for _ in 0..3_000 {
            w.context.sleep(Duration::from_millis(6)).await;
            w.deliver().await;
            let held = std::mem::take(&mut w.liar.as_mut().unwrap().1);
            for (_, message) in held {
                match sync::Wire::decode(&message) {
                    Some(sync::Wire::Ask { nonce }) => {
                        asks += 1;
                        tell(
                            &w,
                            sync::Wire::Have {
                                nonce,
                                offer: offer.clone(),
                            },
                        );
                    }
                    Some(sync::Wire::Get { height, index }) => {
                        gets += 1;
                        let bytes = lie
                            .chunks(sync::PART_BYTES)
                            .nth(index as usize)
                            .unwrap()
                            .to_vec();
                        tell(
                            &w,
                            sync::Wire::Part {
                                height,
                                index,
                                bytes,
                            },
                        );
                    }
                    _ => {}
                }
            }
            // The whole lie was fetched, and it was asked again after: it was refused.
            if gets as usize >= offer.parts.len() && asks >= 3 {
                break;
            }
        }
        assert_eq!(
            gets as usize,
            offer.parts.len(),
            "the liar was asked for its snapshot once"
        );
        assert!(asks >= 3, "and its later answers were not taken up");
        assert_eq!(w.node(3).height(), 0, "nothing of the lie was taken");

        // The honest validators are heard again. It stands at the snapshot's block with that
        // block's root, having run no block before it.
        w.mute_sync = false;
        for _ in 0..2_000 {
            if w.node(3).height() >= snapshot_at {
                break;
            }
            w.context.sleep(Duration::from_millis(20)).await;
            w.deliver().await;
        }
        assert_eq!(
            w.node(3).first_height(),
            Some(snapshot_at),
            "its first state is the snapshot's"
        );
        assert_eq!(w.node(3).root_at(snapshot_at), Some(w.roots[&snapshot_at]));
        let paid = |chain: &Chain| chain.kernel.accounts[&AccountId(key_of(&to.public_key()))].mine;
        assert_eq!(
            paid(&w.node(3).state()),
            paid(&w.node(0).state()),
            "the true balance"
        );
        assert!(
            !w.dir(3).join("chain/sync.part").exists(),
            "what was fetched was written to a file, and the file is gone"
        );

        // It fetches the blocks since, votes, and agrees with the others from then on.
        w.liar = None;
        w.block(Vec::new()).await;
        w.catch_up(3).await;
        w.run_to(w.height + 5).await;
        for i in 0..4 {
            assert_eq!(
                w.node(i).root_at(w.height),
                Some(w.roots[&w.height]),
                "validator {i}"
            );
        }

        // And it wrote the snapshot to its own disk: stopped and started, it is still there.
        let at = w.height;
        w.stop(3);
        w.start(3);
        assert_eq!(w.node(3).height(), at);
        assert_eq!(w.node(3).first_height(), Some(snapshot_at));
    });
}

#[test]
fn a_snapshot_from_a_newer_schema_is_refused() {
    use mine_kernel::{CURRENT_SCHEMA_VERSION, INITIAL_RULES_VERSION, MAX_SUPPORTED_RULES_VERSION};

    let mut sim = Sim::new(local(4));
    let genesis = sim.chain.clone();
    let signers = signers(&sim.local);
    sim.block(200, Vec::new());
    let block = sim.last.clone().unwrap();
    let certificate = certify(signers.values().take(3), &block).encode().to_vec();
    let honest = Snapshot::take(&sim.chain, &block, &certificate);
    assert_eq!(honest.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(honest.rules_version, INITIAL_RULES_VERSION);

    // Header claiming a newer schema version than this binary supports is refused immediately.
    let mut newer_schema = honest.clone();
    newer_schema.schema_version = CURRENT_SCHEMA_VERSION + 1;
    let encoded = newer_schema.encode();
    let decoded = Snapshot::decode(&encoded).expect("newer schema envelope decodes");
    assert_eq!(decoded.schema_version, CURRENT_SCHEMA_VERSION + 1);
    assert_eq!(
        decoded.verify(&genesis).err(),
        Some(SnapshotError::NewerSchema {
            found: CURRENT_SCHEMA_VERSION + 1,
            supported: CURRENT_SCHEMA_VERSION,
        })
    );

    // Header claiming a newer rules version than this binary supports is also refused.
    let mut newer_rules = honest;
    newer_rules.rules_version = MAX_SUPPORTED_RULES_VERSION + 1;
    assert_eq!(
        newer_rules.verify(&genesis).err(),
        Some(SnapshotError::UnsupportedRulesVersion {
            found: MAX_SUPPORTED_RULES_VERSION + 1,
            max_supported: MAX_SUPPORTED_RULES_VERSION,
        })
    );
}

#[test]
fn a_v1_snapshot_loads_under_a_fake_v2_schema_with_one_added_defaulted_field() {
    use mine_kernel::{CURRENT_SCHEMA_VERSION, MAX_SUPPORTED_RULES_VERSION};
    use mine_node::snapshot::{MigrationTable, MIGRATIONS};

    // Production migration hook table starts empty while schema is v1.
    assert!(MIGRATIONS.is_empty());

    let mut sim = Sim::new(local(4));
    let genesis = sim.chain.clone();
    let signers = signers(&sim.local);
    sim.block(200, Vec::new());
    let block = sim.last.clone().unwrap();
    let certificate = certify(signers.values().take(3), &block).encode().to_vec();
    let v1_bytes = Snapshot::take(&sim.chain, &block, &certificate).encode();
    let v1 = Snapshot::decode(&v1_bytes).expect("v1 snapshot decodes");
    assert_eq!(v1.schema_version, 1);

    // Fake v2 state format: `len(v1_state): u64 || v1_state || added_default_counter: u64`.
    const FAKE_V2_SCHEMA: u32 = CURRENT_SCHEMA_VERSION + 1;
    const DEFAULT_NEW_FIELD: u64 = 0;

    fn migrate_v1_to_v2(v1_state: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(8 + v1_state.len() + 8);
        out.extend_from_slice(&(v1_state.len() as u64).to_be_bytes());
        out.extend_from_slice(v1_state);
        out.extend_from_slice(&DEFAULT_NEW_FIELD.to_be_bytes());
        Some(out)
    }

    let decode_fake_v2 = |bytes: &[u8]| -> Option<(Chain, u64)> {
        let (len_bytes, rest) = bytes.split_first_chunk::<8>()?;
        let len = usize::try_from(u64::from_be_bytes(*len_bytes)).ok()?;
        if rest.len() != len + 8 {
            return None;
        }
        let (v1_state, tail) = rest.split_at(len);
        let added_field = u64::from_be_bytes(tail.try_into().ok()?);
        let chain = genesis.restore(v1_state)?;
        Some((chain, added_field))
    };

    // Without a registered `1 -> 2` hook, loading a v1 snapshot under fake v2 fails cleanly.
    let empty_table = MigrationTable::new();
    assert_eq!(
        v1.clone()
            .verify_with(
                &genesis,
                FAKE_V2_SCHEMA,
                MAX_SUPPORTED_RULES_VERSION,
                &empty_table,
                decode_fake_v2,
            )
            .err(),
        Some(SnapshotError::MissingMigration { from: 1, to: 2 })
    );

    // With the `1 -> 2` hook registered, the certified v1 snapshot migrates cleanly into fake v2,
    // passes BLS certificate and Merkle root verification, and populates the added defaulted field.
    let mut table = MigrationTable::new();
    table.register(1, migrate_v1_to_v2);
    let (verified, added_field) = v1
        .verify_with(
            &genesis,
            FAKE_V2_SCHEMA,
            MAX_SUPPORTED_RULES_VERSION,
            &table,
            decode_fake_v2,
        )
        .expect("v1 snapshot migrates and verifies under fake v2");
    assert_eq!(added_field, DEFAULT_NEW_FIELD);
    assert_eq!(verified.chain.root(), sim.chain.root());
    assert_eq!(verified.chain.kernel, sim.chain.kernel);
    assert_eq!(verified.block, block);
}

#[test]
fn a_validator_stops_cleanly_at_height_minus_one_for_an_unsupported_rules_upgrade() {
    use mine_kernel::{ChainInput, Change, PendingUpgrade};
    use mine_node::admin::{Call as AdminCall, Proposal, Release, ADMIN_DELAY_MS, RULES_NOTICE_MS};

    assert!(mine_node::local::set_upgrade_lead(4));
    deterministic::Runner::default().start(|context| async move {
        let mut w = World::new(
            context,
            "app-upgrade-halt",
            4,
            Duration::from_millis(100),
            100,
        )
        .await;
        let genesis = w.local.chain();
        let keys = [
            w.local.admin_key(0),
            w.local.admin_key(1),
            w.local.admin_key(2),
        ];
        let target_v2 = w.height + 6;
        let proposal_v2 = Proposal {
            serial: 0,
            expires_ms: genesis.head.time_ms + ADMIN_DELAY_MS,
            action: ChainInput::Notice {
                change: Change::RulesUpgrade {
                    rules_version: 2,
                    height: target_v2,
                },
                epoch: 0,
            },
            release: Some(Release {
                source_commit: [1; 20],
                binary_sha256: [2; 32],
            }),
            emergency_reason: None,
        };
        let id_v2 = proposal_v2.id();
        let txs = w.sign(
            &genesis,
            vec![(
                &keys[0],
                Call::Admin(AdminCall::Propose(Box::new(proposal_v2))),
            )],
        );
        w.block(txs).await;
        let txs = w.sign(
            &genesis,
            vec![
                (&keys[1], Call::Admin(AdminCall::Approve(id_v2))),
                (&keys[2], Call::Admin(AdminCall::Approve(id_v2))),
            ],
        );
        let approval_v2 = w.block(txs).await;
        let upgrade_v2 = PendingUpgrade {
            rules_version: 2,
            height: target_v2,
            not_before_ms: approval_v2.timestamp + RULES_NOTICE_MS,
        };
        assert_eq!(w.node(0).state().kernel.pending_upgrade, Some(upgrade_v2));
        // Stop the apps before advancing the deterministic clock so their 5 ms timers
        // do not run through an entire week. Restart from the finalized approvals.
        for i in 0..4 {
            w.stop(i);
        }
        w.context
            .sleep(Duration::from_millis(RULES_NOTICE_MS))
            .await;
        for i in 0..4 {
            w.start(i);
        }

        // Cross `target_v2`: all 4 validators activate `rules_version = 2` cleanly without halting.
        w.run_to(target_v2 + 1).await;
        for i in 0..4 {
            assert_eq!(w.node(i).state().kernel.rules_version, 2);
            assert_eq!(w.node(i).state().kernel.pending_upgrade, None);
        }

        // Now schedule unsupported `rules_version = 3` (`MAX_SUPPORTED_RULES_VERSION + 1`) and
        // verify every validator stops cleanly at `target - 1` with a clean snapshot.
        let target = w.height + 6;
        let proposal = Proposal {
            serial: 1,
            expires_ms: w.node(0).state().head.time_ms + ADMIN_DELAY_MS,
            action: ChainInput::Notice {
                change: Change::RulesUpgrade {
                    rules_version: 3,
                    height: target,
                },
                epoch: 0,
            },
            release: Some(Release {
                source_commit: [3; 20],
                binary_sha256: [4; 32],
            }),
            emergency_reason: None,
        };
        let id = proposal.id();
        let txs = w.sign(
            &genesis,
            vec![(
                &keys[0],
                Call::Admin(AdminCall::Propose(Box::new(proposal))),
            )],
        );
        w.block(txs).await;
        let txs = w.sign(
            &genesis,
            vec![
                (&keys[1], Call::Admin(AdminCall::Approve(id))),
                (&keys[2], Call::Admin(AdminCall::Approve(id))),
            ],
        );
        let approval = w.block(txs).await;
        let upgrade = PendingUpgrade {
            rules_version: 3,
            height: target,
            not_before_ms: approval.timestamp + RULES_NOTICE_MS,
        };
        assert_eq!(w.node(0).state().kernel.pending_upgrade, Some(upgrade));
        for i in 0..4 {
            w.stop(i);
        }
        w.context
            .sleep(Duration::from_millis(RULES_NOTICE_MS))
            .await;
        for i in 0..4 {
            w.start(i);
        }

        // Finalize blocks up to `target - 1`. At `target - 1`, every validator finishes the block,
        // writes a clean snapshot at `target - 1`, and stops `App::run` cleanly without panicking.
        w.run_to(target - 1).await;
        assert_eq!(w.height, target - 1);

        for i in 0..4 {
            assert_eq!(
                w.node(i).height(),
                target - 1,
                "validator {i} finalized H - 1"
            );
            assert_eq!(
                w.node(i).root_at(target - 1),
                Some(w.roots[&(target - 1)]),
                "validator {i} state root at H - 1"
            );
        }

        // Wait for every validator's `App::run` task to exit cleanly (not aborted, not panicked).
        for i in 0..4 {
            let node = w.nodes[i].take().expect("validator running");
            select! {
                res = node.task => {
                    res.expect("validator stopped cleanly without panicking");
                },
                _ = w.context.sleep(Duration::from_secs(5)) => {
                    panic!("validator {i} did not stop cleanly at height - 1");
                },
            }
        }

        // Verify a clean snapshot at `target - 1` is on disk and restarting the same old binary
        // immediately recovers at `target - 1` and reports `halted() == Some(upgrade)`.
        let (store, recovered) = Store::open(w.dir(0).join("chain"), KEPT_BLOCKS).unwrap();
        assert!(
            recovered.snapshots.iter().any(|(h, _)| *h == target - 1),
            "validator wrote a clean snapshot at H - 1"
        );
        let seen = Arc::new(Seen::default());
        let (switch, _switches) = mpsc::unbounded_channel();
        let channel = |channel| Channel {
            channel,
            me: w.local.validator_key(0).public_key(),
            out: w.out.clone(),
        };
        let (app, _mailbox) = App::new(
            w.context.child("restart_check"),
            app::Config {
                key: w.local.validator_key(0),
                share: w.local.share(0),
                genesis: w.local.chain(),
                block_interval: w.interval,
                sink: seen,
                switch,
                durable: Durable {
                    store: Some(store),
                    recovered,
                    keys: None,
                    snapshot_blocks: w.snapshot_blocks,
                    max_snapshot_bytes: sync::MAX_SNAPSHOT_BYTES,
                },
            },
            channel(3),
            channel(4),
            channel(5),
            channel(6),
        );
        assert_eq!(app.halted(), Some(upgrade));
    });
}

#[test]
fn the_chain_id_names_what_genesis_fixes_and_ignores_what_a_rules_version_may_change() {
    let genesis = local(4).genesis();
    let id = genesis.chain_id();

    // What a rules version may change on the same chain leaves the id alone: the node's rules,
    // the table layer's rules, the wallet's, and every parameter outside `describe::frozen`.
    let mut node = genesis.clone();
    node.node.delay_steps += 1;
    node.node.reads_per_ten_seconds += 1;
    assert_eq!(node.chain_id(), id, "the node's rules are not in the id");
    let mut wallet = genesis.clone();
    wallet.wallet.uv_required = !wallet.wallet.uv_required;
    assert_eq!(
        wallet.chain_id(),
        id,
        "the wallet's rules are not in the id"
    );
    let mut notice = genesis.clone();
    notice.params.notice_short_days += 1;
    notice.params.upgrade_lead_blocks += 1;
    notice.params.credit_keep_ppb -= 1;
    assert_eq!(
        notice.chain_id(),
        id,
        "a governed parameter is not in the id"
    );

    // What genesis fixes for the life of the chain is.
    let mut name = genesis.clone();
    name.name.push('x');
    assert_ne!(name.chain_id(), id, "the network's name is in the id");
    let mut frozen = genesis.clone();
    frozen.params.epoch_pool += 1;
    assert_ne!(frozen.chain_id(), id, "the frozen economics are in the id");
    let mut treasury = genesis.clone();
    treasury.params.keys.treasury = AccountId([0xEE; 32]);
    assert_ne!(treasury.chain_id(), id, "the project's keys are in the id");
    let mut output = genesis.clone();
    output.output.push(0);
    assert_ne!(output.chain_id(), id, "the first term's key is in the id");
}
