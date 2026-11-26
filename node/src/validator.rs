//! One validator: the peer-to-peer network, the application, and one consensus engine for each
//! term. The first term's engine starts with the process. When the application finalizes the
//! block that ends a term it announces the next one, and a new engine is started on that block
//! with the new key; the old engine is left running a short while, so that a validator a block
//! behind can still fetch the last certificate, and is then stopped.
use crate::{
    app::{pump, App, Config as AppConfig, Durable, Mailbox, Msg, Sink, Switch},
    dkg,
    genesis_file::GenesisFile,
    keystore::{read_key_file, KeyStore},
    local::Local,
    store::Store,
    sync::KEPT_BLOCKS,
    types::{consensus_namespace_for, dec, key_of, Digest, Key, Scheme, MAX_BLOCK_BYTES, P2P_NAMESPACE},
};
use commonware_consensus::{
    simplex::{self, elector::RoundRobin, Engine, ForwardPolicy, SkipPolicy},
    types::{Epoch, ViewDelta},
};
use commonware_cryptography::{
    bls12381::primitives::group::Share, ed25519, ChaCha20Poly1305, Sha256, Signer as _,
};
use commonware_p2p::{
    authenticated, max_message_size, utils::mux, Address, AddressableManager as _,
    AddressableTrackedPeers, Ingress,
};
use commonware_runtime::{
    buffer::paged::CacheRef, tokio, Clock as _, Quota, Runner, Spawner as _, Strategizer,
    Supervisor as _,
};
use commonware_stream::{
    cups::{self, Cups},
    sake::{self, Sake},
};
use commonware_utils::{
    channel::mpsc,
    ordered::{Map as OrderedMap, Set},
    union, NZDuration, NZUsize, NZU16, NZU32,
};
use mine_core::Hash;
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tracing::{info, warn};

/// Which P2P transport profile a validator runs with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P2pProfile {
    /// Production WAN/multi-host configuration (`Config::recommended`, private IPs rejected).
    Production,
    /// Single-host loopback test/scratch configuration (all addresses on `127.0.0.1` / `::1`).
    Loopback,
}

impl P2pProfile {
    /// Select [`P2pProfile::Loopback`] only when `listen` and every peer address are
    /// loopback; every non-loopback deployment uses [`P2pProfile::Production`].
    #[must_use]
    pub fn from_addresses(
        listen: SocketAddr,
        peers: &[(ed25519::PublicKey, Ingress)],
    ) -> P2pProfile {
        let all_loopback = listen.ip().is_loopback()
            && peers
                .iter()
                .all(|(_, ingress)| ingress.ip().is_some_and(|ip| ip.is_loopback()));
        if all_loopback {
            P2pProfile::Loopback
        } else {
            P2pProfile::Production
        }
    }
}

/// Build the validator's `authenticated::lookup` P2P configuration from
/// [`authenticated::lookup::Config::recommended`].
///
/// Production deployments use `Config::recommended` verbatim (`allow_private_ips = false`,
/// production cooldowns, handshake rate limits, and dial cadence). Only single-host loopback
/// runs relax private-IP and per-IP handshake limits so peers sharing `127.0.0.1` can connect.
#[must_use]
pub fn p2p_config(
    profile: P2pProfile,
    signer: ed25519::PrivateKey,
    chain_id: &Hash,
    listen: SocketAddr,
    validators: &Set<ed25519::PublicKey>,
) -> authenticated::lookup::Config<Cups<Sake<ed25519::PrivateKey>, ChaCha20Poly1305>> {
    let me = signer.public_key();
    let payload = mux::prefixed(simplex::max_payload_size::<Scheme, Digest>(dkg::MAX_PLAYERS));
    let mut cfg = authenticated::lookup::Config::recommended(
        Cups::<_, ChaCha20Poly1305>::new(
            Sake {
                signer,
                synchrony_bound: Duration::from_secs(5),
                max_handshake_age: Duration::from_secs(10),
                version: sake::Version::V1,
            },
            cups::Version::V1,
        ),
        &union(P2P_NAMESPACE, chain_id),
        listen,
        authenticated::peer_set_limit(validators, &me),
        max_message_size(&[payload, MAX_BLOCK_BYTES + 16]),
        NZUsize!(4096),
    );
    if profile == P2pProfile::Loopback {
        cfg.allow_private_ips = true;
        cfg.peer_connection_cooldown = Duration::from_secs(1);
        cfg.allowed_handshake_rate_per_ip = Quota::per_second(NZU32!(16));
        cfg.dial_frequency = Duration::from_millis(500);
    }
    cfg
}

/// Legacy constant retained only for source compatibility; term channels are now multiplexed over
/// 3 fixed P2P channels via [`commonware_p2p::utils::mux::Muxer`] with no upper bound on terms.
pub const MAX_TERMS: u64 = u64::MAX;

