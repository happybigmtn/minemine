//! One validator of the local network: p2p, threshold consensus, the application and a gateway.
use crate::{
    app::{App, Config as AppConfig},
    gateway::Hub,
    local::Local,
    types::{genesis_digest, Digest, Scheme, CONSENSUS_NAMESPACE, NAMESPACE},
};
use commonware_codec::Encode;
use commonware_consensus::{
    simplex::{self, elector::RoundRobin, Engine, Floor, ForwardPolicy, SkipPolicy},
    types::{Epoch, ViewDelta},
};
use commonware_cryptography::{ChaCha20Poly1305, Sha256, Signer as _};
use commonware_p2p::{authenticated, max_message_size, Manager as _};
use commonware_runtime::{buffer::paged::CacheRef, tokio, Quota, Runner, Strategizer, Supervisor as _};
use commonware_stream::{
    cups::{self, Cups},
    sake::{self, Sake},
};
use commonware_utils::{union, NZDuration, NZUsize, NZU16, NZU32};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    time::Duration,
};

const MAX_BLOCK_BYTES: usize = 1024 * 1024;

pub struct Args {
    pub local: Local,
    pub index: usize,
    pub storage: String,
    pub block_interval: Duration,
    pub leader_timeout: Duration,
}

pub fn run(args: Args) {
    let Args { local, index, storage, block_interval, leader_timeout } = args;
    let signer = local.validator_key(index);
    let validators = local.validators();
    let me = signer.public_key();
    let (sharing, share) = local.share(index);
    let identity = *sharing.public();
    let namespace = CONSENSUS_NAMESPACE.to_vec();
    let scheme = Scheme::signer(&namespace, validators.clone(), sharing, share).expect("the share belongs to a validator");

    let localhost = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let listen = SocketAddr::new(localhost, local.p2p_port(index));
    let bootstrappers = if index == 0 { Vec::new() } else { vec![(local.validator_key(0).public_key(), SocketAddr::new(localhost, local.p2p_port(0)).into())] };
    let payload = simplex::max_payload_size::<Scheme, Digest>(validators.len() as u32);
    let p2p = authenticated::discovery::Config::local(
        Cups::<_, ChaCha20Poly1305>::new(
            Sake { signer, synchrony_bound: Duration::from_secs(5), max_handshake_age: Duration::from_secs(10), version: sake::Version::V1 },
            cups::Version::V1,
        ),
        &union(NAMESPACE, b"_P2P"),
        listen,
        listen,
        bootstrappers,
        authenticated::peer_set_limit(&validators, &me),
        max_message_size(&[payload, MAX_BLOCK_BYTES]),
        NZUsize!(4096),
    );

    let params = local.params();
    let hub = Hub::new(&identity.encode(), &namespace, &params);
    let gateway = TcpListener::bind(SocketAddr::new(localhost, local.gateway_port(index))).expect("the gateway port is free");
    hub.serve(gateway);

    let executor = tokio::Runner::new(tokio::Config::new().with_storage_directory(storage));
    executor.start(|context| async move {
        let (mut network, mut oracle) = authenticated::discovery::Network::new(context.child("network"), p2p);
        oracle.track(0, validators.clone());
        let rate = Quota::per_second(NZU32!(1000));
        let votes = network.register(0, rate);
        let certificates = network.register(1, rate);
        let resolver = network.register(2, rate);
        let (block_sender, block_receiver) = network.register(3, rate);
        let (tx_sender, tx_receiver) = network.register(4, rate);

        let (app, mailbox) = App::new(
            context.child("app"),
            AppConfig { scheme: scheme.clone(), params, genesis: local.genesis(), block_interval, hub: hub.clone() },
            block_sender,
            tx_sender,
        );
        hub.connect(mailbox.0.clone());
        crate::app::pump_blocks(context.child("blocks"), block_receiver, mailbox.clone());
        crate::app::pump_txs(context.child("txs"), tx_receiver, mailbox.clone());

        let engine = Engine::new(
            context.child("engine"),
            simplex::Config {
                scheme,
                elector: RoundRobin::<Sha256>::default(),
                blocker: oracle,
                automaton: mailbox.clone(),
                relay: mailbox.clone(),
                reporter: mailbox,
                partition: String::from("consensus"),
                mailbox_size: NZUsize!(1024),
                epoch: Epoch::new(crate::types::EPOCH),
                floor: Floor::Genesis(genesis_digest()),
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
        network.start();
        engine.start(votes, certificates, resolver);
        app.run().await;
    });
}
