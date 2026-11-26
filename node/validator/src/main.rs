//! The validator binary, and the clients that measure a local network.
//!
//! `validator` runs one validator with its gateway. `genesis-keygen` generates OS-random
//! Ed25519 keys into mode-0600 files and prints public keys only. `genesis-deal` deals term-0
//! threshold shares from OS randomness and writes a public `genesis.json` plus mode-0600 share
//! files. `check-describe` verifies that a `/describe` JSON payload contains no small-seed keys.
//! `bots`, `standing`, `advance`, `load`, and `miners` exercise a local test network.
#![forbid(unsafe_code)]

mod miners;

use clap::{Parser, Subcommand};
use commonware_codec::Encode as _;
use commonware_cryptography::{
    bls12381::primitives::group::Share, ed25519, Signer as _, Verifier as _,
};
use mine_core::{hex, parse_hex, Json};
use mine_gateway::{
    agent::{percentile, summarize, Agent, Conn, HeatReport},
    hub::Hub,
    ws::WebLimits,
};
use mine_kernel::{
    biz::PoolAdmin, AccountId, ArtAdmin, BusinessId, ChainInput, Change, GameId, ProjectKeys,
    TxBody,
};
use mine_node::{
    admin,
    ceremony,
    codec::{Reader, Writer},
    dkg,
    drpsnap3::{ns as snap_ns, CanonSnapshot, CsmtProof, Section, SnapshotMode},
    exec::{Chain, ForkLineage, Unchecked},
    genesis_file::{
        check_describe_json, custody_from_json, deal_from_os_rng, generate_ed25519_key,
        loss_claim_from_json, read_ed25519_key_file, read_share_file, write_private_key_file,
        write_share_file, GenesisFile, OperatorEntry, WriteMode, GENESIS_FILE_VERSION,
    },
    keystore::{read_key_file, KeyStore},
    local::{Local, Tuning},
    snapshot::Snapshot as LiveSnapshot,
    store::Store,
    sync::KEPT_BLOCKS,
    types::{dec, key_of, Call, Key, Tx},
    validator,
    wallet::WalletRules,
};
use mine_registry::{Motion, Stage};
use std::{
    collections::BTreeMap,
    io::{self, Read as _, Write as _},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Parser)]
