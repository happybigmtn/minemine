//! One validator: the peer-to-peer network, the application, and one consensus engine for each
//! term. The first term's engine starts with the process. When the application finalizes the
//! block that ends a term it announces the next one, and a new engine is started on that block
//! with the new key; the old engine is left running a short while, so that a validator a block
//! behind can still fetch the last certificate, and is then stopped.
use crate::{
    app::{pump, App, Config as AppConfig, Durable, Mailbox, Msg, Sink, Switch},
    dkg,
    keystore::{read_key_file, KeyStore},
    local::Local,
    store::Store,
    sync::KEPT_BLOCKS,
    types::{key_of, Digest, Scheme, CONSENSUS_NAMESPACE, MAX_BLOCK_BYTES, P2P_NAMESPACE},
};
use commonware_consensus::{
    simplex::{self, elector::RoundRobin, Engine, ForwardPolicy, SkipPolicy},
    types::{Epoch, ViewDelta},
};
use commonware_cryptography::{ChaCha20Poly1305, Sha256, Signer as _};
use commonware_p2p::{authenticated, max_message_size, Manager as _};
use commonware_runtime::{
    buffer::paged::CacheRef, tokio, Clock as _, Quota, Runner, Spawner as _, Strategizer,
    Supervisor as _,
};
use commonware_stream::{
    cups::{self, Cups},
    sake::{self, Sake},
};
use commonware_utils::{channel::mpsc, union, NZDuration, NZUsize, NZU16, NZU32};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tracing::{info, warn};

/// How many terms one run of a validator can live through: each needs three channels of the
/// network, and they are registered before the network starts.
pub const MAX_TERMS: u64 = 6;

/// What a validator is started with.
pub struct Args {
    /// The local network.
    pub local: Local,
    /// Which validator this is.
    pub index: usize,
    /// Where its journals go.
    pub storage: String,
    /// The least time between two blocks.
    pub block_interval: Duration,
    /// How long a leader has before its view is skipped.
    pub leader_timeout: Duration,
    /// The file that holds the key the shares are sealed under. Without one, shares are kept
    /// in memory only and a restart after a rekey comes back without its share.
    pub share_key: Option<PathBuf>,
    /// Blocks between two snapshots.
    pub snapshot_blocks: u64,
    /// The gateway finalized blocks go to.
    pub sink: Arc<dyn Sink>,
    /// Called once with the mailbox transactions are handed in through.
    pub connect: Box<dyn FnOnce(Mailbox) + Send>,
}