/// How a validator obtains its genesis state, identity key, term-0 share, and peers.
#[allow(clippy::large_enum_variant)]
pub enum Network {
    /// Deterministic local test network (tests and localnet only).
    Local {
        /// The local network configuration.
        local: Local,
        /// Which validator this process runs.
        index: usize,
    },
    /// File-backed genesis with OS-random keys and an offline-dealt term-0 share.
    File {
        /// The loaded and validated genesis file.
        genesis: GenesisFile,
        /// Optional `DRPSNAP3` Mode 1 snapshot for balance-preserving regenesis boot (`H_cut + 1`).
        genesis_snapshot: Option<PathBuf>,
        /// Optional advertised external P2P socket address for WAN deployments.
        external_addr: Option<SocketAddr>,
        /// Optional loopback P2P base port override (changes sockets only, never `chain_id`).
        p2p_base_port: Option<u16>,
        /// Which validator this process runs.
        index: usize,
        /// This validator's identity private key, read from a mode-0600 file.
        signer: ed25519::PrivateKey,
        /// This validator's term-0 threshold share, read from a mode-0600 file.
        share: Share,
    },
}

/// What a validator is started with.
pub struct Args {
    /// Network configuration (file-backed genesis or explicit local test network).
    pub network: Network,
    /// Where its journals go.
    pub storage: String,
    /// The least time between two blocks.
    pub block_interval: Duration,
    /// How long a leader has before its view is skipped.
    pub leader_timeout: Duration,
    /// How long a leader may be silent, while a quorum is not, before its views are skipped
    /// at once (`skip_timeouts`).
    pub skip_after: Duration,
    /// The file that holds the key the shares are sealed under. Without one, shares are kept
    /// in memory only and a restart after a rekey comes back without its share.
    pub share_key: Option<PathBuf>,
    /// Blocks between two snapshots.
    pub snapshot_blocks: u64,
    /// The longest snapshot this validator will fetch from a peer.
    pub max_snapshot_bytes: u64,
    /// The gateway finalized blocks go to.
    pub sink: Arc<dyn Sink>,
    /// Called once with the mailbox transactions are handed in through.
    pub connect: Box<dyn FnOnce(Mailbox) + Send>,
}