#[command(name = "mine-validator", version)]
struct Cli {
    /// Path to a file-backed genesis JSON produced by `genesis-deal`.
    /// When set, `Local` deterministic test keys are not used.
    #[arg(long)]
    genesis: Option<PathBuf>,
    /// Optional `DRPSNAP3` Mode 1 snapshot for balance-preserving regenesis boot (`H_cut + 1`).
    #[arg(long)]
    genesis_snapshot: Option<PathBuf>,
    /// Explicitly permit deterministic `Local` test keys on loopback networks only.
    /// Never pass this on any public or shared network.
    #[arg(long)]
    insecure_test_keys: bool,
    /// Explicitly permit deterministic `Local` test keys even when binding web, gateway, or
    /// peer sockets to a non-loopback address.
    #[arg(long)]
    allow_public_test_keys: bool,
    /// How many validators the local network has.
    #[arg(long, default_value_t = 4)]
    validators: usize,
    /// How many funded player accounts the genesis has.
    #[arg(long, default_value_t = 256)]
    players: usize,
    #[arg(long, default_value_t = 4300)]
    base_port: u16,
    /// When the network starts, in milliseconds since the Unix epoch. Required for `Local`
    /// network subcommands when `--genesis` is not given.
    #[arg(long)]
    start_ms: Option<u64>,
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
    /// Optional market launch file for `Local` scratch networks (one canonical input or bundle per
    /// line).
    #[arg(long)]
    markets_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate one OS-random Ed25519 keypair, write its private key mode 0600, and print only
    /// its public key.
    GenesisKeygen {
        /// Output path for the private key file (written mode 0600; never printed).
        #[arg(long)]
        out: PathBuf,
        /// Overwrite an existing key file instead of failing.
        #[arg(long)]
        force: bool,
        /// Emit machine-readable JSON (`{"path": ..., "publicKey": ...}`).
        #[arg(long)]
        json: bool,
    },
    /// Deal term-0 threshold shares from OS randomness and write a public `genesis.json` plus
    /// per-validator mode-0600 share files. Never prints private material.
    GenesisDeal {
        /// Output path for the public genesis JSON file.
        #[arg(long)]
        out: PathBuf,
        /// Directory where per-validator `v<i>.term0.share` files are written (mode 0600).
        /// Required only when dealing on this host; unused with `--dkg-output`.
        #[arg(long)]
        shares_dir: Option<PathBuf>,
        /// Network name mixed into `chain_id`.
        #[arg(long, default_value = "draupnir-phone")]
        name: String,
        /// Operator specification `0x<pubkey>:<host_id>:<CC>:<p2p_ip>:<p2p_port>:<gw_ip>:<gw_port>`
        /// (repeatable, in validator index order).
        #[arg(long = "operator", required = true)]
        operators: Vec<String>,
        /// Treasury account public key (`0x` + 64 hex).
        #[arg(long)]
        treasury: String,
        /// Faucet operator account public key (`0x` + 64 hex).
        #[arg(long)]
        faucet_operator: String,
        /// Project bot public key (`0x` + 64 hex, repeatable, up to 16).
        #[arg(long = "bot")]
        bots: Vec<String>,
        /// Fleet mining account public key (`0x` + 64 hex, repeatable, up to 10).
        #[arg(long = "fleet")]
        fleet: Vec<String>,
        /// Explicit chain admin Ed25519 public key (`0x` + 64 hex, repeatable; required on mainnet).
        #[arg(long = "admin-key")]
        admin_keys: Vec<String>,
        /// Optional 0-second pause-only guardian Ed25519 public key (`0x` + 64 hex, repeatable).
        #[arg(long = "guardian")]
        guardians: Vec<String>,
        /// Apply staged devnet thresholds (lowered faucet/table opening balances and staged forward).
        #[arg(long)]
        staged_devnet: bool,
        /// Bootstrap fleet mining epochs to credit before block 1 (0 for production).
        #[arg(long, default_value_t = 0)]
        bootstrap_epochs: u32,
        /// The faucet's opening balance in whole MINE, in place of the settled or staged figure.
        /// 0 opens it at the first block so that a newcomer's first grant is paid at once.
        #[arg(long)]
        faucet_opens_at_mine: Option<u64>,
        /// Optional JSON file containing the D-489 investors/team/treasury custody multisig configs.
        #[arg(long)]
        custody_config: Option<PathBuf>,
        /// Optional JSON file containing the D-497 loss-claim Merkle airdrop configuration.
        #[arg(long)]
        loss_claim_config: Option<PathBuf>,
        /// Optional market launch file (`d493-liquidity-rules`, `d493-mine-usdc-perp`, `d495-meme`,
        /// or canonical ChainInput hex lines) bound directly into `GenesisFile.markets`.
        #[arg(long)]
        markets_file: Option<PathBuf>,
        /// Load a joint multi-party term-0 DKG output hex file produced by `genesis-dkg` instead
        /// of dealing shares on this coordinator host. No share files are written here.
        #[arg(long)]
        dkg_output: Option<PathBuf>,
        /// Explicitly permit single-host term-0 dealing for a non-staged rehearsal genesis.
        /// Never use this for a mainnet ceremony.
        #[arg(long)]
        allow_single_dealer_rehearsal: bool,
        /// Overwrite existing genesis and share files.
        #[arg(long)]
        force: bool,
    },
    /// Run one party of the multi-host interactive term-0 DKG ceremony. Uses only this host's
    /// identity private key and writes only this party's threshold share.
    GenesisDkg {
        /// This validator's mode-0600 Ed25519 identity private key.
        #[arg(long)]
        identity_key: PathBuf,
        /// Shared 32-byte ceremony domain seed (`0x` + 64 hex).
        #[arg(long)]
        domain_seed: String,
        /// Operator specification `0x<pubkey>:<host_id>:<CC>:<p2p_ip>:<p2p_port>:<gw_ip>:<gw_port>`
        /// (repeatable, in validator index order, exactly the same on every party).
        #[arg(long = "operator", required = true)]
        operators: Vec<String>,
        /// Override a party's DKG transport address as `0x<pubkey>=<host:port>` (repeatable).
        /// Without an override the operator's declared p2p socket address is used.
        #[arg(long = "dkg-peer")]
        dkg_peers: Vec<String>,
        /// Optional local DKG listen address override (defaults to this party's operator p2p address).
        #[arg(long)]
        listen: Option<SocketAddr>,
        /// Output path for only this party's `v<i>.term0.share` (written mode 0600).
        #[arg(long)]
        share_out: PathBuf,
        /// Output path for the joint `DkgOutput` hex file (identical across all parties).
        #[arg(long)]
        output_out: PathBuf,
        /// Overall ceremony timeout in seconds.
        #[arg(long, default_value_t = 120)]
        timeout_secs: u64,
        /// Overwrite existing output files.
        #[arg(long)]
        force: bool,
    },
    /// Submit a 0-second monotonic pause-only guardian transaction (`D-494` amended / `D-505`).
    AdminPause {
        /// Public emergency reason committed on-chain.
        #[arg(long)]
        reason: String,
        /// Path to the guardian's mode-0600 Ed25519 private key file.
        #[arg(long)]
        key: PathBuf,
        /// Target gateway socket address (defaults to validator 0 in `--genesis`).
        #[arg(long)]
        gateway: Option<SocketAddr>,
        /// Pause target: `house:<game_id>`, `pool:<business_id>`, or `art:<release_id>`.
        #[arg(long, default_value = "house:0")]
        target: String,
    },
    /// Submit a height-gated rules-upgrade proposal to the on-chain admin quorum.
    AdminProposeRulesUpgrade {
        /// Target rules version (the chain accepts only its next version).
        #[arg(long)]
        rules_version: u32,
        /// Exact block height at which the rules version activates.
        #[arg(long)]
        target_height: u64,
        /// Release source Git commit (40 hex digits; a 0x prefix is accepted).
        #[arg(long)]
        source_commit: String,
        /// SHA-256 of the release binary (64 hex digits; a 0x prefix is accepted).
        #[arg(long)]
        binary_sha256: String,
        /// Next public admin queue serial (`admin-queue` prints it).
        #[arg(long)]
        serial: u64,
        /// Requested voting window in hours. The current chain enforces a 24-hour maximum,
        /// so a longer request is clamped to that maximum.
        #[arg(long, default_value_t = 72)]
        expires_hours: u64,
        /// Published reason required for the 24-hour emergency upgrade path.
        #[arg(long)]
        emergency_reason: Option<String>,
        /// Path to the admin's mode-0600 Ed25519 private key file.
        #[arg(long)]
        key: PathBuf,
        /// Target gateway socket address (defaults to validator 0 in `--genesis`).
        #[arg(long)]
        gateway: Option<SocketAddr>,
    },
    /// Approve a pending rules-upgrade proposal by its canonical 32-byte id.
    AdminApprove {
        /// Canonical proposal id (`0x` + 64 hex).
        #[arg(long)]
        proposal_id: String,
        /// Path to the approving admin's mode-0600 Ed25519 private key file.
        #[arg(long)]
        key: PathBuf,
        /// Target gateway socket address (defaults to validator 0 in `--genesis`).
        #[arg(long)]
        gateway: Option<SocketAddr>,
    },
    /// Print the current admin queue leaf, its proof, and decoded pending rules upgrades.
    AdminQueue {
        /// Target gateway socket address (defaults to validator 0 in `--genesis`).
        #[arg(long)]
        gateway: Option<SocketAddr>,
    },
    /// Inspect a gateway `/describe` JSON document (from `--file` or stdin) and exit non-zero if
    /// any privileged key or term-0 group key is derivable from small `Local` seeds.
    CheckDescribe {
        /// Path to a saved `/describe` JSON file; reads stdin when omitted.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Export a canonical `DRPSNAP3` snapshot from a validator's stopped storage directory.
    SnapshotExport {
        /// Snapshot mode (`live` or `regenesis`).
        #[arg(long, default_value = "live")]
        mode: String,
        /// Optional target height to stop replay at (defaults to latest finalized block on disk).
        #[arg(long)]
        height: Option<u64>,
        /// Validator storage directory (containing `chain/`).
        #[arg(long)]
        storage: PathBuf,
        /// Output path for the `.drpsnap3` file.
        #[arg(long)]
        out: PathBuf,
    },
    /// Deterministically unwind a Mode 0 `DRPSNAP3` live snapshot into a Mode 1 regenesis snapshot.
    SnapshotUnwind {
        /// Input live `.drpsnap3` file.
        #[arg(long = "in")]
        input: PathBuf,
        /// Output unwound Mode 1 `.drpsnap3` file.
        #[arg(long)]
        out: PathBuf,
    },
    /// Build a new `fork_epoch + 1` genesis file committed to an unwound Mode 1 `DRPSNAP3` snapshot.
    RegenesisBuild {
        /// Input unwound Mode 1 `.drpsnap3` file.
        #[arg(long)]
        from_snapshot: PathBuf,
        /// Parent chain's `genesis.json`.
        #[arg(long)]
        parent_genesis: PathBuf,
        /// Output path for the forked `genesis-v1.json`.
        #[arg(long)]
        out_genesis: PathBuf,
    },
    /// Assert exact 0-wei balance parity across two `DRPSNAP3` snapshots.
    SnapshotDiff {
        /// Expected pre-fork / cut `.drpsnap3` file.
        #[arg(long)]
        expected: PathBuf,
        /// Actual post-boot `.drpsnap3` file.
        #[arg(long)]
        actual: PathBuf,
    },
    /// Export a compact `< 1 KB` Keccak-256 CSMT balance proof from a `DRPSNAP3` snapshot.
    ExportProof {
        /// Input `.drpsnap3` file.
        #[arg(long)]
        snapshot: PathBuf,
        /// Optional account public key (`0x` + 64 hex); defaults to first account leaf in snapshot.
        #[arg(long)]
        account: Option<String>,
        /// Output path for the proof file.
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify a `< 1 KB` Keccak-256 CSMT proof against a `DRPSNAP3` snapshot's `state_root`.
    VerifyProof {
        /// Input `.drpsnap3` file.
        #[arg(long)]
        snapshot: PathBuf,
        /// Input proof file produced by `export-proof`.
        #[arg(long)]
        proof: PathBuf,
    },
    /// Verify that a transaction signed under the parent chain's `chain_id` is rejected on the fork.
    VerifyReplayReject {
        /// Forked chain's `genesis.json`.
        #[arg(long)]
        genesis: PathBuf,
        /// Parent chain's `genesis.json`.
        #[arg(long)]
        parent_genesis: PathBuf,
    },
    /// One validator and its gateway.
    Validator {
        #[arg(long)]
        index: usize,
        #[arg(long)]
        storage: String,
        /// Path to this validator's mode-0600 Ed25519 identity private key (required with `--genesis`).
        #[arg(long)]
        identity_key: Option<PathBuf>,
        /// Path to this validator's mode-0600 term-0 threshold share. Required only on the first
        /// file-backed start; after it is sealed under `--share-key` it is shredded and later
        /// starts load term 0 from the sealed keystore.
        #[arg(long)]
        term0_share: Option<PathBuf>,
        /// Keep the plaintext term-0 share file after sealing it (test/rehearsal escape hatch).
        #[arg(long)]
        keep_term0_share: bool,
        /// Optional advertised external P2P address (`ip:port`) for WAN deployments.
        #[arg(long)]
        external_addr: Option<SocketAddr>,
        /// P2P transport mode (`lookup` recommended for production; `local` for loopback).
        #[arg(long, default_value = "lookup")]
        p2p_mode: String,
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
        share_key: Option<PathBuf>,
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
        /// Trusted client addresses, separated by commas or repeated, exempt from the gateway's
        /// per-address connection and HTTP read quotas (the total bound still applies). Use this
        /// for internal callers such as chain-indexer and proof-relay.
        #[arg(long, value_delimiter = ',')]
        web_allow_ip: Vec<IpAddr>,
        /// Optional additional browser gateway bind for internal HTTP+WS callers. Loopback only:
        /// a non-loopback internal bind is refused rather than becoming a second public gateway.
        #[arg(long)]
        web_internal_bind: Option<SocketAddr>,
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
        /// Threads that do the pieces and the proofs.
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
        /// Answers sent in a second.
        #[arg(long, default_value_t = 60)]
        answers_a_second: u64,
        #[arg(long)]
        out: Option<String>,
    },
}

/// Enforce key-source policy before binding sockets or starting consensus.
///
/// - When `Local` deterministic keys are used without `--genesis`:
///   1. Binding web, gateway, or peer sockets to any non-loopback IP is refused unless
///      `--allow-public-test-keys` is explicitly passed.
///   2. Even on loopback, starting with `Local` deterministic keys is refused unless
///      `--insecure-test-keys` (or `--allow-public-test-keys`) is explicitly passed.
fn check_local_key_policy(
    web_bind: IpAddr,
    gateway_ip: IpAddr,
    p2p_ip: IpAddr,
    insecure_test_keys: bool,
    allow_public_test_keys: bool,
) -> Result<(), String> {
    let public_bind = !web_bind.is_loopback() || !gateway_ip.is_loopback() || !p2p_ip.is_loopback();
    if public_bind && !allow_public_test_keys {
        return Err(format!(
            "refusing to start validator with deterministic Local test keys on non-loopback bind \
             (web_bind={web_bind}, gateway={gateway_ip}, p2p={p2p_ip}): pass --genesis <file> \
             with real keys, or --allow-public-test-keys for an explicitly insecure test setup"
        ));
    }
    if !insecure_test_keys && !allow_public_test_keys {
        return Err(
            "refusing to start validator with deterministic Local test keys: pass --genesis <file> \
             with real keys, or --insecure-test-keys for a loopback test network"
                .into(),
        );
    }
    Ok(())
}

/// The browser gateway's effective limits. A public bind with no operator-chosen connection
/// limits gets production bounds; one explicit limit means the flags are taken exactly as given,
/// and a loopback bind keeps the unlimited test default.
fn effective_web_limits(
    web_bind: IpAddr,
    connections: usize,
    per_address: usize,
    opens_per_ten_seconds: u32,
    forwarded_by: Vec<IpAddr>,
    allow_ips: Vec<IpAddr>,
) -> WebLimits {
    let unspecified = connections == 0 && per_address == 0 && opens_per_ten_seconds == 0;
    let mut limits = if !web_bind.is_loopback() && unspecified {
        WebLimits::production()
    } else {
        WebLimits {
            connections,
            per_address,
            opens_per_ten_seconds,
            forwarded_by: Vec::new(),
            allow_ips: Vec::new(),
        }
    };
    limits.forwarded_by = forwarded_by;
    limits.allow_ips = allow_ips;
    limits
}

/// The raw TCP gateway's limits: unlimited for loopback tests, production-bounded on any address
/// other machines can reach. Trusted internal callers are exempt on either front, though the
/// total connection bound still applies to them.
fn tcp_gateway_limits(gateway_ip: IpAddr, allow_ips: Vec<IpAddr>) -> WebLimits {
    let mut limits = if gateway_ip.is_loopback() {
        WebLimits::default()
    } else {
        WebLimits::production()
    };
    limits.allow_ips = allow_ips;
    limits
}

/// The internal browser gateway is a second entrance only for this machine's services, never a
/// second public entrance.
fn check_internal_web_bind(bind: SocketAddr) -> Result<(), String> {
    if bind.ip().is_loopback() {
        Ok(())
    } else {
        Err(format!(
            "refusing --web-internal-bind {bind}: the internal gateway must bind a loopback address"
        ))
    }
}

fn parse_hex_key(raw: &str, label: &str) -> Result<Key, String> {
    let bytes = parse_hex(raw.trim()).ok_or_else(|| format!("{label} must be 0x-prefixed hex"))?;
    Key::try_from(bytes.as_slice()).map_err(|_| format!("{label} must be 32 bytes"))
}

/// Parse an `--operator` specification:
/// `0x<pubkey>:<host_id>:<CC>:<p2p_ip>:<p2p_port>:<gateway_ip>:<gateway_port>`.
/// Supports IPv4 and bracketed IPv6 (`[::1]`).
fn parse_operator_spec(spec: &str) -> Result<OperatorEntry, String> {
    // Split carefully because IPv6 addresses contain colons when bracketed.
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_bracket = false;
    for ch in spec.chars() {
        match ch {
            '[' => {
                in_bracket = true;
                cur.push(ch);
            }
            ']' => {
                in_bracket = false;
                cur.push(ch);
            }
            ':' if !in_bracket => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    parts.push(cur);
    if parts.len() != 7 {
        return Err(format!(
            "invalid --operator {spec:?}: expected 0x<pubkey>:<host_id>:<CC>:<p2p_ip>:<p2p_port>:<gw_ip>:<gw_port>"
        ));
    }
    let public_key = parse_hex_key(&parts[0], "operator publicKey")?;
    let host: u32 = parts[1]
        .parse()
        .map_err(|_| format!("invalid operator host id {:?}", parts[1]))?;
    let cc = parts[2].as_bytes();
    if cc.len() != 2 || !cc.iter().all(u8::is_ascii_alphabetic) {
        return Err(format!("invalid operator country {:?}", parts[2]));
    }
    let country = [cc[0].to_ascii_uppercase(), cc[1].to_ascii_uppercase()];
    let p2p: SocketAddr = format!("{}:{}", parts[3], parts[4])
        .parse()
        .map_err(|e| format!("invalid operator p2p address: {e}"))?;
    let gateway: SocketAddr = format!("{}:{}", parts[5], parts[6])
        .parse()
        .map_err(|e| format!("invalid operator gateway address: {e}"))?;
    Ok(OperatorEntry {
        public_key,
        account: public_key,
        host,
        country,
        p2p,
        gateway,
    })
}

/// The largest length-prefixed genesis-DKG envelope. Dealings, acknowledgements, and signed
/// logs for the mainnet seven are a few kilobytes; the bound stops a peer from making a party
/// allocate unbounded memory before authentication.
const GENESIS_DKG_MAX_FRAME: usize = 1024 * 1024;
/// Ed25519 namespace of the outer genesis-DKG transport envelope. The inner DKG messages are
/// already signed/encrypted by the ceremony library; this outer signature authenticates the TCP
/// sender and binds the message to the shared ceremony domain seed and round.
const GENESIS_DKG_NAMESPACE: &[u8] = b"DRAUPNIR_GENESIS_DKG_TRANSPORT_V1";
const GENESIS_DKG_DEALING: u8 = 1;
const GENESIS_DKG_ACK: u8 = 2;
const GENESIS_DKG_LOG: u8 = 3;

struct GenesisDkgConfig {
    identity_key: PathBuf,
    domain_seed: String,
    operators: Vec<String>,
    dkg_peers: Vec<String>,
    listen: Option<SocketAddr>,
    share_out: PathBuf,
    output_out: PathBuf,
    timeout_secs: u64,
    force: bool,
}

#[derive(Clone)]
struct GenesisDkgTransport {
    domain_seed: [u8; 32],
    me: Key,
    peers: BTreeMap<Key, SocketAddr>,
    info: dkg::DkgInfo,
}

struct GenesisDkgState {
    party: Option<ceremony::Party>,
    logs: BTreeMap<Key, Vec<u8>>,
    transport_errors: Vec<String>,
}

struct GenesisDkgEnvelope {
    sender: Key,
    kind: u8,
    payload: Vec<u8>,
}

fn parse_domain_seed(raw: &str) -> Result<[u8; 32], String> {
    let bytes = parse_hex(raw.trim())
        .ok_or_else(|| "--domain-seed must be 0x-prefixed hex".to_string())?;
    bytes
        .try_into()
        .map_err(|_| "--domain-seed must be exactly 32 bytes (0x + 64 hex)".to_string())
}

fn parse_dkg_peer_spec(spec: &str) -> Result<(Key, SocketAddr), String> {
    let (key, addr) = spec
        .split_once('=')
        .ok_or_else(|| format!("invalid --dkg-peer {spec:?}: expected 0x<pubkey>=<host:port>"))?;
    let key = parse_hex_key(key, "--dkg-peer public key")?;
    let addr: SocketAddr = addr
        .parse()
        .map_err(|e| format!("invalid --dkg-peer address {addr:?}: {e}"))?;
    Ok((key, addr))
}

fn genesis_dkg_envelope_body(
    domain_seed: &[u8; 32],
    round: u64,
    sender: &Key,
    recipient: &Key,
    kind: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(domain_seed);
    w.u64(round);
    w.fixed(sender);
    w.fixed(recipient);
    w.u8(kind);
    w.bytes(payload);
    w.0
}

fn encode_genesis_dkg_envelope(
    transport: &GenesisDkgTransport,
    signer: &ed25519::PrivateKey,
    recipient: &Key,
    kind: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = genesis_dkg_envelope_body(
        &transport.domain_seed,
        0,
        &transport.me,
        recipient,
        kind,
        payload,
    );
    let signature = signer.sign(GENESIS_DKG_NAMESPACE, &out).encode().to_vec();
    out.extend_from_slice(&signature);
    out
}

fn decode_genesis_dkg_envelope(
    frame: &[u8],
    transport: &GenesisDkgTransport,
) -> Result<GenesisDkgEnvelope, String> {
    if frame.len() < 32 + 8 + 32 + 32 + 1 + 4 + 64 {
        return Err("genesis DKG frame is too short".into());
    }
    let (body, signature_bytes) = frame.split_at(frame.len() - 64);
    let mut r = Reader::new(body);
    let domain_seed: [u8; 32] = r.arr().ok_or_else(|| "missing domain seed".to_string())?;
    let round = r.u64().ok_or_else(|| "missing round".to_string())?;
    let sender: Key = r.arr().ok_or_else(|| "missing sender".to_string())?;
    let recipient: Key = r.arr().ok_or_else(|| "missing recipient".to_string())?;
    let kind = r.u8().ok_or_else(|| "missing kind".to_string())?;
    let payload = r
        .bytes()
        .ok_or_else(|| "missing payload".to_string())?
        .to_vec();
    if !r.done() {
        return Err("genesis DKG envelope has trailing bytes".into());
    }
    if domain_seed != transport.domain_seed || round != 0 {
        return Err("genesis DKG envelope is for another ceremony".into());
    }
    if recipient != transport.me {
        return Err("genesis DKG envelope is addressed to another party".into());
    }
    if !transport.peers.contains_key(&sender) {
        return Err("genesis DKG envelope sender is not a declared operator".into());
    }
    if ![GENESIS_DKG_DEALING, GENESIS_DKG_ACK, GENESIS_DKG_LOG].contains(&kind) {
        return Err("genesis DKG envelope has an unknown kind".into());
    }
    let key = dec::<ed25519::PublicKey>(&sender)
        .ok_or_else(|| "genesis DKG sender key does not decode".to_string())?;
    let signature = dec::<ed25519::Signature>(signature_bytes)
        .ok_or_else(|| "genesis DKG envelope signature does not decode".to_string())?;
    if !key.verify(GENESIS_DKG_NAMESPACE, body, &signature) {
        return Err("genesis DKG envelope signature is invalid".into());
    }
    Ok(GenesisDkgEnvelope {
        sender,
        kind,
        payload,
    })
}

fn write_genesis_dkg_frame(stream: &mut TcpStream, frame: &[u8]) -> io::Result<()> {
    let len: u32 = frame
        .len()
        .try_into()
        .map_err(|_| io::Error::other("genesis DKG frame exceeds u32 length"))?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(frame)?;
    stream.flush()
}

fn read_genesis_dkg_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > GENESIS_DKG_MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "genesis DKG frame exceeds the 1 MiB bound",
        ));
    }
    let mut frame = vec![0u8; len];
    stream.read_exact(&mut frame)?;
    Ok(frame)
}

fn send_genesis_dkg_frame(
    addr: SocketAddr,
    frame: &[u8],
    deadline: Instant,
) -> Result<(), String> {
    let mut backoff = Duration::from_millis(50);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(format!("timed out connecting to genesis DKG peer {addr}"));
        }
        let remaining = deadline.saturating_duration_since(now);
        let connect_timeout = remaining.max(Duration::from_millis(1)).min(Duration::from_millis(750));
        match TcpStream::connect_timeout(&addr, connect_timeout) {
            Ok(mut stream) => {
                let write_timeout = remaining.min(Duration::from_secs(2));
                let _ = stream.set_write_timeout(Some(write_timeout));
                return write_genesis_dkg_frame(&mut stream, frame)
                    .map_err(|e| format!("failed writing genesis DKG frame to {addr}: {e}"));
            }
            Err(e) => {
                if e.kind() != io::ErrorKind::ConnectionRefused
                    && e.kind() != io::ErrorKind::TimedOut
                    && e.kind() != io::ErrorKind::AddrNotAvailable
                    && e.kind() != io::ErrorKind::NotFound
                {
                    // A listener that is not up yet normally gives ConnectionRefused. Other errors
                    // are still retried: multi-host routes can appear a few seconds apart.
                }
                let sleep_for = backoff.min(remaining);
                if sleep_for.is_zero() {
                    return Err(format!("timed out connecting to genesis DKG peer {addr}"));
                }
                thread::sleep(sleep_for);
                backoff = (backoff + backoff).min(Duration::from_secs(1));
            }
        }
    }
}