/// Run the validator. Does not return.
pub fn run(args: Args) {
    let Args {
        local,
        index,
        storage,
        block_interval,
        leader_timeout,
        share_key,
        snapshot_blocks,
        sink,
        connect,
    } = args;
    let signer = local.validator_key(index);
    let validators = local.validator_set();
    let me = signer.public_key();
    let share = local.share(index);
    let genesis = local.chain();

    // What this validator had on disk when it stopped: the chain under `<storage>/chain`, its
    // shares under `<storage>/shares`. Consensus keeps its own journal beside them.
    let (store, recovered) = Store::open(PathBuf::from(&storage).join("chain"), KEPT_BLOCKS)
        .expect("the chain's directory under the storage directory can be opened");
    let keys = share_key.map(|path| {
        let key = read_key_file(&path).expect("the share key file holds a key");
        KeyStore::open(
            PathBuf::from(&storage).join("shares"),
            &key,
            genesis.config.chain_id,
            key_of(&me),
        )
        .expect("the shares' directory under the storage directory can be opened")
    });
    if keys.is_none() {
        warn!("no --share-key: key shares are kept in memory only and do not survive a restart");
    }
    let durable = Durable {
        store: Some(store),
        recovered,
        keys,
        snapshot_blocks,
    };

    // Each validator listens on its own host's address and is dialed there. Every other
    // validator is a bootstrapper, so that the network forms whichever of them is up first.
    let listen = local.p2p_addr(index);
    let bootstrappers = (0..local.validators)
        .filter(|&i| i != index)
        .map(|i| {
            (
                local.validator_key(i).public_key(),
                local.p2p_addr(i).into(),
            )
        })
        .collect();
    let payload = simplex::max_payload_size::<Scheme, Digest>(dkg::MAX_PLAYERS);
    let p2p = authenticated::discovery::Config::local(
        Cups::<_, ChaCha20Poly1305>::new(
            Sake {
                signer: signer.clone(),
                synchrony_bound: Duration::from_secs(5),
                max_handshake_age: Duration::from_secs(10),
                version: sake::Version::V1,
            },
            cups::Version::V1,
        ),
        &union(P2P_NAMESPACE, &genesis.config.chain_id),
        listen,
        listen,
        bootstrappers,
        authenticated::peer_set_limit(&validators, &me),
        max_message_size(&[payload, MAX_BLOCK_BYTES + 16]),
        NZUsize!(4096),
    );

    let executor = tokio::Runner::new(tokio::Config::new().with_storage_directory(storage));
    executor.start(|context| async move {
        let (mut network, mut oracle) = authenticated::discovery::Network::new(context.child("network"), p2p);
        oracle.track(0, validators.clone());
        let rate = Quota::per_second(NZU32!(1000));
        let (block_sender, block_receiver) = network.register(3, rate);
        let (tx_sender, tx_receiver) = network.register(4, rate);
        let (ceremony_sender, ceremony_receiver) = network.register(5, rate);
        let (sync_sender, sync_receiver) = network.register(6, rate);
        let mut term_channels: Vec<_> = (0..MAX_TERMS)
            .map(|t| Some((network.register(10 + 3 * t, rate), network.register(11 + 3 * t, rate), network.register(12 + 3 * t, rate))))
            .collect();

        let (switch, mut switches) = mpsc::unbounded_channel::<Switch>();
        let (mut app, mailbox) = App::new(
            context.child("app"),
            AppConfig { key: signer, share, genesis, block_interval, sink, switch: switch.clone(), durable },
            block_sender,
            tx_sender,
            ceremony_sender,
            sync_sender,
        );
        connect(mailbox.clone());
        pump(context.child("blocks"), block_receiver, mailbox.clone(), |from, bytes| Msg::Wire { from, bytes });
        pump(context.child("txs"), tx_receiver, mailbox.clone(), |_, bytes| Msg::Tx { bytes: bytes.to_vec(), gossip: false });
        pump(context.child("ceremony"), ceremony_receiver, mailbox.clone(), |from, bytes| Msg::Ceremony { from, bytes });
        pump(context.child("sync"), sync_receiver, mailbox.clone(), |from, bytes| Msg::Sync { from, bytes });
        // The engine of the term the validator stands in: the first term on a new disk, and
        // wherever it stopped otherwise.
        let _ = switch.send(app.first_switch());
        network.start();
        context.child("application").spawn(move |_| app.run());

        let mut running = None;
        while let Some(Switch { term, scheme, floor, set }) = switches.recv().await {
            if term >= MAX_TERMS {
                panic!("this run was started with channels for {MAX_TERMS} terms, and term {term} is beyond them");
            }
            let Some(channels) = term_channels.get_mut(term as usize).and_then(Option::take) else {
                // The term's engine is already running.
                continue;
            };
            if let Some(set) = dkg::set_of(&set).filter(|_| term > 0) {
                oracle.track(term, set);
            }
            let engine = Engine::new(
                context.child("engine").with_attribute("term", term),
                simplex::Config {
                    scheme,
                    elector: RoundRobin::<Sha256>::default(),
                    blocker: oracle.clone(),
                    automaton: mailbox.clone(),
                    relay: mailbox.clone(),
                    reporter: mailbox.clone(),
                    partition: format!("consensus-{term}"),
                    mailbox_size: NZUsize!(1024),
                    epoch: Epoch::new(term),
                    floor,
                    replay_buffer: NZUsize!(1024 * 1024),
                    write_buffer: NZUsize!(1024 * 1024),
                    leader_timeout,
                    certification_timeout: leader_timeout * 2,
                    timeout_retry: leader_timeout * 10,
                    fetch_timeout: NZDuration!(Duration::from_secs(1)),
                    fetch_retry_delay: Duration::from_millis(100),
                    view_retention: ViewDelta::new(10),
                    skip: SkipPolicy::Enabled { timeout: leader_timeout * 11, budget: simplex::SkipBudget::Participants },
                    page_cache: CacheRef::new(NZU16!(16_384), NZUsize!(10_000)),
                    strategy: context.strategy(NZUsize!(2)),
                    forward: ForwardPolicy::Disabled,
                    track_historical_votes: false,
                },
            );
            let (votes, certificates, resolver) = channels;
            let handle = engine.start(votes, certificates, resolver);
            info!(term, "consensus started for the term");
            if let Some(old) = running.replace(handle) {
                let timer = context.child("retire").with_attribute("term", term);
                timer.spawn(move |timer| async move {
                    timer.sleep(Duration::from_secs(10)).await;
                    old.abort();
                });
            }
        }
    });
}

/// The namespace consensus signs under, for whoever builds a verifier.
pub const fn consensus_namespace() -> &'static [u8] {
    CONSENSUS_NAMESPACE
}