/// Run the validator. Does not return.
pub fn run(args: Args) {
    let Args {
        network,
        storage,
        block_interval,
        leader_timeout,
        skip_after,
        share_key,
        snapshot_blocks,
        max_snapshot_bytes,
        sink,
        connect,
    } = args;
    let (signer, validators, peer_addrs, share, genesis, listen, is_local, file_meta) = match network {
        Network::Local { local, index } => {
            let signer = local.validator_key(index);
            let validators = local.validator_set();
            let share = local.share(index);
            let genesis = local.chain();
            let listen = local.p2p_addr(index);
            let mut peer_addrs = BTreeMap::new();
            for i in 0..local.validators {
                peer_addrs.insert(
                    key_of(&local.validator_key(i).public_key()),
                    local.p2p_addr(i),
                );
            }
            (signer, validators, peer_addrs, share, genesis, listen, true, None)
        }
        Network::File {
            genesis: gf,
            genesis_snapshot,
            external_addr,
            p2p_base_port,
            index,
            signer,
            share,
        } => {
            let op = gf
                .operator(index)
                .expect("validator index is in the genesis file");
            let my_key = key_of(&signer.public_key());
            assert_eq!(
                my_key, op.public_key,
                "identity key does not match operator[{index}] publicKey in genesis file"
            );
            let validators = gf
                .validator_set()
                .expect("genesis file validator set is valid");
            let snap_bytes = genesis_snapshot.as_ref().map(|path| {
                std::fs::read(path).expect("the --genesis-snapshot file can be read")
            });
            let genesis = if let Some(raw) = &snap_bytes {
                let snap = crate::drpsnap3::CanonSnapshot::decode(raw)
                    .expect("the --genesis-snapshot file decodes as DRPSNAP3");
                let gen = gf.to_genesis().expect("file-backed genesis validates");
                crate::exec::Chain::from_drpsnap3_regenesis(&gen, &snap)
                    .expect("regenesis snapshot restores cleanly onto genesis")
            } else {
                gf.chain().expect("file-backed genesis builds")
            };
            let listen = match p2p_base_port {
                Some(bp) if op.p2p.ip().is_loopback() => {
                    SocketAddr::new(op.p2p.ip(), bp + index as u16)
                }
                _ => op.p2p,
            };
            let mut peer_addrs = BTreeMap::new();
            for (pi, peer) in gf.operators.iter().enumerate() {
                let base_addr = match p2p_base_port {
                    Some(bp) if peer.p2p.ip().is_loopback() => {
                        SocketAddr::new(peer.p2p.ip(), bp + pi as u16)
                    }
                    _ => peer.p2p,
                };
                let addr = if peer.public_key == my_key {
                    external_addr.unwrap_or(base_addr)
                } else {
                    base_addr
                };
                peer_addrs.insert(peer.public_key, addr);
            }
            (
                signer,
                validators,
                peer_addrs,
                share,
                genesis,
                listen,
                false,
                Some((gf, snap_bytes)),
            )
        }
    };
    let me = signer.public_key();
    let me_key = key_of(&me);

    // Build initial authenticated::lookup primary peer table (pubkey -> Address).
    let build_peer_table = |keys: &[Key]| -> AddressableTrackedPeers<ed25519::PublicKey> {
        let pairs: Vec<(ed25519::PublicKey, Address)> = keys
            .iter()
            .filter_map(|k| {
                let pk = dec::<ed25519::PublicKey>(k)?;
                let addr = peer_addrs.get(k).copied()?;
                Some((pk, Address::from(addr)))
            })
            .collect();
        let map = OrderedMap::try_from(pairs).expect("operator peer set has unique public keys");
        AddressableTrackedPeers::primary(map)
    };
    let initial_keys: Vec<Key> = validators.iter().map(key_of).collect();
    let initial_peers = build_peer_table(&initial_keys);

    // What this validator had on disk when it stopped: the chain under `<storage>/chain`, its
    // shares under `<storage>/shares`. Consensus keeps its own journal beside them.
    let chain_dir = PathBuf::from(&storage).join("chain");
    let (store, recovered) = Store::open(chain_dir.clone(), KEPT_BLOCKS)
        .expect("the chain's directory under the storage directory can be opened");
    if let Some((gf, snap_bytes)) = file_meta {
        let _ = gf.save(&chain_dir.join("genesis.json"));
        if let Some(raw) = snap_bytes {
            let _ = std::fs::write(chain_dir.join("genesis_snapshot.drpsnap3"), raw);
        }
    }
    let keys = share_key.map(|path| {
        let key = read_key_file(&path).expect("the share key file holds a key");
        KeyStore::open(
            PathBuf::from(&storage).join("shares"),
            &key,
            genesis.config.chain_id,
            me_key,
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
        max_snapshot_bytes,
    };
    let (certification_timeout, timeout_retry, skip_timeout) =
        skip_timeouts(leader_timeout, skip_after);

    // Authenticated lookup P2P: explicit registry/genesis peer table with production
    // `Config::recommended` limits (no untrusted public discovery gossip; COMMONWARE-MAP.md §1).
    let payload = mux::prefixed(simplex::max_payload_size::<Scheme, Digest>(dkg::MAX_PLAYERS));
    let handshake = Cups::<_, ChaCha20Poly1305>::new(
        Sake {
            signer: signer.clone(),
            synchrony_bound: Duration::from_secs(5),
            max_handshake_age: Duration::from_secs(10),
            version: sake::Version::V1,
        },
        cups::Version::V1,
    );
    let ns = union(P2P_NAMESPACE, &genesis.config.chain_id);
    let max_peers = authenticated::peer_set_limit(&validators, &me);
    let max_msg = max_message_size(&[payload, MAX_BLOCK_BYTES + 16]);
    let mut p2p = if is_local {
        authenticated::lookup::Config::local(
            handshake,
            &ns,
            listen,
            max_peers,
            max_msg,
            NZUsize!(4096),
        )
    } else {
        let profile = if listen.ip().is_loopback()
            && peer_addrs.values().all(|a| a.ip().is_loopback())
        {
            P2pProfile::Loopback
        } else {
            P2pProfile::Production
        };
        let mut cfg = p2p_config(
            profile,
            signer.clone(),
            &genesis.config.chain_id,
            listen,
            &validators,
        );
        // Allow RFC1918 addresses when running a file-backed private-VPC scratch net.
        if profile == P2pProfile::Production
            && peer_addrs
                .values()
                .all(|a| a.ip().is_loopback() || is_private_ip(a.ip()))
        {
            cfg.allow_private_ips = true;
        }
        cfg
    };
    let _ = &mut p2p;

    let executor = tokio::Runner::new(tokio::Config::new().with_storage_directory(storage));
    executor.start(|context| async move {
        let (mut network, mut oracle) =
            authenticated::lookup::Network::new(context.child("network"), p2p);
        oracle.track(0, initial_peers);

        // Tightened per-channel quotas (COMMONWARE-MAP.md §2).
        let (block_sender, block_receiver) = network.register(3, Quota::per_second(NZU32!(60)));
        let (tx_sender, tx_receiver) = network.register(4, Quota::per_second(NZU32!(200)));
        let (ceremony_sender, ceremony_receiver) =
            network.register(5, Quota::per_second(NZU32!(20)));
        let (sync_sender, sync_receiver) = network.register(6, Quota::per_second(NZU32!(20)));

        // Fixed 3-channel consensus transport multiplexed by `term: u64` via Commonware `Muxer`,
        // permanently eliminating the old `MAX_TERMS = 6` hard panic (COMMONWARE-MAP.md §3 item 1).
        let consensus_rate = Quota::per_second(NZU32!(256));
        let (v_tx, v_rx) = network.register(10, consensus_rate);
        let (c_tx, c_rx) = network.register(11, consensus_rate);
        let (r_tx, r_rx) = network.register(12, consensus_rate);
        let (votes_muxer, mut votes_mux) =
            mux::Muxer::new(context.child("mux_votes"), v_tx, v_rx);
        let (certs_muxer, mut certs_mux) =
            mux::Muxer::new(context.child("mux_certs"), c_tx, c_rx);
        let (resolver_muxer, mut resolver_mux) =
            mux::Muxer::new(context.child("mux_resolver"), r_tx, r_rx);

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
        // wherever it stopped otherwise. If the validator already stands at `height - 1` for an
        // unsupported pending rules upgrade, skip starting consensus and exit cleanly.
        if app.halted().is_none() {
            let _ = switch.send(app.first_switch());
        }
        drop(switch);
        network.start();
        let _votes_mux_handle = votes_muxer.start();
        let _certs_mux_handle = certs_muxer.start();
        let _resolver_mux_handle = resolver_muxer.start();
        context.child("application").spawn(move |_| app.run());

        let mut started_terms = std::collections::BTreeSet::<u64>::new();
        let mut running: Option<commonware_runtime::Handle<()>> = None;
        while let Some(Switch { term, scheme, floor, set }) = switches.recv().await {
            if !started_terms.insert(term) {
                // The term's engine is already running.
                continue;
            }
            if term > 0 {
                let peers = build_peer_table(&set);
                oracle.track(term, peers);
            }
            let Ok(votes) = votes_mux.register(term).await else {
                warn!(term, "votes muxer closed before registering term");
                break;
            };
            let Ok(certificates) = certs_mux.register(term).await else {
                warn!(term, "certificates muxer closed before registering term");
                break;
            };
            let Ok(resolver) = resolver_mux.register(term).await else {
                warn!(term, "resolver muxer closed before registering term");
                break;
            };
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
                    certification_timeout,
                    timeout_retry,
                    fetch_timeout: NZDuration!(Duration::from_secs(1)),
                    fetch_retry_delay: Duration::from_millis(100),
                    view_retention: ViewDelta::new(10),
                    skip: SkipPolicy::Enabled { timeout: skip_timeout, budget: simplex::SkipBudget::Participants },
                    page_cache: CacheRef::new(NZU16!(16_384), NZUsize!(10_000)),
                    strategy: context.strategy(NZUsize!(2)),
                    forward: ForwardPolicy::Disabled,
                    track_historical_votes: false,
                },
            );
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
        if let Some(handle) = running.take() {
            handle.abort();
        }
        info!("validator stopped cleanly");
    });
}

fn is_private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

/// The domain-separated consensus signing namespace for `chain_id`.
#[must_use]
pub fn consensus_namespace_for_chain(chain_id: &[u8; 32]) -> Vec<u8> {
    consensus_namespace_for(chain_id)
}

/// The engine's three other timeouts, from the leader's timeout and from how long a silent
/// leader is waited for before its views are skipped at once: the certification timeout, the
/// interval at which a vote to skip a view is sent again, and the skip timeout.
///
/// The library skips a leader's views without waiting when that leader has sent nothing for
/// the skip timeout while a quorum of the others has (`simplex::SkipPolicy`). It asks that the
/// skip timeout be longer than both of the others. The retry interval was ten leader timeouts,
/// which put the skip timeout at eleven seconds; a retry is one small vote from each validator
/// that is stuck in a view, so it costs nothing to send it as often as the certification
/// timeout, and then the skip timeout can be as short as the caller asks, down to just above
/// two leader timeouts.
pub fn skip_timeouts(
    leader_timeout: Duration,
    skip_after: Duration,
) -> (Duration, Duration, Duration) {
    let certification = leader_timeout * 2;
    let retry = certification;
    let skip = skip_after.max(certification + Duration::from_millis(1));
    (certification, retry, skip)
}

/// The domain-separated namespace consensus signs under for `chain_id`, for whoever builds a verifier.
#[must_use]
pub fn consensus_namespace(chain_id: &Hash) -> Vec<u8> {
    consensus_namespace_for(chain_id)
}