fn record_genesis_dkg_error(state: &Arc<Mutex<GenesisDkgState>>, error: String) {
    state
        .lock()
        .expect("genesis DKG state lock poisoned")
        .transport_errors
        .push(error);
}

fn spawn_genesis_dkg_send(
    addr: SocketAddr,
    frame: Vec<u8>,
    deadline: Instant,
    state: Arc<Mutex<GenesisDkgState>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if let Err(e) = send_genesis_dkg_frame(addr, &frame, deadline) {
            record_genesis_dkg_error(&state, e);
        }
    })
}

fn valid_genesis_dkg_log(
    transport: &GenesisDkgTransport,
    sender: &Key,
    bytes: &[u8],
) -> bool {
    dkg::decode_log(bytes)
        .and_then(|signed| signed.check(&transport.info))
        .is_some_and(|(dealer, _)| key_of(&dealer) == *sender)
}

fn handle_genesis_dkg_connection(
    mut stream: TcpStream,
    state: Arc<Mutex<GenesisDkgState>>,
    transport: GenesisDkgTransport,
    signer: ed25519::PrivateKey,
    deadline: Instant,
) {
    let frame = match read_genesis_dkg_frame(&mut stream) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let envelope = match decode_genesis_dkg_envelope(&frame, &transport) {
        Ok(envelope) => envelope,
        Err(_) => return,
    };
    match envelope.kind {
        GENESIS_DKG_DEALING => {
            let Some(wire) = ceremony::Wire::decode(&envelope.payload) else {
                return;
            };
            let reply = {
                let mut shared = state.lock().expect("genesis DKG state lock poisoned");
                shared
                    .party
                    .as_mut()
                    .and_then(|party| party.receive(&envelope.sender, &wire))
            };
            if let Some(ack) = reply {
                let frame = encode_genesis_dkg_envelope(
                    &transport,
                    &signer,
                    &envelope.sender,
                    GENESIS_DKG_ACK,
                    &ack.encode(),
                );
                if let Some(addr) = transport.peers.get(&envelope.sender).copied() {
                    if let Err(e) = send_genesis_dkg_frame(addr, &frame, deadline) {
                        record_genesis_dkg_error(&state, e);
                    }
                }
            }
        }
        GENESIS_DKG_ACK => {
            let Some(wire) = ceremony::Wire::decode(&envelope.payload) else {
                return;
            };
            let mut shared = state.lock().expect("genesis DKG state lock poisoned");
            if let Some(party) = shared.party.as_mut() {
                let _ = party.receive(&envelope.sender, &wire);
            }
        }
        GENESIS_DKG_LOG => {
            if !valid_genesis_dkg_log(&transport, &envelope.sender, &envelope.payload) {
                return;
            }
            state
                .lock()
                .expect("genesis DKG state lock poisoned")
                .logs
                .insert(envelope.sender, envelope.payload);
        }
        _ => {}
    }
}

fn spawn_genesis_dkg_listener(
    listener: TcpListener,
    state: Arc<Mutex<GenesisDkgState>>,
    transport: GenesisDkgTransport,
    signer: ed25519::PrivateKey,
    deadline: Instant,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let state = state.clone();
            let transport = transport.clone();
            let signer = signer.clone();
            thread::spawn(move || {
                handle_genesis_dkg_connection(stream, state, transport, signer, deadline);
            });
        }
    })
}

/// Overwrite a plaintext secret file with zeroes, sync the overwrite to disk, unlink it, and
/// sync its directory. This is deliberately small and dependency-free: term-0 shares are small,
/// and the operator-visible contract is zero + fsync + unlink, not a multi-pass device wipe.
fn shred_plaintext_file(path: &Path) -> io::Result<()> {
    let len = std::fs::metadata(path)?.len();
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    let zeroes = [0u8; 8192];
    let mut remaining = len;
    while remaining > 0 {
        let n = remaining.min(zeroes.len() as u64) as usize;
        file.write_all(&zeroes[..n])?;
        remaining -= n as u64;
    }
    file.sync_all()?;
    drop(file);
    std::fs::remove_file(path)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
    Ok(())
}

/// Load the term-0 share for validator startup. With `--share-key`, a plaintext share is first
/// sealed into the encrypted keystore and read back before the plaintext file is shredded; on a
/// later start the sealed share is loaded even when the plaintext path is absent or omitted.
fn term0_share_for_start(
    gf: &GenesisFile,
    signer: &ed25519::PrivateKey,
    share_path: Option<&Path>,
    share_key: Option<&Path>,
    storage: &str,
    keep_plaintext: bool,
) -> Result<Share, String> {
    let plaintext = match share_path {
        Some(path) if path.is_file() => Some(read_share_file(path).map_err(|e| {
            format!("failed to load --term0-share {}: {e}", path.display())
        })?),
        Some(path) if path.exists() => {
            return Err(format!(
                "--term0-share {} exists but is not a regular file",
                path.display()
            ));
        }
        _ => None,
    };
    let Some(key_path) = share_key else {
        return plaintext.ok_or_else(|| {
            "--term0-share <path> is required on first start when no --share-key keystore is used"
                .to_string()
        });
    };
    let key = read_key_file(key_path)
        .map_err(|e| format!("failed to read --share-key {}: {e}", key_path.display()))?;
    let chain_id = gf
        .to_genesis()
        .map_err(|e| format!("file-backed genesis invalid: {e}"))?
        .chain_id();
    let me = key_of(&signer.public_key());
    let keystore = KeyStore::open(
        PathBuf::from(storage).join("shares"),
        &key,
        chain_id,
        me,
    )
    .map_err(|e| format!("failed to open sealed share keystore: {e}"))?;
    if let Some(share) = plaintext {
        keystore
            .save(0, &share)
            .map_err(|e| format!("failed to seal term-0 share into keystore: {e}"))?;
        let sealed = keystore.load(0).ok_or_else(|| {
            "sealed term-0 share did not read back from the keystore".to_string()
        })?;
        if sealed != share {
            return Err("sealed term-0 share readback differed from plaintext share".into());
        }
        if !keep_plaintext {
            let path = share_path.expect("plaintext share implies its path was supplied");
            shred_plaintext_file(path).map_err(|e| {
                format!(
                    "failed to shred plaintext term-0 share {} after sealing: {e}",
                    path.display()
                )
            })?;
        }
        Ok(share)
    } else {
        keystore.load(0).ok_or_else(|| {
            match share_path {
                Some(path) => format!(
                    "neither plaintext --term0-share {} nor a sealed term-0 share in {} exists",
                    path.display(),
                    PathBuf::from(storage).join("shares").display()
                ),
                None => format!(
                    "no --term0-share was supplied and no sealed term-0 share exists in {}",
                    PathBuf::from(storage).join("shares").display()
                ),
            }
        })
    }
}

fn write_public_text_file(path: &Path, text: &str, mode: WriteMode) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    match mode {
        WriteMode::CreateNew => {
            options.create_new(true);
        }
        WriteMode::Overwrite => {
            options.create(true).truncate(true);
        }
    }
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

fn run_genesis_dkg(config: GenesisDkgConfig) -> Result<(), String> {
    if config.timeout_secs == 0 {
        return Err("--timeout-secs must be positive".into());
    }
    if config.share_out == config.output_out {
        return Err("--share-out and --output-out must be different files".into());
    }
    let domain_seed = parse_domain_seed(&config.domain_seed)?;
    let operators = config
        .operators
        .iter()
        .map(|s| parse_operator_spec(s))
        .collect::<Result<Vec<_>, _>>()?;
    if operators.is_empty() {
        return Err("genesis DKG requires at least one --operator".into());
    }
    let signer = read_ed25519_key_file(&config.identity_key).map_err(|e| {
        format!(
            "failed to read --identity-key {}: {e}",
            config.identity_key.display()
        )
    })?;
    let me = key_of(&signer.public_key());
    if operators.iter().filter(|op| op.public_key == me).count() != 1 {
        return Err("--identity-key public key must appear exactly once among --operator entries".into());
    }
    let keys: Vec<Key> = operators.iter().map(|op| op.public_key).collect();
    let info = dkg::info(&domain_seed, 0, None, &keys, &keys)
        .ok_or_else(|| "failed to construct genesis DKG info".to_string())?;
    let mut peers = BTreeMap::new();
    for op in &operators {
        if peers.insert(op.public_key, op.p2p).is_some() {
            return Err("duplicate operator public key in genesis DKG".into());
        }
    }
    for spec in &config.dkg_peers {
        let (key, addr) = parse_dkg_peer_spec(spec)?;
        if !peers.contains_key(&key) {
            return Err(format!(
                "--dkg-peer public key {} is not one of the operators",
                hex(&key)
            ));
        }
        peers.insert(key, addr);
    }
    let listen = config
        .listen
        .or_else(|| peers.get(&me).copied())
        .ok_or_else(|| "no genesis DKG listen address for this party".to_string())?;
    let listener = TcpListener::bind(listen)
        .map_err(|e| format!("failed to bind genesis DKG listen address {listen}: {e}"))?;

    let party = ceremony::Party::join(&domain_seed, 0, info.clone(), &signer, None, &keys, &keys);
    let dealings = party.dealings().to_vec();
    let transport = GenesisDkgTransport {
        domain_seed,
        me,
        peers: peers.clone(),
        info,
    };
    let state = Arc::new(Mutex::new(GenesisDkgState {
        party: Some(party),
        logs: BTreeMap::new(),
        transport_errors: Vec::new(),
    }));
    let deadline = Instant::now() + Duration::from_secs(config.timeout_secs);
    let _listener = spawn_genesis_dkg_listener(
        listener,
        state.clone(),
        transport.clone(),
        signer.clone(),
        deadline,
    );

    // The dealer's self-dealing never touches TCP. Its acknowledgement is fed back in-process
    // exactly as a peer's acknowledgement would be.
    if let Some((_, dealing)) = dealings.iter().find(|(to, _)| *to == me) {
        let self_ack = {
            let mut shared = state.lock().expect("genesis DKG state lock poisoned");
            shared
                .party
                .as_mut()
                .and_then(|party| party.receive(&me, dealing))
        };
        if let Some(ack) = self_ack {
            let mut shared = state.lock().expect("genesis DKG state lock poisoned");
            if let Some(party) = shared.party.as_mut() {
                let _ = party.receive(&me, &ack);
            }
        }
    }

    let mut dealing_sends = Vec::new();
    for (to, dealing) in dealings.iter().filter(|(to, _)| *to != me) {
        let frame = encode_genesis_dkg_envelope(
            &transport,
            &signer,
            to,
            GENESIS_DKG_DEALING,
            &dealing.encode(),
        );
        let addr = peers
            .get(to)
            .copied()
            .ok_or_else(|| "a dealing names no declared operator".to_string())?;
        dealing_sends.push(spawn_genesis_dkg_send(addr, frame, deadline, state.clone()));
    }
    for send in dealing_sends {
        send.join().expect("genesis DKG dealing sender panicked");
    }
    {
        let errors = state
            .lock()
            .expect("genesis DKG state lock poisoned")
            .transport_errors
            .clone();
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
    }

    loop {
        let (ready, errors) = {
            let shared = state.lock().expect("genesis DKG state lock poisoned");
            (
                shared
                    .party
                    .as_ref()
                    .is_some_and(ceremony::Party::all_acked),
                shared.transport_errors.clone(),
            )
        };
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        if ready {
            break;
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for genesis DKG acknowledgements".into());
        }
        thread::sleep(Duration::from_millis(20));
    }

    let log = {
        let mut shared = state.lock().expect("genesis DKG state lock poisoned");
        let log = shared
            .party
            .as_mut()
            .and_then(ceremony::Party::log)
            .ok_or_else(|| "this party is not a genesis DKG dealer".to_string())?;
        shared.logs.insert(me, log.clone());
        log
    };
    let mut log_sends = Vec::new();
    for (to, addr) in peers.iter().filter(|(to, _)| **to != me) {
        let frame = encode_genesis_dkg_envelope(&transport, &signer, to, GENESIS_DKG_LOG, &log);
        log_sends.push(spawn_genesis_dkg_send(*addr, frame, deadline, state.clone()));
    }

    loop {
        let (count, errors) = {
            let shared = state.lock().expect("genesis DKG state lock poisoned");
            (shared.logs.len(), shared.transport_errors.clone())
        };
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        if count == operators.len() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for genesis DKG signed logs ({count}/{})",
                operators.len()
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
    for send in log_sends {
        send.join().expect("genesis DKG log sender panicked");
    }
    let (party, logs) = {
        let mut shared = state.lock().expect("genesis DKG state lock poisoned");
        let party = shared
            .party
            .take()
            .ok_or_else(|| "genesis DKG party was already finalized".to_string())?;
        (party, shared.logs.clone())
    };
    let errors = state
        .lock()
        .expect("genesis DKG state lock poisoned")
        .transport_errors
        .clone();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }

    let observed = dkg::conclude(&transport.info, &logs);
    let output = observed
        .output
        .ok_or_else(|| "genesis DKG logs did not produce a public output".to_string())?;
    let (finished_output, share) = party
        .finish(&logs)
        .ok_or_else(|| "genesis DKG did not produce this party's threshold share".to_string())?;
    if finished_output.encode().to_vec() != output.encode().to_vec() {
        return Err("genesis DKG public output mismatch between observer and player".into());
    }

    let write_mode = if config.force {
        WriteMode::Overwrite
    } else {
        WriteMode::CreateNew
    };
    write_share_file(&config.share_out, &share, write_mode).map_err(|e| {
        format!(
            "failed to write this party's share {}: {e}",
            config.share_out.display()
        )
    })?;
    let output_hex = format!("{}\n", hex(&output.encode()));
    write_public_text_file(&config.output_out, &output_hex, write_mode).map_err(|e| {
        format!(
            "failed to write joint DKG output {}: {e}",
            config.output_out.display()
        )
    })?;
    println!(
        "{}",
        Json::obj([
            ("sharePath", Json::from(config.share_out.display().to_string())),
            (
                "outputPath",
                Json::from(config.output_out.display().to_string()),
            ),
            ("parties", Json::Int(operators.len() as i64)),
        ])
        .canonical()
    );
    Ok(())
}

const ADMIN_TX_BLOCK_HORIZON: u64 = 200;
const ADMIN_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const ADMIN_INCLUSION_TIMEOUT: Duration = Duration::from_secs(90);
const HOUR_MS: u64 = 3_600_000;

#[derive(Clone, Debug)]
struct PreparedRulesUpgrade {
    rules_version: u32,
    target_height: u64,
    source_commit: [u8; 20],
    binary_sha256: [u8; 32],
    serial: u64,
    expires_hours: u64,
    emergency_reason: Option<String>,
}

