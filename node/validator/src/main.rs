//! The validator binary, and the clients that measure a local network.
//!
//! `validator` runs one validator with its gateway. `bots` plays whole heats through the
//! gateways as agents. `standing` measures the lowest tier's standing start. `advance` casts
//! the validators' votes to move from Home to Spread, which makes a rekey due. `load` opens
//! many subscribers on one gateway and measures what it carries. `miners` mines with many
//! scripted accounts through one gateway and reports what the chain did with them.
#![forbid(unsafe_code)]

mod miners;

use clap::{Parser, Subcommand};
use commonware_cryptography::Signer as _;
use mine_core::{hex, Json};
use mine_gateway::{
    agent::{percentile, summarize, Agent, Conn, HeatReport},
    hub::Hub,
};
use mine_kernel::{AccountId, TxBody};
use mine_node::{
    local::Local,
    types::{key_of, Call, Tx},
    validator,
};
use mine_registry::{Motion, Stage};
use std::{
    net::{IpAddr, SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[derive(Parser)]
struct Cli {
    /// How many validators the local network has.
    #[arg(long, default_value_t = 4)]
    validators: usize,
    /// How many funded player accounts the genesis has.
    #[arg(long, default_value_t = 256)]
    players: usize,
    #[arg(long, default_value_t = 4300)]
    base_port: u16,
    /// When the network starts, in milliseconds since the Unix epoch. Every process of one
    /// network is given the same.
    #[arg(long)]
    start_ms: u64,
    /// The tick of the batched tiers, in milliseconds.
    #[arg(long, default_value_t = 60_000)]
    tick_ms: i64,
    /// The steps of the stand-in delay.
    #[arg(long, default_value_t = 200_000)]
    delay_steps: u32,
    /// Blocks a ceremony's dealers have for their logs.
    #[arg(long, default_value_t = 100)]
    ceremony_blocks: u64,
    /// Blocks between a ceremony's result and the takeover.
    #[arg(long, default_value_t = 40)]
    takeover_blocks: u64,
    /// The address of each validator's host, in validator order, separated by commas. Leave it
    /// out when every validator runs on this machine.
    #[arg(long, value_delimiter = ',')]
    hosts: Vec<IpAddr>,
    /// Seat public tables without their game's minimum of house seats (GDD section 7, decision
    /// 62): eight people then fill a table alone. The minimum is on unless this is given; it is
    /// a rule of the chain, so every process of a network is given the same.
    #[arg(long)]
    no_house_min: bool,
    /// The opening and reveal window in milliseconds, if not the settled rules' 750. A rule of
    /// the chain: every process of a network is given the same.
    #[arg(long)]
    window_ms: Option<i64>,
    /// A test network's own figures for mining, as `name=value` separated by commas:
    /// `hour_ms`, `minutes`, `piece`, `beacon`, `grace_ms`, `proving_ms`, `claims_per_block`,
    /// `claims_per_minute`, `answers_per_block` (`mine_node::local::Tuning`). They are rules
    /// of the chain, so every process of a network is given the same.
    #[arg(long)]
    mining: Option<String>,
    /// The sites whose passkeys this network takes, as `rpId=origin` separated by commas
    /// (`mine_node::wallet::WalletRules::parse`), if not the settled `prrp.fun=https://prrp.fun`.
    /// A rule of the chain: every process of a network is given the same.
    #[arg(long)]
    passkey: Option<String>,
    /// The blocks a change of owners waits on this network, if not the settled day. A rule of
    /// the chain: every process of a network is given the same.
    #[arg(long)]
    owner_wait: Option<u64>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// One validator and its gateway.
    Validator {
        #[arg(long)]
        index: usize,
        #[arg(long)]
        storage: String,
        /// The least milliseconds between a block and its child.
        #[arg(long, default_value_t = 200)]
        block_ms: u64,
        #[arg(long, default_value_t = 1000)]
        leader_timeout_ms: u64,
        /// How long a leader may send nothing, while a quorum of the others does, before its
        /// views are skipped without waiting for the leader timeout.
        #[arg(long, default_value_t = 3000)]
        skip_after_ms: u64,
        /// A file holding the key this validator's key shares are encrypted under on disk: 32
        /// bytes, or 64 hex digits. Without it shares are kept in memory only.
        #[arg(long)]
        share_key: Option<std::path::PathBuf>,
        /// Blocks between two snapshots of the state.
        #[arg(long, default_value_t = mine_node::sync::SNAPSHOT_BLOCKS)]
        snapshot_blocks: u64,
        /// The longest snapshot this validator will fetch from a peer when it syncs, in MiB.
        /// A peer that offers a longer one is passed over.
        #[arg(long, default_value_t = mine_node::sync::MAX_SNAPSHOT_BYTES / (1024 * 1024))]
        max_snapshot_mb: u64,
        /// The address the browser gateway listens on (its port is the gateway's plus 100):
        /// loopback by default; a private interface's address for a proxy on another host.
        #[arg(long, default_value_t = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))]
        web_bind: IpAddr,
        /// The most browser connections open at once; 0 is no limit.
        #[arg(long, default_value_t = 0)]
        web_connections: usize,
        /// The most browser connections open at once from one address; 0 is no limit.
        #[arg(long, default_value_t = 0)]
        web_per_address: usize,
        /// The most browser connections one address may open in ten seconds; 0 is no limit.
        #[arg(long, default_value_t = 0)]
        web_opens_per_ten_seconds: u32,
        /// Proxies, separated by commas, whose X-Forwarded-For names a browser's address.
        #[arg(long, value_delimiter = ',')]
        web_forwarded_by: Vec<IpAddr>,
    },
    /// Agents that buy in and play whole heats through the gateways.
    Bots {
        /// Tables' worth of agents: each is `seats` agents.
        #[arg(long, default_value_t = 1)]
        tables: usize,
        #[arg(long, default_value_t = 8)]
        seats: usize,
        #[arg(long, default_value_t = 1)]
        heats: usize,
        /// The tier: 0 is the lowest, 1 to 3 are batched.
        #[arg(long, default_value_t = 0)]
        tier: u8,
        #[arg(long, default_value_t = 0)]
        first_player: usize,
        /// Send every agent to this validator's gateway first; by default agent `i` starts at
        /// gateway `i` and the agents are spread over all of them.
        #[arg(long)]
        gateway: Option<usize>,
        #[arg(long)]
        out: Option<String>,
    },
    /// The lowest tier's standing start: seven project bots wait, a newcomer is granted bound
    /// MINE and buys in.
    Standing {
        /// Which newcomer account to use: each can be granted to once.
        #[arg(long, default_value_t = 0)]
        newcomer: usize,
        #[arg(long)]
        out: Option<String>,
    },
    /// A quorum of the validators vote to advance to Spread.
    Advance,
    /// Subscribers on one gateway.
    Load {
        /// The validator whose gateway is loaded.
        #[arg(long, default_value_t = 0)]
        index: usize,
        #[arg(long, default_value_t = 100)]
        subscribers: usize,
        /// A table to stream the state of, with its proof; none streams blocks only.
        #[arg(long)]
        table: Option<u64>,
        #[arg(long, default_value_t = 20)]
        seconds: u64,
        #[arg(long)]
        out: Option<String>,
    },
    /// Scripted miners: accounts that do each minute's piece, claim it, and answer their lot.
    Miners {
        /// Accounts that mine honestly, from the genesis's players.
        #[arg(long, default_value_t = 100)]
        accounts: usize,
        /// The first player used. Players below 100 hold no mined MINE and are newcomers to
        /// mining; from 100 on they have passed a check.
        #[arg(long, default_value_t = 100)]
        first_player: usize,
        /// New accounts that mine honestly.
        #[arg(long, default_value_t = 2)]
        newcomers: usize,
        /// Accounts that claim every minute and do no work.
        #[arg(long, default_value_t = 1)]
        cheats: usize,
        /// Accounts that work and never answer their lot.
        #[arg(long, default_value_t = 1)]
        silent: usize,
        /// Hours of the network to mine.
        #[arg(long, default_value_t = 2)]
        hours: u64,
        #[arg(long, default_value_t = 8)]
        threads: usize,
        /// The validator whose gateway is used.
        #[arg(long, default_value_t = 0)]
        gateway: usize,
        /// The earliest a claim is sent after its minute opened, in milliseconds.
        #[arg(long, default_value_t = 45_000)]
        send_from_ms: u64,
        /// The latest.
        #[arg(long, default_value_t = 58_000)]
        send_to_ms: u64,
        #[arg(long, default_value_t = 60)]
        answers_a_second: u64,
        #[arg(long)]
        out: Option<String>,
    },
}

fn gateways(local: &Local) -> Vec<SocketAddr> {
    (0..local.validators)
        .map(|i| local.gateway_addr(i))
        .collect()
}

fn write(out: Option<String>, report: Json) {
    let text = report.canonical();
    match out {
        Some(path) => std::fs::write(path, text).expect("the report is written"),
        None => println!("{text}"),
    }
}

fn main() {
    let cli = Cli::parse();
    // MINE_LOG=debug shows why a validator did not propose or vote.
    let level = match std::env::var("MINE_LOG").as_deref() {
        Ok("debug") => tracing::Level::DEBUG,
        _ => tracing::Level::INFO,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();
    if let Some(text) = &cli.mining {
        let tuning = mine_node::local::Tuning::parse(text).expect("--mining names figures");
        mine_node::local::tune(tuning);
    }
    let sites = cli.passkey.as_deref().map(|text| {
        mine_node::wallet::WalletRules::parse(text).expect("--passkey names rpId=origin pairs")
    });
    mine_node::local::set_wallet(sites, cli.owner_wait);
    let local = Local {
        validators: cli.validators,
        players: cli.players,
        base_port: cli.base_port,
        start_ms: cli.start_ms,
        tick_ms: cli.tick_ms,
        delay_steps: cli.delay_steps,
        ceremony_blocks: cli.ceremony_blocks,
        takeover_blocks: cli.takeover_blocks,
        hosts: cli.hosts,
        house_min: !cli.no_house_min,
        window_ms: cli.window_ms,
    };
    assert!(
        local.hosts.is_empty() || local.hosts.len() == local.validators,
        "--hosts names {} hosts for {} validators",
        local.hosts.len(),
        local.validators
    );
    match cli.command {
        Command::Validator {
            index,
            storage,
            block_ms,
            leader_timeout_ms,
            skip_after_ms,
            share_key,
            snapshot_blocks,
            max_snapshot_mb,
            web_bind,
            web_connections,
            web_per_address,
            web_opens_per_ten_seconds,
            web_forwarded_by,
        } => {
            let hub = Hub::new(local.chain());
            let listener =
                TcpListener::bind(local.gateway_addr(index)).expect("the gateway port is free");
            hub.serve(listener);
            // The same gateway for a browser, a hundred ports up: WebSocket and plain HTTP
            // (`mine_gateway::ws`; docs/build/CLIENT.md), under the limits of a public one
            // (docs/build/PHONE.md).
            let web = TcpListener::bind((web_bind, local.gateway_port(index) + 100))
                .expect("the browser gateway's port is free");
            hub.serve_web_with(
                web,
                mine_gateway::ws::WebLimits {
                    connections: web_connections,
                    per_address: web_per_address,
                    opens_per_ten_seconds: web_opens_per_ten_seconds,
                    forwarded_by: web_forwarded_by,
                },
            );
            let connect = hub.clone();
            validator::run(validator::Args {
                local,
                index,
                storage,
                block_interval: Duration::from_millis(block_ms),
                leader_timeout: Duration::from_millis(leader_timeout_ms),
                skip_after: Duration::from_millis(skip_after_ms),
                share_key,
                snapshot_blocks,
                max_snapshot_bytes: max_snapshot_mb.saturating_mul(1024 * 1024),
                sink: hub,
                connect: Box::new(move |mailbox| connect.connect(mailbox)),
            });
        }
        Command::Bots {
            tables,
            seats,
            heats,
            tier,
            first_player,
            gateway,
            out,
        } => {
            let genesis = Arc::new(local.genesis());
            let reports = Arc::new(Mutex::new(Vec::<HeatReport>::new()));
            let began = Instant::now();
            let mut threads = Vec::new();
            for group in 0..tables {
                for seat in 0..seats {
                    let index = first_player + group * seats + seat;
                    let (local, genesis, reports) =
                        (local.clone(), genesis.clone(), reports.clone());
                    threads.push(thread::spawn(move || {
                        // The first agent of each table is a light client.
                        let mut agent = Agent::new(
                            &genesis,
                            gateways(&local),
                            gateway.unwrap_or(index),
                            local.player_key(index),
                            seat == 0,
                        );
                        for heat in 0..heats {
                            let report = agent.play_heat(tier, heat as u64, seat);
                            reports.lock().unwrap().push(report);
                        }
                    }));
                }
            }
            for t in threads {
                t.join().expect("an agent finished");
            }
            let reports = reports.lock().unwrap();
            write(out, summarize(&reports, began.elapsed()));
        }
        Command::Standing { newcomer, out } => {
            let genesis = Arc::new(local.genesis());
            let addrs = gateways(&local);
            // Seven project bots take their places in the lowest tier's lobby and wait.
            let mut threads = Vec::new();
            for i in 0..7 {
                let (local, genesis) = (local.clone(), genesis.clone());
                threads.push(thread::spawn(move || {
                    Agent::new(&genesis, gateways(&local), i, local.bot_key(i), false).play_heat(
                        0,
                        newcomer as u64,
                        i,
                    )
                }));
            }
            let mut probe = Conn::open(&addrs, 0);
            loop {
                probe.send(Json::obj([
                    ("t", Json::from("lobby")),
                    ("tier", Json::Int(0)),
                ]));
                let waiting = probe
                    .until("lobby")
                    .and_then(|l| l.get("entrants").and_then(Json::as_int))
                    .unwrap_or(0);
                if waiting >= 7 {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
            let key = local.newcomer_key(newcomer);
            let to = AccountId(key_of(&key.public_key()));
            let granted = Agent::new(&genesis, addrs.clone(), 0, local.faucet_key(), false)
                .kernel(TxBody::FaucetGrant { to, daily: false });
            assert!(granted, "the faucet granted");
            let mut agent = Agent::new(&genesis, addrs, 1, key, true);
            let began = Instant::now();
            let mut reports = vec![agent.play_heat(0, 0, 7)];
            for t in threads {
                reports.push(t.join().expect("a bot finished"));
            }
            let mut report = summarize(&reports, began.elapsed());
            if let Json::Obj(map) = &mut report {
                map.insert(
                    "newcomerJoinToRoundMs".into(),
                    Json::Int(reports[0].join_to_round_ms as i64),
                );
            }
            write(out, report);
        }
        Command::Advance => {
            let genesis = local.genesis();
            let chain_id = genesis.chain_id();
            let mut conn = Conn::open(&gateways(&local), 0);
            let quorum = local.validators - (local.validators - 1) / 3;
            for i in 0..quorum {
                let key = local.validator_key(i);
                conn.send(Json::obj([
                    ("t", Json::from("account")),
                    ("address", Json::from(hex(&key_of(&key.public_key())))),
                ]));
                let nonce = conn
                    .until("account")
                    .and_then(|a| a.get("operatorNonce").and_then(Json::as_int))
                    .unwrap_or(0) as u64;
                let tx = Tx::sign(
                    &chain_id,
                    &key,
                    nonce,
                    Call::Vote(Motion::Advance { to: Stage::Spread }),
                );
                conn.send(Json::obj([
                    ("t", Json::from("submit")),
                    ("tx", Json::from(hex(&tx.encode()))),
                ]));
                println!("{}", conn.recv().map(|r| r.canonical()).unwrap_or_default());
            }
        }
        Command::Load {
            index,
            subscribers,
            table,
            seconds,
            out,
        } => {
            let addr = vec![local.gateway_addr(index)];
            let lags = Arc::new(Mutex::new(Vec::<u64>::new()));
            let counts = Arc::new(Mutex::new((0u64, 0u64)));
            let mut threads = Vec::new();
            for _ in 0..subscribers {
                let (addr, lags, counts) = (addr.clone(), lags.clone(), counts.clone());
                threads.push(
                    thread::Builder::new()
                        .stack_size(256 * 1024)
                        .spawn(move || {
                            let mut conn = Conn::open(&addr, 0);
                            let mut pairs = vec![("t", Json::from("sub"))];
                            if let Some(table) = table {
                                pairs.push(("table", Json::Int(table as i64)));
                                pairs.push(("proofs", Json::Bool(true)));
                            }
                            conn.send(Json::obj(pairs));
                            let began = Instant::now();
                            let (mut seen, mut bytes, mut mine) = (0u64, 0u64, Vec::new());
                            while began.elapsed() < Duration::from_secs(seconds) {
                                let Some(message) = conn.until("block") else {
                                    break;
                                };
                                // How long after the block's own time it reached this subscriber. It
                                // includes consensus: compare with the same figure at one subscriber.
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis() as i64)
                                    .unwrap_or(0);
                                let stamped = message
                                    .get("timestamp")
                                    .and_then(Json::as_int)
                                    .unwrap_or(now);
                                mine.push((now - stamped).max(0) as u64);
                                seen += 1;
                                bytes += message.canonical().len() as u64;
                            }
                            lags.lock().unwrap().extend(mine);
                            let mut c = counts.lock().unwrap();
                            c.0 += seen;
                            c.1 += bytes;
                        })
                        .expect("a thread starts"),
                );
            }
            for t in threads {
                let _ = t.join();
            }
            let mut lags = lags.lock().unwrap().clone();
            lags.sort_unstable();
            let (messages, bytes) = *counts.lock().unwrap();
            let num = |v: u64| Json::Int(v as i64);
            write(
                out,
                Json::obj([
                    ("subscribers", num(subscribers as u64)),
                    ("seconds", num(seconds)),
                    ("messages", num(messages)),
                    ("bytes", num(bytes)),
                    ("lagP50Ms", num(percentile(&lags, 50))),
                    ("lagP95Ms", num(percentile(&lags, 95))),
                    ("lagP99Ms", num(percentile(&lags, 99))),
                    ("lagMaxMs", num(percentile(&lags, 100))),
                ]),
            );
        }
        Command::Miners {
            accounts,
            first_player,
            newcomers,
            cheats,
            silent,
            hours,
            threads,
            gateway,
            send_from_ms,
            send_to_ms,
            answers_a_second,
            out,
        } => {
            let report = miners::run(
                &local,
                miners::Args {
                    accounts,
                    first_player,
                    newcomers,
                    cheats,
                    silent,
                    hours,
                    threads,
                    gateway,
                    send_from_ms,
                    send_to_ms,
                    answers_a_second,
                },
            );
            write(out, report);
        }
    }
}