fn parse_fixed_hex<const N: usize>(
    input: &str,
    label: &str,
    require_prefix: bool,
) -> Result<[u8; N], String> {
    let body = if require_prefix {
        input
            .strip_prefix("0x")
            .ok_or_else(|| format!("{label} must be 0x-prefixed hex"))?
    } else {
        input.strip_prefix("0x").unwrap_or(input)
    };
    if body.len() != N * 2 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{label} must be {} hex digits", N * 2));
    }
    let bytes = parse_hex(&format!("0x{body}")).expect("validated hex parses");
    Ok(bytes
        .try_into()
        .expect("validated hex has the expected byte length"))
}

fn valid_admin_reason(reason: &str) -> bool {
    !reason.trim().is_empty() && reason.len() <= 512 && !reason.chars().any(char::is_control)
}

fn prepare_rules_upgrade(
    rules_version: u32,
    target_height: u64,
    source_commit: &str,
    binary_sha256: &str,
    serial: u64,
    expires_hours: u64,
    emergency_reason: &Option<String>,
) -> Result<PreparedRulesUpgrade, String> {
    if expires_hours == 0 {
        return Err("--expires-hours must be positive".into());
    }
    if let Some(reason) = emergency_reason {
        if !valid_admin_reason(reason) {
            return Err(
                "--emergency-reason must be 1..=512 UTF-8 bytes with no control characters".into(),
            );
        }
    }
    let source_commit = parse_fixed_hex(source_commit, "--source-commit", false)?;
    let binary_sha256 = parse_fixed_hex(binary_sha256, "--binary-sha256", false)?;
    if source_commit == [0; 20] || binary_sha256 == [0; 32] {
        return Err("release hashes must both be non-zero".into());
    }
    Ok(PreparedRulesUpgrade {
        rules_version,
        target_height,
        source_commit,
        binary_sha256,
        serial,
        expires_hours,
        emergency_reason: emergency_reason.clone(),
    })
}

fn proposal_expiry_ms(head_time_ms: u64, expires_hours: u64) -> Result<(u64, u64), String> {
    // The on-chain admin queue rejects voting windows longer than ADMIN_DELAY_MS (currently
    // 24h). The CLI accepts the operational default of 72h and clamps it to the consensus maximum.
    let window_ms = expires_hours
        .min(admin::ADMIN_DELAY_MS / HOUR_MS)
        .saturating_mul(HOUR_MS);
    let expires_ms = head_time_ms
        .checked_add(window_ms)
        .ok_or_else(|| "proposal expiry overflows chain milliseconds".to_string())?;
    Ok((expires_ms, window_ms))
}

fn rules_upgrade_proposal(prepared: &PreparedRulesUpgrade, expires_ms: u64) -> admin::Proposal {
    admin::Proposal {
        serial: prepared.serial,
        expires_ms,
        action: ChainInput::Notice {
            change: Change::RulesUpgrade {
                rules_version: prepared.rules_version,
                height: prepared.target_height,
            },
            epoch: 0,
        },
        release: Some(admin::Release {
            source_commit: prepared.source_commit,
            binary_sha256: prepared.binary_sha256,
        }),
        emergency_reason: prepared.emergency_reason.clone(),
    }
}

struct AdminSession {
    conn: Conn,
    blocks: mpsc::Receiver<Json>,
    chain_id: [u8; 32],
    head_height: u64,
    head_time_ms: u64,
}

struct AdminTxOutcome {
    tx_hash: String,
    height: u64,
    ok: bool,
    why: String,
    events: Vec<(String, String)>,
}

fn json_u64(value: u64) -> Json {
    Json::Int(
        i64::try_from(value).expect("chain heights and times fit a JSON integer on this network"),
    )
}

fn json_u64_field(json: &Json, key: &str) -> Result<u64, String> {
    let value = json
        .get(key)
        .and_then(Json::as_int)
        .ok_or_else(|| format!("gateway block is missing integer field {key}"))?;
    u64::try_from(value).map_err(|_| format!("gateway block field {key} is negative"))
}

fn cloned_field(json: &Json, key: &str) -> Json {
    json.get(key).cloned().unwrap_or(Json::Null)
}

fn gateway_request(conn: &mut Conn, request: Json, kind: &str) -> Result<Json, String> {
    if !conn.send(request) {
        return Err(format!("failed to write {kind} request to gateway"));
    }
    loop {
        let response = conn
            .recv()
            .ok_or_else(|| format!("gateway closed while waiting for {kind}"))?;
        match response.get("t").and_then(Json::as_str) {
            Some(t) if t == kind => return Ok(response),
            Some("refused") => {
                let code = response
                    .get("code")
                    .and_then(Json::as_str)
                    .unwrap_or("gateway/refused");
                return Err(format!("gateway refused {kind}: {code}"));
            }
            _ => {}
        }
    }
}

fn spawn_block_stream(gateway: SocketAddr) -> Result<mpsc::Receiver<Json>, String> {
    let mut conn = Conn::open(&[gateway], 0);
    if !conn.send(Json::obj([("t", Json::from("sub"))])) {
        return Err(format!("failed to subscribe to gateway {gateway}"));
    }
    let (send, receive) = mpsc::channel();
    let _reader = thread::spawn(move || {
        while let Some(message) = conn.recv() {
            if send.send(message).is_err() {
                break;
            }
        }
    });
    Ok(receive)
}

fn wait_for_block_message(
    blocks: &mpsc::Receiver<Json>,
    timeout: Duration,
    context: &str,
) -> Result<Json, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(format!("timed out waiting for {context}"));
        }
        let left = deadline.duration_since(now);
        match blocks.recv_timeout(left) {
            Ok(message) if message.get("t").and_then(Json::as_str) == Some("block") => {
                return Ok(message);
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(format!("timed out waiting for {context}"));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(format!(
                    "gateway block stream closed while waiting for {context}"
                ));
            }
        }
    }
}

fn load_admin_gateway(
    cli: &Cli,
    gateway: Option<SocketAddr>,
    command: &str,
) -> Result<(GenesisFile, SocketAddr), String> {
    let genesis_path = cli
        .genesis
        .as_ref()
        .ok_or_else(|| format!("--genesis is required for {command}"))?;
    let gf = GenesisFile::load(genesis_path)
        .map_err(|e| format!("failed to load {}: {e}", genesis_path.display()))?;
    let gateway = match gateway {
        Some(addr) => addr,
        None => gf.operator(0).map_err(|e| e.to_string())?.gateway,
    };
    Ok((gf, gateway))
}

fn load_admin_queue_gateway(cli: &Cli, gateway: Option<SocketAddr>) -> Result<SocketAddr, String> {
    if let Some(gateway) = gateway {
        return Ok(gateway);
    }
    let genesis_path = cli.genesis.as_ref().ok_or_else(|| {
        "--genesis is required for admin-queue when --gateway is omitted".to_string()
    })?;
    let gf = GenesisFile::load(genesis_path)
        .map_err(|e| format!("failed to load {}: {e}", genesis_path.display()))?;
    gf.operator(0)
        .map_err(|e| e.to_string())
        .map(|op| op.gateway)
}

fn open_admin_session(
    cli: &Cli,
    gateway: Option<SocketAddr>,
    command: &str,
) -> Result<AdminSession, String> {
    let (gf, gateway) = load_admin_gateway(cli, gateway, command)?;
    let genesis = gf
        .to_genesis()
        .map_err(|e| format!("invalid genesis: {e}"))?;
    let chain_id = genesis.chain_id();
    let blocks = spawn_block_stream(gateway)?;
    let head = wait_for_block_message(&blocks, ADMIN_HEAD_TIMEOUT, "a chain head block")?;
    let head_height = json_u64_field(&head, "height")?;
    let head_time_ms = json_u64_field(&head, "timestamp")?;
    let conn = Conn::open(&[gateway], 0);
    Ok(AdminSession {
        conn,
        blocks,
        chain_id,
        head_height,
        head_time_ms,
    })
}

fn fetch_admin_queue_response(conn: &mut Conn) -> Result<Json, String> {
    gateway_request(
        conn,
        Json::obj([("t", Json::from("adminQueue"))]),
        "adminQueue",
    )
}

fn decode_admin_queue_response(response: &Json) -> Result<Option<admin::Queue>, String> {
    let Some(leaf) = response.get("leaf") else {
        return Err("gateway adminQueue response is missing leaf".into());
    };
    if leaf.is_null() {
        return Ok(None);
    }
    let text = leaf
        .as_str()
        .ok_or_else(|| "gateway adminQueue leaf is not hex text".to_string())?;
    let bytes =
        parse_hex(text).ok_or_else(|| "gateway adminQueue leaf is invalid hex".to_string())?;
    admin::Queue::decode(&bytes)
        .map(Some)
        .ok_or_else(|| "gateway adminQueue leaf does not decode canonically".to_string())
}

fn require_admin_queue(conn: &mut Conn) -> Result<(Json, admin::Queue), String> {
    let response = fetch_admin_queue_response(conn)?;
    let queue = decode_admin_queue_response(&response)?
        .ok_or_else(|| "gateway returned no admin queue leaf".to_string())?;
    Ok((response, queue))
}

fn preflight_admin_member(queue: &admin::Queue, signer: &Key) -> Result<(), String> {
    queue.keys().binary_search(signer).map(|_| ()).map_err(|_| {
        format!(
            "signer public key {} is not in the chain admin set",
            hex(signer)
        )
    })
}

fn preflight_proposal_serial(queue: &admin::Queue, serial: u64) -> Result<(), String> {
    if serial != queue.next_serial() {
        return Err(format!(
            "--serial {serial} does not match the admin queue's next serial {}",
            queue.next_serial()
        ));
    }
    Ok(())
}

fn is_rules_upgrade_action(action: &ChainInput) -> bool {
    matches!(
        action,
        ChainInput::Notice {
            change: Change::RulesUpgrade { .. },
            epoch: 0
        }
    )
}

fn preflight_rules_upgrade_entry(
    queue: &admin::Queue,
    proposal_id: &[u8; 32],
    signer: &Key,
) -> Result<(), String> {
    let entry = queue.entries().get(proposal_id).ok_or_else(|| {
        format!(
            "proposal {} is not pending in the admin queue",
            hex(proposal_id)
        )
    })?;
    if !matches!(entry.phase, admin::Phase::Voting) {
        return Err(format!(
            "proposal {} is no longer gathering approvals",
            hex(proposal_id)
        ));
    }
    if !is_rules_upgrade_action(&entry.proposal.action) {
        return Err(format!(
            "proposal {} is not a height-gated rules upgrade",
            hex(proposal_id)
        ));
    }
    let position = queue
        .keys()
        .binary_search(signer)
        .map_err(|_| "signer is not in the chain admin set".to_string())?;
    if entry.approvals & (1 << position) != 0 {
        return Err(format!(
            "signer {} already approved proposal {}",
            hex(signer),
            hex(proposal_id)
        ));
    }
    Ok(())
}

fn admin_nonce(conn: &mut Conn, signer: &Key) -> Result<u64, String> {
    let response = gateway_request(
        conn,
        Json::obj([
            ("t", Json::from("account")),
            ("address", Json::from(hex(signer))),
        ]),
        "account",
    )?;
    let nonce = response
        .get("operatorNonce")
        .and_then(Json::as_int)
        .ok_or_else(|| "gateway account response is missing operatorNonce".to_string())?;
    u64::try_from(nonce).map_err(|_| "gateway operatorNonce is negative".to_string())
}

fn block_admin_events(block: &Json) -> Vec<(String, String)> {
    block
        .get("admin")
        .and_then(Json::as_arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|event| {
            let id = event.get("id").and_then(Json::as_str)?;
            let kind = event.get("kind").and_then(Json::as_str)?;
            Some((id.to_owned(), kind.to_owned()))
        })
        .collect()
}

fn wait_for_admin_inclusion(
    blocks: &mpsc::Receiver<Json>,
    tx_hash: &str,
    until_height: u64,
) -> Result<AdminTxOutcome, String> {
    let deadline = Instant::now() + ADMIN_INCLUSION_TIMEOUT;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "timed out waiting for transaction {tx_hash} inclusion"
            ));
        }
        let left = deadline.duration_since(now);
        let block = match blocks.recv_timeout(left) {
            Ok(message) => message,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "timed out waiting for transaction {tx_hash} inclusion"
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("gateway block stream closed before transaction inclusion".into());
            }
        };
        if block.get("t").and_then(Json::as_str) != Some("block") {
            continue;
        }
        let height = json_u64_field(&block, "height")?;
        let txs = block.get("txs").and_then(Json::as_arr).unwrap_or(&[]);
        let receipt = txs
            .iter()
            .filter_map(Json::as_arr)
            .find(|parts| parts.first().and_then(Json::as_str) == Some(tx_hash));
        if let Some(parts) = receipt {
            let ok = parts
                .get(1)
                .and_then(Json::as_bool)
                .ok_or_else(|| "gateway transaction receipt is missing its ok flag".to_string())?;
            let why = parts.get(2).and_then(Json::as_str).unwrap_or("").to_owned();
            return Ok(AdminTxOutcome {
                tx_hash: tx_hash.to_owned(),
                height,
                ok,
                why,
                events: block_admin_events(&block),
            });
        }
        if height > until_height {
            return Err(format!(
                "transaction {tx_hash} expired at height {until_height} without inclusion"
            ));
        }
    }
}

fn sign_and_submit_admin(
    session: &mut AdminSession,
    signer_sk: &ed25519::PrivateKey,
    call: admin::Call,
) -> Result<AdminTxOutcome, String> {
    let signer = key_of(&signer_sk.public_key());
    let nonce = admin_nonce(&mut session.conn, &signer)?;
    let until_height = session.head_height.saturating_add(ADMIN_TX_BLOCK_HORIZON);
    let tx = Tx::sign_until(
        &session.chain_id,
        signer_sk,
        nonce,
        until_height,
        Call::Admin(call),
    );
    let tx_hash = hex(tx.id().as_ref());
    let response = gateway_request(
        &mut session.conn,
        Json::obj([
            ("t", Json::from("submit")),
            ("tx", Json::from(hex(&tx.encode()))),
        ]),
        "submitted",
    )?;
    let accepted = response
        .get("id")
        .and_then(Json::as_str)
        .ok_or_else(|| "gateway submitted response is missing id".to_string())?;
    if accepted != tx_hash {
        return Err(format!(
            "gateway accepted a different transaction id {accepted} than signed {tx_hash}"
        ));
    }
    wait_for_admin_inclusion(&session.blocks, &tx_hash, until_height)
}

fn admin_events_json(events: &[(String, String)], proposal_id: &str) -> Json {
    Json::arr(
        events
            .iter()
            .filter(|(id, _)| id == proposal_id)
            .map(|(id, kind)| {
                Json::obj([
                    ("id", Json::from(id.clone())),
                    ("kind", Json::from(kind.clone())),
                ])
            })
            .collect::<Vec<_>>(),
    )
}

fn relevant_event_kind<'a>(events: &'a [(String, String)], proposal_id: &str) -> Option<&'a str> {
    events
        .iter()
        .filter(|(id, _)| id == proposal_id)
        .map(|(_, kind)| kind.as_str())
        .next_back()
}

fn approval_status(
    events: &[(String, String)],
    proposal_id: &str,
    ok: bool,
) -> (&'static str, bool) {
    let status = match relevant_event_kind(events, proposal_id) {
        Some("emergencyQueued") => "emergencyQueued",
        Some("queued") => "queued",
        Some("executed") => "executed",
        Some("refused") => "refused",
        Some("cancelled") => "cancelled",
        Some("expired") => "expired",
        _ if !ok => "refused",
        _ => "voting",
    };
    let quorum = matches!(status, "queued" | "emergencyQueued" | "executed");
    (status, quorum)
}

fn load_admin_key(key: &Path) -> Result<ed25519::PrivateKey, String> {
    read_ed25519_key_file(key)
        .map_err(|e| format!("failed to read admin key {}: {e}", key.display()))
}

fn run_admin_propose_rules_upgrade(
    cli: &Cli,
    prepared: &PreparedRulesUpgrade,
    key: &Path,
    gateway: Option<SocketAddr>,
) -> Result<(Json, bool), String> {
    let signer_sk = load_admin_key(key)?;
    let signer = key_of(&signer_sk.public_key());
    let mut session = open_admin_session(cli, gateway, "admin-propose-rules-upgrade")?;
    let (_, queue) = require_admin_queue(&mut session.conn)?;
    preflight_admin_member(&queue, &signer)?;
    preflight_proposal_serial(&queue, prepared.serial)?;
    let (expires_ms, window_ms) = proposal_expiry_ms(session.head_time_ms, prepared.expires_hours)?;
    let proposal = rules_upgrade_proposal(prepared, expires_ms);
    let proposal_id = hex(&proposal.id());
    let outcome = sign_and_submit_admin(
        &mut session,
        &signer_sk,
        admin::Call::Propose(Box::new(proposal)),
    )?;
    let events_json = admin_events_json(&outcome.events, &proposal_id);
    let event_summary = relevant_event_kind(&outcome.events, &proposal_id)
        .unwrap_or(if outcome.ok { "included" } else { "refused" });
    let json = Json::obj([
        ("t", Json::from("adminProposeRulesUpgrade")),
        ("ok", Json::Bool(outcome.ok)),
        ("proposal_id", Json::from(proposal_id)),
        ("tx_hash", Json::from(outcome.tx_hash.clone())),
        ("height", json_u64(outcome.height)),
        ("event_summary", Json::from(event_summary)),
        ("events", events_json),
        (
            "receipt",
            Json::obj([
                ("ok", Json::Bool(outcome.ok)),
                ("why", Json::from(outcome.why.clone())),
            ]),
        ),
        ("rules_version", Json::from(prepared.rules_version)),
        ("target_height", json_u64(prepared.target_height)),
        ("source_commit", Json::from(hex(&prepared.source_commit))),
        ("binary_sha256", Json::from(hex(&prepared.binary_sha256))),
        ("serial", json_u64(prepared.serial)),
        ("expires_ms", json_u64(expires_ms)),
        ("requested_expires_hours", json_u64(prepared.expires_hours)),
        ("effective_expires_hours", json_u64(window_ms / HOUR_MS)),
        ("emergency", Json::Bool(prepared.emergency_reason.is_some())),
    ]);
    Ok((json, outcome.ok))
}

fn run_admin_approve(
    cli: &Cli,
    proposal_id: &[u8; 32],
    key: &Path,
    gateway: Option<SocketAddr>,
) -> Result<(Json, bool), String> {
    let signer_sk = load_admin_key(key)?;
    let signer = key_of(&signer_sk.public_key());
    let mut session = open_admin_session(cli, gateway, "admin-approve")?;
    let (_, queue) = require_admin_queue(&mut session.conn)?;
    preflight_admin_member(&queue, &signer)?;
    preflight_rules_upgrade_entry(&queue, proposal_id, &signer)?;
    let proposal_id_text = hex(proposal_id);
    let outcome =
        sign_and_submit_admin(&mut session, &signer_sk, admin::Call::Approve(*proposal_id))?;
    let (status, quorum) = approval_status(&outcome.events, &proposal_id_text, outcome.ok);
    let json = Json::obj([
        ("t", Json::from("adminApprove")),
        ("ok", Json::Bool(outcome.ok)),
        ("proposal_id", Json::from(proposal_id_text.clone())),
        ("tx_hash", Json::from(outcome.tx_hash.clone())),
        ("height", json_u64(outcome.height)),
        ("status", Json::from(status)),
        ("quorum", Json::Bool(quorum)),
        ("emergencyQueued", Json::Bool(status == "emergencyQueued")),
        (
            "events",
            admin_events_json(&outcome.events, &proposal_id_text),
        ),
        (
            "receipt",
            Json::obj([
                ("ok", Json::Bool(outcome.ok)),
                ("why", Json::from(outcome.why.clone())),
            ]),
        ),
    ]);
    Ok((json, outcome.ok))
}

fn admin_phase_json(phase: admin::Phase) -> Json {
    match phase {
        admin::Phase::Voting => Json::obj([("kind", Json::from("voting"))]),
        admin::Phase::Waiting(ready_ms) => Json::obj([
            ("kind", Json::from("waiting")),
            ("readyMs", json_u64(ready_ms)),
        ]),
        admin::Phase::Scheduled(ready_ms) => Json::obj([
            ("kind", Json::from("scheduled")),
            ("readyMs", json_u64(ready_ms)),
        ]),
    }
}

fn admin_action_json(action: &ChainInput) -> Json {
    if let ChainInput::Notice {
        change: Change::RulesUpgrade {
            rules_version,
            height,
        },
        epoch,
    } = action
    {
        return Json::obj([
            ("kind", Json::from("rulesUpgrade")),
            ("rulesVersion", Json::from(*rules_version)),
            ("targetHeight", json_u64(*height)),
            ("epoch", json_u64(*epoch)),
        ]);
    }
    if let ChainInput::Notice { epoch, .. } = action {
        return Json::obj([("kind", Json::from("notice")), ("epoch", json_u64(*epoch))]);
    }
    Json::obj([("kind", Json::from("other"))])
}

fn release_json(release: &admin::Release) -> Json {
    Json::obj([
        ("sourceCommit", Json::from(hex(&release.source_commit))),
        ("binarySha256", Json::from(hex(&release.binary_sha256))),
    ])
}

fn admin_entry_json(id: &[u8; 32], entry: &admin::Entry) -> Json {
    Json::obj([
        ("id", Json::from(hex(id))),
        ("serial", json_u64(entry.proposal.serial)),
        ("expiresMs", json_u64(entry.proposal.expires_ms)),
        ("action", admin_action_json(&entry.proposal.action)),
        (
            "release",
            entry
                .proposal
                .release
                .as_ref()
                .map(release_json)
                .unwrap_or(Json::Null),
        ),
        (
            "emergencyReason",
            entry
                .proposal
                .emergency_reason
                .as_ref()
                .map(|reason| Json::from(reason.clone()))
                .unwrap_or(Json::Null),
        ),
        (
            "approvalCount",
            Json::from(entry.approvals.count_ones() as usize),
        ),
        (
            "cancellationCount",
            Json::from(entry.cancellations.count_ones() as usize),
        ),
        ("phase", admin_phase_json(entry.phase)),
    ])
}

fn keys_json(keys: &[Key]) -> Json {
    Json::arr(
        keys.iter()
            .map(|key| Json::from(hex(key)))
            .collect::<Vec<_>>(),
    )
}

fn admin_queue_summary_json(queue: &admin::Queue) -> Json {
    let pending = queue
        .entries()
        .iter()
        .map(|(id, entry)| admin_entry_json(id, entry))
        .collect::<Vec<_>>();
    let rotation = queue.pending_rotation().map_or(Json::Null, |rotation| {
        Json::obj([
            ("serial", json_u64(rotation.serial)),
            ("expiresMs", json_u64(rotation.expires_ms)),
            (
                "approvalCount",
                Json::from(rotation.approvals.count_ones() as usize),
            ),
            (
                "cancellationCount",
                Json::from(rotation.cancellations.count_ones() as usize),
            ),
            (
                "readyMs",
                rotation.ready_ms.map(json_u64).unwrap_or(Json::Null),
            ),
        ])
    });
    Json::obj([
        ("nextSerial", json_u64(queue.next_serial())),
        ("threshold", Json::from(queue.threshold())),
        ("adminKeys", keys_json(queue.keys())),
        ("guardianKeys", keys_json(queue.guardians())),
        ("pending", Json::arr(pending)),
        ("pendingRotation", rotation),
    ])
}

fn admin_queue_report(response: &Json) -> Result<Json, String> {
    let queue = decode_admin_queue_response(response)?;
    Ok(Json::obj([
        ("t", Json::from("adminQueue")),
        ("height", cloned_field(response, "height")),
        ("key", cloned_field(response, "key")),
        ("leaf", cloned_field(response, "leaf")),
        ("proof", cloned_field(response, "proof")),
        ("decoded", Json::Bool(queue.is_some())),
        (
            "queue",
            queue
                .as_ref()
                .map(admin_queue_summary_json)
                .unwrap_or(Json::Null),
        ),
    ]))
}

fn run_admin_queue(cli: &Cli, gateway: Option<SocketAddr>) -> Result<Json, String> {
    let gateway = load_admin_queue_gateway(cli, gateway)?;
    let mut conn = Conn::open(&[gateway], 0);
    let response = fetch_admin_queue_response(&mut conn)?;
    admin_queue_report(&response)
}

fn print_admin_result(result: Result<(Json, bool), String>) {
    match result {
        Ok((json, ok)) => {
            println!("{}", json.canonical());
            if !ok {
                process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("error: {error}");
            process::exit(1);
        }
    }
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The `Local` test network the flags describe, when `--start-ms` was given.
fn local_of(cli: &Cli) -> Option<Local> {
    let start_ms = cli.start_ms?;
    Some(Local {
        validators: cli.validators,
        players: cli.players,
        base_port: cli.base_port,
        start_ms,
        tick_ms: cli.tick_ms,
        delay_steps: cli.delay_steps,
        ceremony_blocks: cli.ceremony_blocks,
        takeover_blocks: cli.takeover_blocks,
        hosts: cli.hosts.clone(),
        house_min: !cli.no_house_min,
        window_ms: cli.window_ms,
    })
}

/// The `Local` test network, or exit when the flags do not describe one.
fn require_local(local: &Option<Local>) -> Local {
    let Some(local) = local.clone() else {
        eprintln!("error: --start-ms is required when --genesis is not given");
        process::exit(2);
    };
    if !local.hosts.is_empty() && local.hosts.len() != local.validators {
        eprintln!(
            "error: --hosts names {} hosts for {} validators",
            local.hosts.len(),
            local.validators
        );
        process::exit(2);
    }
    local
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

    let tuning = cli.mining.as_deref().map(|text| {
        Tuning::parse(text).unwrap_or_else(|e| {
            eprintln!("error: invalid --mining: {e}");
            process::exit(2);
        })
    });
    if let Some(t) = tuning {
        mine_node::local::tune(t);
    }
    let sites = cli.passkey.as_deref().map(|text| {
        WalletRules::parse(text).unwrap_or_else(|e| {
            eprintln!("error: invalid --passkey: {e}");
            process::exit(2);
        })
    });
    mine_node::local::set_wallet(sites.clone(), cli.owner_wait);
    if let Some(path) = cli.markets_file.as_ref() {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("error: failed to read --markets-file {}: {e}", path.display());
            process::exit(2);
        });
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        if let Err(e) = mine_node::local::set_markets(lines) {
            eprintln!("error: invalid --markets-file {}: {e}", path.display());
            process::exit(2);
        }
    }

    match &cli.command {
        Command::GenesisKeygen { out, force, json } => {
            let key = generate_ed25519_key().unwrap_or_else(|e| {
                eprintln!("error: failed to generate key from OS randomness: {e}");
                process::exit(1);
            });
            let mode = if *force {
                WriteMode::Overwrite
            } else {
                WriteMode::CreateNew
            };
            if let Err(e) = write_private_key_file(out, &key, mode) {
                eprintln!("error: failed to write key file {}: {e}", out.display());
                process::exit(1);
            }
            let pubkey = hex(&key_of(&key.public_key()));
            if *json {
                let doc = Json::obj([
                    ("path", Json::from(out.display().to_string())),
                    ("publicKey", Json::from(pubkey)),
                ]);
                println!("{}", doc.canonical());
            } else {
                println!("{pubkey}");
            }
            return;
        }
        Command::GenesisDeal {
            out,
            shares_dir,
            name,
            operators,
            treasury,
            faucet_operator,
            bots,
            fleet,
            admin_keys,
            guardians,
            staged_devnet,
            bootstrap_epochs,
            faucet_opens_at_mine,
            custody_config,
            loss_claim_config,
            markets_file,
            dkg_output,
            allow_single_dealer_rehearsal,
            force,
        } => {
            let parsed_ops = operators
                .iter()
                .map(|s| parse_operator_spec(s))
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            let treasury_key = parse_hex_key(treasury, "--treasury").unwrap_or_else(|e| {
                eprintln!("error: {e}");
                process::exit(2);
            });
            let faucet_key =
                parse_hex_key(faucet_operator, "--faucet-operator").unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            let bot_keys = bots
                .iter()
                .enumerate()
                .map(|(i, s)| parse_hex_key(s, &format!("--bot[{i}]")).map(AccountId))
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            let fleet_keys = fleet
                .iter()
                .enumerate()
                .map(|(i, s)| parse_hex_key(s, &format!("--fleet[{i}]")).map(AccountId))
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            let admin_keys = admin_keys
                .iter()
                .enumerate()
                .map(|(i, s)| parse_hex_key(s, &format!("--admin-key[{i}]")))
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            let guardian_keys = guardians
                .iter()
                .enumerate()
                .map(|(i, s)| parse_hex_key(s, &format!("--guardian[{i}]")))
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            if !*staged_devnet && dkg_output.is_none() && !*allow_single_dealer_rehearsal {
                eprintln!(
                    "error: refusing single-host term-0 dealing for a non-staged genesis: \
                     supply --dkg-output from multi-party genesis-dkg, or pass \
                     --allow-single-dealer-rehearsal for an explicitly non-mainnet rehearsal"
                );
                process::exit(2);
            }
            let (output_bytes, shares) = match dkg_output {
                Some(path) => {
                    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                        eprintln!("error: failed to read --dkg-output {}: {e}", path.display());
                        process::exit(2);
                    });
                    let bytes = parse_hex(text.trim()).unwrap_or_else(|| {
                        eprintln!("error: --dkg-output {} must be 0x-prefixed hex", path.display());
                        process::exit(2);
                    });
                    if dkg::decode_output(&bytes).is_none() {
                        eprintln!("error: --dkg-output {} does not decode as a DkgOutput", path.display());
                        process::exit(2);
                    }
                    (bytes, Vec::new())
                }
                None => {
                    if shares_dir.is_none() {
                        eprintln!("error: --shares-dir is required unless --dkg-output is supplied");
                        process::exit(2);
                    }
                    let (output, shares) = deal_from_os_rng(&parsed_ops).unwrap_or_else(|e| {
                        eprintln!("error: {e}");
                        process::exit(1);
                    });
                    (output.encode().to_vec(), shares)
                }
            };
            let custody = match custody_config {
                Some(path) => {
                    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                        eprintln!("error: failed to read --custody-config {}: {e}", path.display());
                        process::exit(2);
                    });
                    let json = Json::parse(&text).unwrap_or_else(|e| {
                        eprintln!("error: invalid JSON in --custody-config {}: {e}", path.display());
                        process::exit(2);
                    });
                    custody_from_json(&json).unwrap_or_else(|e| {
                        eprintln!("error: invalid --custody-config {}: {e}", path.display());
                        process::exit(2);
                    })
                }
                None => Default::default(),
            };
            let loss_claim = loss_claim_config.as_ref().map(|path| {
                let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                    eprintln!("error: failed to read --loss-claim-config {}: {e}", path.display());
                    process::exit(2);
                });
                let json = Json::parse(&text).unwrap_or_else(|e| {
                    eprintln!("error: invalid JSON in --loss-claim-config {}: {e}", path.display());
                    process::exit(2);
                });
                loss_claim_from_json(&json).unwrap_or_else(|e| {
                    eprintln!("error: invalid --loss-claim-config {}: {e}", path.display());
                    process::exit(2);
                })
            });
            let markets: Vec<String> = match markets_file {
                Some(path) => {
                    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                        eprintln!("error: failed to read --markets-file {}: {e}", path.display());
                        process::exit(2);
                    });
                    text.lines().map(str::to_string).collect()
                }
                None => Vec::new(),
            };
            let gf = GenesisFile {
                version: GENESIS_FILE_VERSION,
                name: name.clone(),
                start_ms: cli.start_ms.unwrap_or_else(now_ms),
                tick_ms: cli.tick_ms,
                delay_steps: cli.delay_steps,
                ceremony_blocks: cli.ceremony_blocks,
                takeover_blocks: cli.takeover_blocks,
                house_min: !cli.no_house_min,
                window_ms: cli.window_ms,
                owner_wait: cli.owner_wait,
                tuning,
                wallet: sites.unwrap_or_else(WalletRules::settled),
                staged_devnet: *staged_devnet,
                bootstrap_epochs: *bootstrap_epochs,
                faucet_opens_at: faucet_opens_at_mine.map(|m| u128::from(m) * mine_kernel::MINE),
                project_keys: ProjectKeys {
                    treasury: AccountId(treasury_key),
                    faucet_operator: AccountId(faucet_key),
                    bots: bot_keys,
                    fleet: fleet_keys,
                },
                custody,
                loss_claim,
                admin_keys,
                guardian_keys,
                markets,
                fork_lineage: ForkLineage::default(),
                operators: parsed_ops.clone(),
                output: output_bytes,
            };
            let genesis = gf.to_genesis().unwrap_or_else(|e| {
                eprintln!("error: generated genesis failed validation: {e}");
                process::exit(1);
            });
            // Confirm the genesis actually builds a valid initial chain state before writing files.
            let built = genesis.build().unwrap_or_else(|e| {
                eprintln!("error: generated genesis failed chain build: {e}");
                process::exit(1);
            });
            let write_mode = if *force {
                WriteMode::Overwrite
            } else {
                WriteMode::CreateNew
            };
            if !*force && out.exists() {
                eprintln!(
                    "error: genesis file {} already exists (pass --force to overwrite)",
                    out.display()
                );
                process::exit(1);
            }
            let mut share_paths = Vec::with_capacity(parsed_ops.len());
            if dkg_output.is_none() {
                let shares_dir = shares_dir.as_ref().unwrap_or_else(|| {
                    eprintln!("error: --shares-dir is required unless --dkg-output is supplied");
                    process::exit(2);
                });
                for (i, op) in parsed_ops.iter().enumerate() {
                    let Some((_, share)) = shares.iter().find(|(k, _)| *k == op.public_key) else {
                        eprintln!("error: dealt shares missing operator {i}");
                        process::exit(1);
                    };
                    let sp = shares_dir.join(format!("v{i}.term0.share"));
                    if let Err(e) = write_share_file(&sp, share, write_mode) {
                        eprintln!("error: failed to write share file {}: {e}", sp.display());
                        process::exit(1);
                    }
                    share_paths.push(Json::from(sp.display().to_string()));
                }
            }
            if let Err(e) = gf.save(out) {
                eprintln!("error: failed to write genesis file {}: {e}", out.display());
                process::exit(1);
            }
            let summary = Json::obj([
                ("chainId", Json::from(hex(&genesis.chain_id()))),
                (
                    "marketsDigest",
                    built
                        .config
                        .markets_digest
                        .map(|h| Json::from(hex(&h)))
                        .unwrap_or(Json::Null),
                ),
                ("genesisPath", Json::from(out.display().to_string())),
                ("validators", Json::Int(parsed_ops.len() as i64)),
                ("shareFiles", Json::Arr(share_paths)),
            ]);
            println!("{}", summary.canonical());
            return;
        }
        Command::GenesisDkg {
            identity_key,
            domain_seed,
            operators,
            dkg_peers,
            listen,
            share_out,
            output_out,
            timeout_secs,
            force,
        } => {
            let config = GenesisDkgConfig {
                identity_key: identity_key.clone(),
                domain_seed: domain_seed.clone(),
                operators: operators.clone(),
                dkg_peers: dkg_peers.clone(),
                listen: *listen,
                share_out: share_out.clone(),
                output_out: output_out.clone(),
                timeout_secs: *timeout_secs,
                force: *force,
            };
            if let Err(e) = run_genesis_dkg(config) {
                eprintln!("error: {e}");
                process::exit(1);
            }
            return;
        }
        Command::AdminPause {
            reason,
            key,
            gateway,
            target,
        } => {
            if reason.trim().is_empty() || reason.len() > 512 {
                eprintln!("error: --reason must be 1..=512 UTF-8 bytes");
                process::exit(2);
            }
            let action = parse_pause_target(target).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                process::exit(2);
            });
            let genesis_path = cli.genesis.as_ref().unwrap_or_else(|| {
                eprintln!("error: --genesis is required for admin-pause");
                process::exit(2);
            });
            let gf = GenesisFile::load(genesis_path).unwrap_or_else(|e| {
                eprintln!("error: failed to load {}: {e}", genesis_path.display());
                process::exit(2);
            });
            let gw = match gateway {
                Some(addr) => *addr,
                None => gf
                    .operator(0)
                    .unwrap_or_else(|e| {
                        eprintln!("error: {e}");
                        process::exit(2);
                    })
                    .gateway,
            };
            let signer_sk = read_ed25519_key_file(key).unwrap_or_else(|e| {
                eprintln!("error: failed to read guardian key {}: {e}", key.display());
                process::exit(2);
            });
            let gen = gf.to_genesis().unwrap_or_else(|e| {
                eprintln!("error: invalid genesis: {e}");
                process::exit(2);
            });
            let chain_id = gen.chain_id();
            let signer_pub = key_of(&signer_sk.public_key());
            let mut conn = Conn::open(&[gw], 0);
            conn.send(Json::obj([
                ("t", Json::from("account")),
                ("address", Json::from(hex(&signer_pub))),
            ]));
            let nonce = conn
                .until("account")
                .and_then(|a| a.get("operatorNonce").and_then(Json::as_int))
                .unwrap_or(0) as u64;
            conn.send(Json::obj([("t", Json::from("describe"))]));
            let height = conn
                .until("describe")
                .and_then(|d| d.get("height").and_then(Json::as_int))
                .unwrap_or(0) as u64;
            let call = Call::Admin(admin::Call::EmergencyPause {
                action: Box::new(action),
                reason: reason.clone(),
            });
            let tx = Tx::sign_until(&chain_id, &signer_sk, nonce, height.saturating_add(200), call);
            conn.send(Json::obj([
                ("t", Json::from("submit")),
                ("tx", Json::from(hex(&tx.encode()))),
            ]));
            let resp = conn.recv().unwrap_or_else(|| {
                eprintln!("error: gateway closed without reply");
                process::exit(1);
            });
            println!("{}", resp.canonical());
            if resp.get("ok").and_then(Json::as_bool) == Some(false) {
                process::exit(1);
            }
            return;
        }
        Command::AdminProposeRulesUpgrade {
            rules_version,
            target_height,
            source_commit,
            binary_sha256,
            serial,
            expires_hours,
            emergency_reason,
            key,
            gateway,
        } => {
            let prepared = prepare_rules_upgrade(
                *rules_version,
                *target_height,
                source_commit,
                binary_sha256,
                *serial,
                *expires_hours,
                emergency_reason,
            )
            .unwrap_or_else(|e| {
                eprintln!("error: {e}");
                process::exit(2);
            });
            print_admin_result(run_admin_propose_rules_upgrade(
                &cli, &prepared, key, *gateway,
            ));
            return;
        }
        Command::AdminApprove {
            proposal_id,
            key,
            gateway,
        } => {
            let proposal_id = parse_fixed_hex::<32>(proposal_id, "--proposal-id", true)
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
            print_admin_result(run_admin_approve(&cli, &proposal_id, key, *gateway));
            return;
        }
        Command::AdminQueue { gateway } => {
            let result = run_admin_queue(&cli, *gateway).map(|json| (json, true));
            print_admin_result(result);
            return;
        }
        Command::CheckDescribe { file } => {
            let text = match file {
                Some(path) => std::fs::read_to_string(path).unwrap_or_else(|e| {
                    eprintln!("error: failed to read {}: {e}", path.display());
                    process::exit(2);
                }),
                None => {
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf).unwrap_or_else(|e| {
                        eprintln!("error: failed to read stdin: {e}");
                        process::exit(2);
                    });
                    buf
                }
            };
            let json = Json::parse(&text).unwrap_or_else(|e| {
                eprintln!("error: invalid /describe JSON: {e}");
                process::exit(2);
            });
            match check_describe_json(&json) {
                Ok(()) => {
                    let digest_str = match json.get("marketsDigest") {
                        None | Some(Json::Null) => "null".to_string(),
                        Some(Json::Str(s)) => {
                            let valid = parse_hex(s).is_some_and(|b| b.len() == 32);
                            if !valid {
                                eprintln!("FAIL: invalid marketsDigest in /describe JSON");
                                process::exit(1);
                            }
                            s.clone()
                        }
                        Some(_) => {
                            eprintln!("FAIL: marketsDigest in /describe JSON must be string or null");
                            process::exit(1);
                        }
                    };
                    println!(
                        "OK: no privileged or validator keys match small Local seeds (marketsDigest={digest_str})"
                    );
                    return;
                }
                Err(findings) => {
                    for f in &findings {
                        eprintln!("FAIL: {f}");
                    }
                    process::exit(1);
                }
            }
        }
        Command::SnapshotExport {
            mode,
            height,
            storage,
            out,
        } => {
            let snap_mode = match mode.as_str() {
                "live" => SnapshotMode::LiveCheckpoint,
                "regenesis" => SnapshotMode::RegenesisCutUnwound,
                other => {
                    eprintln!("error: unknown --mode {other:?} (expected live or regenesis)");
                    process::exit(2);
                }
            };
            let chain_dir = storage.join("chain");
            let genesis_path = cli
                .genesis
                .clone()
                .unwrap_or_else(|| chain_dir.join("genesis.json"));
            let gf = GenesisFile::load(&genesis_path).unwrap_or_else(|e| {
                eprintln!("error: failed to load genesis {}: {e}", genesis_path.display());
                process::exit(1);
            });
            let base_snap_path = cli.genesis_snapshot.clone().or_else(|| {
                let p = chain_dir.join("genesis_snapshot.drpsnap3");
                p.exists().then_some(p)
            });
            let mut chain = if let Some(sp) = base_snap_path {
                let raw = std::fs::read(&sp).unwrap_or_else(|e| {
                    eprintln!("error: failed to read {}: {e}", sp.display());
                    process::exit(1);
                });
                let snap = CanonSnapshot::decode(&raw).unwrap_or_else(|| {
                    eprintln!("error: invalid DRPSNAP3 {}", sp.display());
                    process::exit(1);
                });
                let gen = gf.to_genesis().unwrap_or_else(|e| {
                    eprintln!("error: invalid genesis: {e}");
                    process::exit(1);
                });
                Chain::from_drpsnap3_regenesis(&gen, &snap).unwrap_or_else(|e| {
                    eprintln!("error: regenesis restore failed: {e}");
                    process::exit(1);
                })
            } else {
                gf.chain().unwrap_or_else(|e| {
                    eprintln!("error: genesis build failed: {e}");
                    process::exit(1);
                })
            };
            let (_, recovered) = Store::open(chain_dir, KEPT_BLOCKS).unwrap_or_else(|e| {
                eprintln!("error: failed to open store: {e}");
                process::exit(1);
            });
            let target_h = *height;
            for (sh, bytes) in &recovered.snapshots {
                if target_h.is_some_and(|t| *sh > t) {
                    continue;
                }
                if let Some(live) = LiveSnapshot::decode(bytes) {
                    if let Ok(verified) = live.verify(&chain) {
                        chain = verified.chain;
                        break;
                    }
                }
            }
            let blocks_by_digest: std::collections::BTreeMap<_, _> = recovered
                .blocks
                .into_iter()
                .map(|b| (b.digest(), b))
                .collect();
            let mut by_height = std::collections::BTreeMap::new();
            for (digest, _) in &recovered.finals {
                if let Some(b) = blocks_by_digest.get(digest) {
                    if b.height > chain.head.height && target_h.is_none_or(|t| b.height <= t) {
                        by_height.insert(b.height, b.clone());
                    }
                }
            }
            for (_, block) in by_height {
                if block.height != chain.head.height + 1 {
                    break;
                }
                match chain.execute(&block, &Unchecked) {
                    Ok((next, _)) => chain = next,
                    Err(e) => {
                        eprintln!(
                            "error: replay failed at height {} (head h={}, t={}, v={}, blk t={}, v={}, pv={}): {e}",
                            block.height,
                            chain.head.height,
                            chain.head.term,
                            chain.head.view,
                            block.term,
                            block.view,
                            block.parent_view
                        );
                        process::exit(1);
                    }
                }
            }
            if snap_mode == SnapshotMode::RegenesisCutUnwound {
                let (unwound, _) = chain.unwind_for_regenesis();
                chain = unwound;
            }
            let mut snap = chain.export_drpsnap3(snap_mode);
            snap.sections
                .entry(snap_ns::FULL_STATE_BLOB)
                .or_insert_with(|| Section::new(snap_ns::FULL_STATE_BLOB))
                .records
                .insert(
                    b"genesis_file".to_vec(),
                    gf.to_json().canonical().into_bytes(),
                );
            snap.seal_root();
            let encoded = snap.encode();
            if let Some(parent) = out.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            std::fs::write(out, &encoded).unwrap_or_else(|e| {
                eprintln!("error: failed to write {}: {e}", out.display());
                process::exit(1);
            });
            println!(
                "{}",
                Json::obj([
                    ("height", Json::Int(snap.header.height as i64)),
                    ("bytes", Json::Int(encoded.len() as i64)),
                    (
                        "stateRoot",
                        Json::from(hex(&snap.header.canonical_snapshot_root)),
                    ),
                ])
                .canonical()
            );
            return;
        }
        Command::SnapshotUnwind { input, out } => {
            let raw = std::fs::read(input).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", input.display());
                process::exit(1);
            });
            let snap = CanonSnapshot::decode(&raw).unwrap_or_else(|| {
                eprintln!("error: invalid DRPSNAP3 {}", input.display());
                process::exit(1);
            });
            let gf_bytes = snap
                .sections
                .get(&snap_ns::FULL_STATE_BLOB)
                .and_then(|s| s.records.get(b"genesis_file".as_slice()))
                .unwrap_or_else(|| {
                    eprintln!("error: snapshot missing embedded public genesis metadata");
                    process::exit(1);
                });
            let gf_text = std::str::from_utf8(gf_bytes).unwrap_or_else(|e| {
                eprintln!("error: invalid genesis metadata utf8: {e}");
                process::exit(1);
            });
            let gf = GenesisFile::from_json(
                &Json::parse(gf_text).unwrap_or_else(|e| {
                    eprintln!("error: invalid genesis metadata json: {e}");
                    process::exit(1);
                }),
            )
            .unwrap_or_else(|e| {
                eprintln!("error: invalid genesis metadata: {e}");
                process::exit(1);
            });
            let fresh = gf.chain().unwrap_or_else(|e| {
                eprintln!("error: failed to build base genesis: {e}");
                process::exit(1);
            });
            let state_bytes = snap
                .sections
                .get(&snap_ns::FULL_STATE_BLOB)
                .and_then(|s| s.records.get(b"chain_state".as_slice()))
                .unwrap_or_else(|| {
                    eprintln!("error: snapshot missing FULL_STATE_BLOB chain_state");
                    process::exit(1);
                });
            let restored = fresh.restore(state_bytes).unwrap_or_else(|| {
                eprintln!("error: failed to restore chain state from snapshot");
                process::exit(1);
            });
            let (unwound, refunded) = restored.unwind_for_regenesis();
            let mut out_snap = unwound.export_drpsnap3(SnapshotMode::RegenesisCutUnwound);
            out_snap
                .sections
                .entry(snap_ns::FULL_STATE_BLOB)
                .or_insert_with(|| Section::new(snap_ns::FULL_STATE_BLOB))
                .records
                .insert(b"genesis_file".to_vec(), gf_bytes.clone());
            out_snap.seal_root();
            let encoded = out_snap.encode();
            std::fs::write(out, &encoded).unwrap_or_else(|e| {
                eprintln!("error: failed to write {}: {e}", out.display());
                process::exit(1);
            });
            println!(
                "{}",
                Json::obj([
                    ("height", Json::Int(out_snap.header.height as i64)),
                    ("refundedItems", Json::Int(refunded as i64)),
                    ("transientEscrows", Json::Int(0)),
                    (
                        "stateRoot",
                        Json::from(hex(&out_snap.header.canonical_snapshot_root)),
                    ),
                ])
                .canonical()
            );
            return;
        }
        Command::RegenesisBuild {
            from_snapshot,
            parent_genesis,
            out_genesis,
        } => {
            let raw = std::fs::read(from_snapshot).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", from_snapshot.display());
                process::exit(1);
            });
            let snap = CanonSnapshot::decode(&raw).unwrap_or_else(|| {
                eprintln!("error: invalid DRPSNAP3 {}", from_snapshot.display());
                process::exit(1);
            });
            if snap.header.mode != SnapshotMode::RegenesisCutUnwound {
                eprintln!("error: regenesis-build requires a Mode 1 (RegenesisCutUnwound) DRPSNAP3 snapshot");
                process::exit(1);
            }
            let parent = GenesisFile::load(parent_genesis).unwrap_or_else(|e| {
                eprintln!("error: failed to load parent genesis: {e}");
                process::exit(1);
            });
            let mut next = parent.clone();
            next.version = GENESIS_FILE_VERSION;
            next.fork_lineage = ForkLineage {
                parent_chain_id: snap.header.chain_id,
                fork_epoch: snap.header.fork_epoch.saturating_add(1),
                fork_height: snap.header.height,
                genesis_snapshot_root: snap.header.canonical_snapshot_root,
            };
            let gen = next.to_genesis().unwrap_or_else(|e| {
                eprintln!("error: forked genesis failed validation: {e}");
                process::exit(1);
            });
            Chain::from_drpsnap3_regenesis(&gen, &snap).unwrap_or_else(|e| {
                eprintln!("error: regenesis restore validation failed: {e}");
                process::exit(1);
            });
            next.save(out_genesis).unwrap_or_else(|e| {
                eprintln!("error: failed to save {}: {e}", out_genesis.display());
                process::exit(1);
            });
            println!(
                "{}",
                Json::obj([
                    ("chainId", Json::from(hex(&gen.chain_id()))),
                    ("parentChainId", Json::from(hex(&next.fork_lineage.parent_chain_id))),
                    ("forkEpoch", Json::Int(i64::from(next.fork_lineage.fork_epoch))),
                    ("forkHeight", Json::Int(next.fork_lineage.fork_height as i64)),
                    (
                        "genesisSnapshotRoot",
                        Json::from(hex(&next.fork_lineage.genesis_snapshot_root)),
                    ),
                ])
                .canonical()
            );
            return;
        }
        Command::SnapshotDiff { expected, actual } => {
            let exp = CanonSnapshot::decode(&std::fs::read(expected).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", expected.display());
                process::exit(1);
            }))
            .unwrap_or_else(|| {
                eprintln!("error: invalid expected DRPSNAP3");
                process::exit(1);
            });
            let act = CanonSnapshot::decode(&std::fs::read(actual).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", actual.display());
                process::exit(1);
            }))
            .unwrap_or_else(|| {
                eprintln!("error: invalid actual DRPSNAP3");
                process::exit(1);
            });
            let diffs = CanonSnapshot::diff_balances(&exp, &act);
            if !diffs.is_empty() {
                for d in &diffs {
                    eprintln!("DIFF: {d:?}");
                }
                process::exit(1);
            }
            println!(
                "{}",
                Json::obj([
                    ("diffCount", Json::Int(0)),
                    ("zeroWeiDiff", Json::Bool(true)),
                    ("expectedHeight", Json::Int(exp.header.height as i64)),
                    ("actualHeight", Json::Int(act.header.height as i64)),
                ])
                .canonical()
            );
            return;
        }
        Command::ExportProof {
            snapshot,
            account,
            out,
        } => {
            let snap = CanonSnapshot::decode(&std::fs::read(snapshot).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", snapshot.display());
                process::exit(1);
            }))
            .unwrap_or_else(|| {
                eprintln!("error: invalid DRPSNAP3");
                process::exit(1);
            });
            let fallback = || {
                snap.sections
                    .get(&snap_ns::ACCOUNTS)
                    .and_then(|s| s.records.keys().next().map(|k| (snap_ns::ACCOUNTS, k.clone())))
                    .or_else(|| {
                        snap.sections
                            .get(&snap_ns::CHAIN_METADATA)
                            .and_then(|s| {
                                s.records
                                    .keys()
                                    .next()
                                    .map(|k| (snap_ns::CHAIN_METADATA, k.clone()))
                            })
                    })
                    .unwrap_or_else(|| {
                        eprintln!("error: snapshot has no provable leaves");
                        process::exit(1);
                    })
            };
            let target_key = if let Some(acc_hex) = account {
                let k = parse_hex_key(acc_hex, "--account").unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
                let mut leaf_k = Vec::with_capacity(34);
                leaf_k.extend_from_slice(b"ka");
                leaf_k.extend_from_slice(&k);
                if snap
                    .sections
                    .get(&snap_ns::ACCOUNTS)
                    .is_some_and(|s| s.records.contains_key(&leaf_k))
                {
                    (snap_ns::ACCOUNTS, leaf_k)
                } else {
                    fallback()
                }
            } else {
                fallback()
            };
            let proof = snap.prove(target_key.0, &target_key.1).unwrap_or_else(|| {
                eprintln!("error: failed to construct CSMT proof");
                process::exit(1);
            });
            let encoded = proof.encode();
            std::fs::write(out, &encoded).unwrap_or_else(|e| {
                eprintln!("error: failed to write {}: {e}", out.display());
                process::exit(1);
            });
            println!(
                "{}",
                Json::obj([
                    ("proofBytes", Json::Int(encoded.len() as i64)),
                    ("namespace", Json::Int(i64::from(target_key.0))),
                    (
                        "stateRoot",
                        Json::from(hex(&snap.header.canonical_snapshot_root)),
                    ),
                ])
                .canonical()
            );
            return;
        }
        Command::VerifyProof { snapshot, proof } => {
            let snap = CanonSnapshot::decode(&std::fs::read(snapshot).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", snapshot.display());
                process::exit(1);
            }))
            .unwrap_or_else(|| {
                eprintln!("error: invalid DRPSNAP3");
                process::exit(1);
            });
            let raw = std::fs::read(proof).unwrap_or_else(|e| {
                eprintln!("error: failed to read {}: {e}", proof.display());
                process::exit(1);
            });
            let decoded = CsmtProof::decode(&raw).unwrap_or_else(|| {
                eprintln!("error: malformed CSMT proof");
                process::exit(1);
            });
            if !decoded.verify(&snap.header.canonical_snapshot_root) {
                eprintln!("error: CSMT proof verification FAILED against canonical_snapshot_root");
                process::exit(1);
            }
            if raw.len() >= 1024 {
                eprintln!("error: CSMT proof {} bytes exceeds < 1 KB ceiling", raw.len());
                process::exit(1);
            }
            println!(
                "{}",
                Json::obj([
                    ("verified", Json::Bool(true)),
                    ("proofBytes", Json::Int(raw.len() as i64)),
                    (
                        "stateRoot",
                        Json::from(hex(&snap.header.canonical_snapshot_root)),
                    ),
                ])
                .canonical()
            );
            return;
        }
        Command::VerifyReplayReject {
            genesis,
            parent_genesis,
        } => {
            let g0 = GenesisFile::load(parent_genesis).unwrap_or_else(|e| {
                eprintln!("error: failed to load parent genesis: {e}");
                process::exit(1);
            });
            let g1 = GenesisFile::load(genesis).unwrap_or_else(|e| {
                eprintln!("error: failed to load forked genesis: {e}");
                process::exit(1);
            });
            let cid0 = g0.to_genesis().unwrap().chain_id();
            let cid1 = g1.to_genesis().unwrap().chain_id();
            if cid0 == cid1 {
                eprintln!("error: forked chain_id equals parent chain_id");
                process::exit(1);
            }
            let key = generate_ed25519_key().unwrap_or_else(|e| {
                eprintln!("error: keygen failed: {e}");
                process::exit(1);
            });
            let tx = Tx::sign(
                &cid0,
                &key,
                0,
                Call::Kernel(TxBody::Transfer {
                    to: AccountId(key_of(&key.public_key())),
                    asset: mine_kernel::Asset::Mine,
                    amount: 1,
                    tag: 0,
                }),
            );
            let w0 = &g0.wallet;
            let w1 = &g1.wallet;
            if !tx.verify(&cid0, w0) {
                eprintln!("error: parent-signed tx failed verification on parent chain_id");
                process::exit(1);
            }
            if tx.verify(&cid1, w1) {
                eprintln!("error: SECURITY FAILURE — parent-signed tx verified on forked chain_id");
                process::exit(1);
            }
            println!(
                "{}",
                Json::obj([
                    ("replayRejected", Json::Bool(true)),
                    ("parentChainId", Json::from(hex(&cid0))),
                    ("forkChainId", Json::from(hex(&cid1))),
                ])
                .canonical()
            );
            return;
        }
        _ => {}
    }

    let local = local_of(&cli);
    match cli.command {
        Command::GenesisKeygen { .. }
        | Command::GenesisDeal { .. }
        | Command::GenesisDkg { .. }
        | Command::AdminPause { .. }
        | Command::AdminProposeRulesUpgrade { .. }
        | Command::AdminApprove { .. }
        | Command::AdminQueue { .. }
        | Command::CheckDescribe { .. }
        | Command::SnapshotExport { .. }
        | Command::SnapshotUnwind { .. }
        | Command::RegenesisBuild { .. }
        | Command::SnapshotDiff { .. }
        | Command::ExportProof { .. }
        | Command::VerifyProof { .. }
        | Command::VerifyReplayReject { .. } => unreachable!(),
        Command::Validator {
            index,
            storage,
            identity_key,
            term0_share,
            keep_term0_share,
            external_addr,
            p2p_mode: _,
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
            web_allow_ip,
            web_internal_bind,
        } => {
            let (chain, gateway_addr, web_port, network) = if let Some(genesis_path) = &cli.genesis
            {
                let id_path = identity_key.unwrap_or_else(|| {
                    eprintln!("error: --identity-key <path> is required when --genesis is used");
                    process::exit(2);
                });
                let gf = GenesisFile::load(genesis_path).unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
                let loopback_override = (cli.base_port != 4300
                    && gf
                        .operators
                        .iter()
                        .all(|o| o.p2p.ip().is_loopback() && o.gateway.ip().is_loopback()))
                .then_some(cli.base_port);
                let op = gf.operator(index).unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
                let signer = read_ed25519_key_file(&id_path).unwrap_or_else(|e| {
                    eprintln!("error: failed to load --identity-key: {e}");
                    process::exit(2);
                });
                let my_pub = key_of(&signer.public_key());
                if my_pub != op.public_key {
                    eprintln!(
                        "error: --identity-key public key {} does not match operator[{index}] publicKey {} in genesis",
                        hex(&my_pub),
                        hex(&op.public_key)
                    );
                    process::exit(2);
                }
                let share = term0_share_for_start(
                    &gf,
                    &signer,
                    term0_share.as_deref(),
                    share_key.as_deref(),
                    &storage,
                    keep_term0_share,
                )
                .unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
                let chain = if let Some(snap_path) = &cli.genesis_snapshot {
                    let raw = std::fs::read(snap_path).unwrap_or_else(|e| {
                        eprintln!("error: failed to read --genesis-snapshot: {e}");
                        process::exit(2);
                    });
                    let snap = CanonSnapshot::decode(&raw).unwrap_or_else(|| {
                        eprintln!("error: invalid --genesis-snapshot DRPSNAP3");
                        process::exit(2);
                    });
                    let gen = gf.to_genesis().unwrap_or_else(|e| {
                        eprintln!("error: file-backed genesis invalid: {e}");
                        process::exit(2);
                    });
                    Chain::from_drpsnap3_regenesis(&gen, &snap).unwrap_or_else(|e| {
                        eprintln!("error: regenesis snapshot restore failed: {e}");
                        process::exit(2);
                    })
                } else {
                    gf.chain().unwrap_or_else(|e| {
                        eprintln!("error: file-backed genesis failed to build: {e}");
                        process::exit(2);
                    })
                };
                let (gateway_addr, web_port) = match loopback_override {
                    Some(bp) => (
                        SocketAddr::new(op.gateway.ip(), bp + 100 + index as u16),
                        bp + 200 + index as u16,
                    ),
                    None => (op.gateway, op.web_port()),
                };
                (
                    chain,
                    gateway_addr,
                    web_port,
                    validator::Network::File {
                        genesis: gf,
                        genesis_snapshot: cli.genesis_snapshot.clone(),
                        external_addr,
                        p2p_base_port: loopback_override,
                        index,
                        signer,
                        share,
                    },
                )
            } else {
                let local = require_local(&local);
                let gateway_addr = local.gateway_addr(index);
                let p2p_addr = local.p2p_addr(index);
                if let Err(msg) = check_local_key_policy(
                    web_bind,
                    gateway_addr.ip(),
                    p2p_addr.ip(),
                    cli.insecure_test_keys,
                    cli.allow_public_test_keys,
                ) {
                    eprintln!("error: {msg}");
                    process::exit(2);
                }
                let chain = local.chain();
                let web_port = local.gateway_port(index) + 100;
                (
                    chain,
                    gateway_addr,
                    web_port,
                    validator::Network::Local { local, index },
                )
            };

            if let Some(bind) = web_internal_bind {
                if let Err(msg) = check_internal_web_bind(bind) {
                    eprintln!("error: {msg}");
                    process::exit(2);
                }
            }

            let hub = Hub::new(chain);
            let listener = TcpListener::bind(gateway_addr).expect("the gateway port is free");
            hub.serve_with_limits(
                listener,
                tcp_gateway_limits(gateway_addr.ip(), web_allow_ip.clone()),
            );
            // The same gateway for a browser, a hundred ports up: WebSocket and plain HTTP
            // (`mine_gateway::ws`; docs/build/CLIENT.md). A public bind with no explicit limit
            // flags takes production bounds; loopback keeps the unlimited test default.
            let web = TcpListener::bind((web_bind, web_port))
                .expect("the browser gateway's port is free");
            let internal_allow_ips = web_allow_ip.clone();
            hub.serve_web_with(
                web,
                effective_web_limits(
                    web_bind,
                    web_connections,
                    web_per_address,
                    web_opens_per_ten_seconds,
                    web_forwarded_by,
                    web_allow_ip,
                ),
            );
            if let Some(bind) = web_internal_bind {
                let internal = TcpListener::bind(bind)
                    .expect("the internal browser gateway's port is free");
                let limits = WebLimits {
                    allow_ips: internal_allow_ips,
                    ..WebLimits::default()
                };
                hub.serve_web_with(internal, limits);
            }
            let connect = hub.clone();
            validator::run(validator::Args {
                network,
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
            let local = require_local(&local);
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
                            let report = agent.play_heat(tier, heat as u64);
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
            let local = require_local(&local);
            let genesis = Arc::new(local.genesis());
            let addrs = gateways(&local);
            // Seven project bots take their places in the lowest tier's lobby and wait.
            let mut threads = Vec::new();
            for i in 0..7 {
                let (local, genesis) = (local.clone(), genesis.clone());
                threads.push(thread::spawn(move || {
                    Agent::new(&genesis, gateways(&local), i, local.bot_key(i), false)
                        .play_heat(0, newcomer as u64)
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
            let mut reports = vec![agent.play_heat(0, 0)];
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
            let local = require_local(&local);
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
            let gw = if let Some(genesis_path) = &cli.genesis {
                let gf = GenesisFile::load(genesis_path).unwrap_or_else(|e| {
                    eprintln!("error: {e}");
                    process::exit(2);
                });
                gf.operator(index)
                    .unwrap_or_else(|e| {
                        eprintln!("error: {e}");
                        process::exit(2);
                    })
                    .gateway
            } else {
                require_local(&local).gateway_addr(index)
            };
            let addr = vec![gw];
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
                                let now = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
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
            let local = require_local(&local);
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

fn parse_pause_target(raw: &str) -> Result<ChainInput, String> {
    let (kind, id_str) = raw
        .split_once(':')
        .ok_or_else(|| format!("invalid --target {raw:?}: expected house:<id>, pool:<id>, or art:<id>"))?;
    let id: u32 = id_str
        .parse()
        .map_err(|_| format!("invalid --target numeric id in {raw:?}"))?;
    match kind {
        "house" => Ok(ChainInput::HouseGame {
            game: GameId(id),
            on: false,
        }),
        "pool" => Ok(ChainInput::PoolAdmin {
            business: BusinessId(id),
            call: Box::new(PoolAdmin::EmergencyPause),
        }),
        "art" => Ok(ChainInput::ArtAdmin {
            call: ArtAdmin::SetReleasePaused {
                release_id: id,
                paused: true,
            },
        }),
        _ => Err(format!(
            "unsupported --target kind {kind:?} (expected house, pool, or art)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn refuses_local_keys_on_non_loopback_web_bind_without_override() {
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let pub_ip: IpAddr = "198.51.100.1".parse().unwrap();
        let any_ip = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

        // Non-loopback web bind refused even if --insecure-test-keys is set.
        let err = check_local_key_policy(pub_ip, lo, lo, true, false).unwrap_err();
        assert!(err.contains("--allow-public-test-keys"), "unexpected: {err}");

        let err_any = check_local_key_policy(any_ip, lo, lo, true, false).unwrap_err();
        assert!(err_any.contains("--allow-public-test-keys"), "unexpected: {err_any}");

        // Non-loopback gateway/p2p refused without --allow-public-test-keys.
        let err_gw = check_local_key_policy(lo, pub_ip, pub_ip, true, false).unwrap_err();
        assert!(err_gw.contains("--allow-public-test-keys"), "unexpected: {err_gw}");

        // Allowed only when --allow-public-test-keys is explicitly set.
        assert!(check_local_key_policy(pub_ip, pub_ip, pub_ip, false, true).is_ok());
    }

    #[test]
    fn refuses_local_keys_on_loopback_without_insecure_flag() {
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let err = check_local_key_policy(lo, lo, lo, false, false).unwrap_err();
        assert!(err.contains("--insecure-test-keys"), "unexpected: {err}");
        assert!(check_local_key_policy(lo, lo, lo, true, false).is_ok());
    }

    #[test]
    fn public_web_binds_get_production_limits_unless_any_limit_is_explicit() {
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let public: IpAddr = "192.0.2.10".parse().unwrap();
        let production = WebLimits::production();

        let limits = effective_web_limits(public, 0, 0, 0, Vec::new(), Vec::new());
        assert_eq!(limits.connections, production.connections);
        assert_eq!(limits.per_address, production.per_address);
        assert_eq!(
            limits.opens_per_ten_seconds,
            production.opens_per_ten_seconds
        );

        // Even one explicit flag means the operator's exact triplet is kept: zeroes elsewhere are
        // deliberate in that configuration, not filled in behind their back.
        let explicit = effective_web_limits(public, 7, 0, 0, Vec::new(), Vec::new());
        assert_eq!(explicit.connections, 7);
        assert_eq!(explicit.per_address, 0);
        assert_eq!(explicit.opens_per_ten_seconds, 0);

        // Loopback validators and tests stay unlimited unless flags say otherwise.
        let loopback = effective_web_limits(lo, 0, 0, 0, Vec::new(), Vec::new());
        assert_eq!(loopback.connections, 0);
        assert_eq!(loopback.per_address, 0);
        assert_eq!(loopback.opens_per_ten_seconds, 0);
    }

    #[test]
    fn internal_web_bind_is_loopback_only_and_tcp_follows_gateway_reachability() {
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let public: IpAddr = "192.0.2.10".parse().unwrap();
        assert!(check_internal_web_bind(SocketAddr::new(lo, 18100)).is_ok());
        assert!(check_internal_web_bind(SocketAddr::new(public, 18100)).is_err());
        assert_eq!(tcp_gateway_limits(lo, Vec::new()).connections, 0);
        let trusted: IpAddr = "198.51.100.20".parse().unwrap();
        let tcp = tcp_gateway_limits(public, vec![trusted]);
        assert_eq!(tcp.connections, WebLimits::production().connections);
        assert_eq!(tcp.allow_ips, vec![trusted]);
    }

    #[test]
    fn parses_operator_spec_ipv4_and_ipv6() {
        let key = generate_ed25519_key().unwrap();
        let pub_hex = hex(&key_of(&key.public_key()));
        let spec = format!("{pub_hex}:2:de:127.0.0.1:25500:127.0.0.1:25600");
        let op = parse_operator_spec(&spec).unwrap();
        assert_eq!(op.public_key, key_of(&key.public_key()));
        assert_eq!(op.host, 2);
        assert_eq!(op.country, *b"DE");
        assert_eq!(op.p2p, "127.0.0.1:25500".parse::<SocketAddr>().unwrap());
        assert_eq!(op.gateway, "127.0.0.1:25600".parse::<SocketAddr>().unwrap());

        let spec6 = format!("{pub_hex}:0:fi:[::1]:25501:[::1]:25601");
        let op6 = parse_operator_spec(&spec6).unwrap();
        assert_eq!(op6.p2p, "[::1]:25501".parse::<SocketAddr>().unwrap());
    }

    #[test]
    fn parses_admin_rules_upgrade_command_with_default_expiry() {
        let source = "ab".repeat(20);
        let binary = "cd".repeat(32);
        let cli = Cli::try_parse_from([
            "mine-validator",
            "admin-propose-rules-upgrade",
            "--rules-version",
            "2",
            "--target-height",
            "1200",
            "--source-commit",
            &source,
            "--binary-sha256",
            &binary,
            "--serial",
            "0",
            "--key",
            "admin.key",
        ])
        .unwrap();
        let Command::AdminProposeRulesUpgrade {
            rules_version,
            target_height,
            serial,
            expires_hours,
            emergency_reason,
            ..
        } = cli.command
        else {
            panic!("expected admin-propose-rules-upgrade");
        };
        assert_eq!(rules_version, 2);
        assert_eq!(target_height, 1200);
        assert_eq!(serial, 0);
        assert_eq!(expires_hours, 72);
        assert_eq!(emergency_reason, None);
    }

    #[test]
    fn fixed_hex_parsing_enforces_shape_and_prefix_policy() {
        let source = "ab".repeat(20);
        assert_eq!(
            parse_fixed_hex::<20>(&source, "--source-commit", false).unwrap(),
            [0xab; 20]
        );
        assert!(parse_fixed_hex::<20>(&source, "--proposal-id", true).is_err());
        let prefixed = format!("0x{}", "cd".repeat(32));
        assert_eq!(
            parse_fixed_hex::<32>(&prefixed, "--proposal-id", true).unwrap(),
            [0xcd; 32]
        );
        assert!(parse_fixed_hex::<32>(&prefixed[..65], "--proposal-id", true).is_err());
    }

    #[test]
    fn rules_upgrade_proposal_carries_release_and_exact_notice() {
        let source = "ab".repeat(20);
        let binary = "cd".repeat(32);
        let prepared = prepare_rules_upgrade(2, 12_345, &source, &binary, 7, 24, &None).unwrap();
        let proposal = rules_upgrade_proposal(&prepared, 123_456_789);
        assert_eq!(proposal.serial, 7);
        assert_eq!(proposal.expires_ms, 123_456_789);
        assert!(matches!(
            proposal.action,
            ChainInput::Notice {
                change: Change::RulesUpgrade {
                    rules_version: 2,
                    height: 12_345
                },
                epoch: 0
            }
        ));
        let release = proposal.release.as_ref().unwrap();
        assert_eq!(release.source_commit, [0xab; 20]);
        assert_eq!(release.binary_sha256, [0xcd; 32]);
        assert!(admin::Proposal::decode(&proposal.encode()).is_some());
        assert!(
            prepare_rules_upgrade(2, 12_345, &"00".repeat(20), &binary, 7, 24, &None).is_err()
        );
    }

    #[test]
    fn proposal_expiry_uses_consensus_maximum_when_default_exceeds_it() {
        let (expires, window) = proposal_expiry_ms(10_000, 72).unwrap();
        assert_eq!(window, admin::ADMIN_DELAY_MS);
        assert_eq!(expires, 10_000 + admin::ADMIN_DELAY_MS);
        let (_, short) = proposal_expiry_ms(10_000, 6).unwrap();
        assert_eq!(short, 6 * HOUR_MS);
        let (_, clamped) = proposal_expiry_ms(10_000, u64::MAX).unwrap();
        assert_eq!(clamped, admin::ADMIN_DELAY_MS);
    }

    #[test]
    fn admin_queue_accepts_an_explicit_gateway_without_genesis() {
        let cli = Cli::try_parse_from([
            "mine-validator",
            "admin-queue",
            "--gateway",
            "127.0.0.1:39200",
        ])
        .unwrap();
        let Command::AdminQueue { gateway } = &cli.command else {
            panic!("expected admin-queue");
        };
        let gateway = gateway.expect("gateway parsed");
        assert_eq!(load_admin_queue_gateway(&cli, Some(gateway)).unwrap(), gateway);
    }

    #[test]
    fn approval_status_distinguishes_voting_regular_emergency_and_refusal() {
        let id = "0xaa";
        assert_eq!(approval_status(&[], id, true), ("voting", false));
        assert_eq!(approval_status(&[], id, false), ("refused", false));
        let regular = vec![(id.to_string(), "queued".to_string())];
        assert_eq!(approval_status(&regular, id, true), ("queued", true));
        let emergency = vec![(id.to_string(), "emergencyQueued".to_string())];
        assert_eq!(
            approval_status(&emergency, id, true),
            ("emergencyQueued", true)
        );
    }
}
