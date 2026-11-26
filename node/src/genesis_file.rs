//! File-backed genesis and OS-random key/deal generation for real networks.
//!
//! [`crate::local::Local`] derives every privileged key from small integers and deals the first
//! term's threshold key from `StdRng::seed_from_u64(42)`. That is strictly for tests and loopback
//! test networks. Real networks load their genesis from a [`GenesisFile`] produced from
//! OS-random keys (`genesis-keygen` / `genesis-deal`), with private keys and term-0 shares kept
//! only in mode-0600 files on the host that holds them.
//!
//! Nothing in this module ever logs, prints, or places private key bytes or threshold share bytes
//! into error messages.
use crate::{
    custody_codec,
    describe::NodeRules,
    dkg,
    exec::{markets::MarketLaunch, Chain, ForkLineage, Genesis},
    local::Tuning,
    types::{dec, key_of, Key},
    wallet::WalletRules,
};
use commonware_codec::Encode;
use commonware_cryptography::{
    bls12381::{
        dkg::feldman_desmedt::deal,
        primitives::{group::Share, sharing::Mode, variant::MinSig},
    },
    ed25519, Signer as _,
};
use commonware_utils::{ordered::Set, N3f1, TryCollect};
use mine_core::{hex, parse_hex, Json};
use mine_kernel::{
    custody::{
        Config, GenesisCustody, Policy, Quorum, D489_TIMELOCK_THRESHOLD,
        D489_TREASURY_DAY_LIMIT_BPS, ROTATE_DELAY_MS,
    },
    AccountId, Item, LossClaimConfig, MinerShare, MiningClose, Params, ProjectKeys, MINE,
};
use mine_registry::{OperatorInfo, Stage};
use mine_table::Rules;
use rand::{rngs::StdRng, SeedableRng};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    path::Path,
};

/// Current genesis file schema version (v1 and v2 are both accepted on load).
pub const GENESIS_FILE_VERSION: u32 = 2;

/// Whether writing a key or share file refuses to overwrite an existing file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteMode {
    /// Fail with `AlreadyExists` if the target path already exists.
    CreateNew,
    /// Atomically replace any existing file at the target path.
    Overwrite,
}

/// One validator operator entry in a [`GenesisFile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorEntry {
    /// The validator's Ed25519 identity public key.
    pub public_key: Key,
    /// The operator's account key (ordinarily equal to `public_key`).
    pub account: Key,
    /// Hosting provider identifier for stage diversity checks.
    pub host: u32,
    /// Two-letter ASCII ISO country code.
    pub country: [u8; 2],
    /// Peer-to-peer listen/dial socket address.
    pub p2p: SocketAddr,
    /// TCP gateway listen/dial socket address.
    pub gateway: SocketAddr,
}

impl OperatorEntry {
    /// The browser WebSocket/HTTP gateway port for this operator (`gateway.port() + 100`).
    #[must_use]
    pub fn web_port(&self) -> u16 {
        self.gateway.port().saturating_add(100)
    }

    /// Encode this operator entry as canonical JSON (public fields only).
    #[must_use]
    pub fn to_json(&self) -> Json {
        let country = std::str::from_utf8(&self.country).unwrap_or("XX");
        Json::obj([
            ("publicKey", Json::from(hex(&self.public_key))),
            ("account", Json::from(hex(&self.account))),
            ("host", Json::Int(i64::from(self.host))),
            ("country", Json::from(country)),
            ("p2p", Json::from(self.p2p.to_string())),
            ("gateway", Json::from(self.gateway.to_string())),
        ])
    }

    /// Parse an operator entry from JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if any required field is missing or malformed.
    pub fn from_json(json: &Json) -> Result<Self, String> {
        let public_key = json_key(json, "publicKey")?;
        let account = match json.get("account") {
            Some(v) if !v.is_null() => parse_key_json(v, "account")?,
            _ => public_key,
        };
        let host = json_u64(json, "host")?
            .try_into()
            .map_err(|_| "operator host overflows u32".to_string())?;
        let country_str = json_str(json, "country")?;
        let country_bytes = country_str.as_bytes();
        if country_bytes.len() != 2 || !country_bytes.iter().all(u8::is_ascii_alphabetic) {
            return Err(format!(
                "operator country must be 2 ASCII letters: {country_str:?}"
            ));
        }
        let country = [
            country_bytes[0].to_ascii_uppercase(),
            country_bytes[1].to_ascii_uppercase(),
        ];
        let p2p: SocketAddr = json_str(json, "p2p")?
            .parse()
            .map_err(|e| format!("invalid operator p2p address: {e}"))?;
        let gateway: SocketAddr = json_str(json, "gateway")?
            .parse()
            .map_err(|e| format!("invalid operator gateway address: {e}"))?;
        Ok(Self {
            public_key,
            account,
            host,
            country,
            p2p,
            gateway,
        })
    }
}

/// A file-backed genesis specification with public keys and a dealt term-0 DKG output.
///
/// Contains strictly public configuration and public key material; never holds private keys or
/// secret threshold shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisFile {
    /// Schema version (must be [`GENESIS_FILE_VERSION`]).
    pub version: u32,
    /// Chain name mixed into `chain_id`.
    pub name: String,
    /// Network start timestamp in Unix milliseconds.
    pub start_ms: u64,
    /// Batched table tick in milliseconds.
    pub tick_ms: i64,
    /// Steps of the stand-in delay.
    pub delay_steps: u32,
    /// Blocks a ceremony's dealers have for their logs.
    pub ceremony_blocks: u64,
    /// Blocks between a ceremony's result and takeover.
    pub takeover_blocks: u64,
    /// Whether public tables enforce their minimum house seats.
    pub house_min: bool,
    /// Optional opening/reveal window in milliseconds (settled default if `None`).
    pub window_ms: Option<i64>,
    /// Optional owner-change wait in blocks (settled default if `None`).
    pub owner_wait: Option<u64>,
    /// Optional mining/forward tuning parameters.
    pub tuning: Option<Tuning>,
    /// Allowed WebAuthn passkey RP IDs and origins.
    pub wallet: WalletRules,
    /// Whether to apply staged devnet thresholds (`faucet_opens_at`, `tables_open_at`, staged forward).
    pub staged_devnet: bool,
    /// Number of bootstrap mining epochs credited to `project_keys.fleet` (0 for production).
    /// Two parts in three of what the fleet mines go to the faucet by rule (GDD 9.2), so these
    /// hours are what the faucet holds when the network starts.
    pub bootstrap_epochs: u32,
    /// The faucet's balance at which it opens, in base units, in place of the settled or staged
    /// figure. `Some(0)` opens it at the first block, so a newcomer's first grant is paid at once
    /// from what the bootstrap put in it (D-418/D-419 starter grant).
    pub faucet_opens_at: Option<u128>,
    /// The project's named account public keys.
    pub project_keys: ProjectKeys,
    /// Optional genesis custody configurations (D-489: investors, team, treasury multisigs).
    pub custody: mine_kernel::custody::GenesisCustody,
    /// Optional D-497 loss-claim airdrop configuration bound at genesis.
    pub loss_claim: Option<LossClaimConfig>,
    /// Explicit chain admin signing keys (D-505); empty falls back to genesis operator accounts
    /// only on staged/devnet networks.
    pub admin_keys: Vec<Key>,
    /// Optional distinct 0-second pause-only guardian keys (D-505); empty defaults to admin keys.
    pub guardian_keys: Vec<Key>,
    /// Reviewed genesis market launch lines (canonical ChainInput hex or named bundles such as
    /// `d493-liquidity-rules`, `d493-mine-usdc-perp`, and `d495-meme`).
    pub markets: Vec<String>,
    /// Fork lineage (`ForkLineage::default()` at original genesis; populated on regenesis).
    pub fork_lineage: ForkLineage,
    /// Validator operators in index order.
    pub operators: Vec<OperatorEntry>,
    /// Encoded term-0 [`dkg::DkgOutput`] dealt from OS randomness.
    pub output: Vec<u8>,
}

/// Read `N` cryptographically random bytes from the operating system CSPRNG (`/dev/urandom`).
///
/// # Errors
///
/// Returns any I/O error opening or reading `/dev/urandom`.
pub fn os_random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut buf = [0u8; N];
    fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf)
}

/// Generate a fresh Ed25519 private key from OS randomness.
///
/// # Errors
///
/// Returns an I/O error if reading OS randomness fails.
pub fn generate_ed25519_key() -> io::Result<ed25519::PrivateKey> {
    let seed = os_random_bytes::<32>()?;
    dec::<ed25519::PrivateKey>(&seed)
        .ok_or_else(|| io::Error::other("OS random bytes did not decode as an ed25519 key"))
}

/// Write an Ed25519 private key to `path` as `0x`-prefixed lowercase hex with mode `0600`.
///
/// Creates missing parent directories with mode `0700`. Never logs or prints the key bytes.
///
/// # Errors
///
/// Returns an error if the file already exists under [`WriteMode::CreateNew`] or if writing fails.
pub fn write_private_key_file(
    path: &Path,
    key: &ed25519::PrivateKey,
    mode: WriteMode,
) -> io::Result<()> {
    let encoded = format!("{}\n", hex(key.encode().as_ref()));
    write_secret_file(path, encoded.as_bytes(), mode)
}

/// Read an Ed25519 private key from `path`, enforcing mode `0600` (no group/world permissions).
///
/// Accepts 32 raw bytes, 64 hex digits, or `0x`-prefixed 64 hex digits (with optional whitespace).
///
/// # Errors
///
/// Returns an error if permissions are too open, the file cannot be read, or the contents do not
/// decode as a 32-byte Ed25519 private key.
pub fn read_ed25519_key_file(path: &Path) -> io::Result<ed25519::PrivateKey> {
    enforce_secret_file_mode(path)?;
    let raw = read_hex_or_raw(path)?;
    if raw.len() != 32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is not an ed25519 private key: expected 32 bytes",
                path.display()
            ),
        ));
    }
    dec::<ed25519::PrivateKey>(&raw).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} does not hold a valid ed25519 private key",
                path.display()
            ),
        )
    })
}

/// Write a BLS12-381 threshold key share to `path` as `0x`-prefixed hex with mode `0600`.
///
/// # Errors
///
/// Returns an error if the file already exists under [`WriteMode::CreateNew`] or if writing fails.
pub fn write_share_file(path: &Path, share: &Share, mode: WriteMode) -> io::Result<()> {
    let encoded = format!("{}\n", hex(share.encode().as_ref()));
    write_secret_file(path, encoded.as_bytes(), mode)
}

/// Read a BLS12-381 threshold key share from `path`, enforcing mode `0600`.
///
/// # Errors
///
/// Returns an error if permissions are too open, reading fails, or decoding fails.
pub fn read_share_file(path: &Path) -> io::Result<Share> {
    enforce_secret_file_mode(path)?;
    let raw = read_hex_or_raw(path)?;
    dec::<Share>(&raw).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} does not hold a valid threshold key share",
                path.display()
            ),
        )
    })
}

/// Deal the first term's threshold key from OS randomness for the given validator set.
///
/// Draws 256 bits of entropy from `/dev/urandom` to seed ChaCha (`StdRng::from_seed`) and runs
/// Feldman-Desmedt dealing once offline. Only validator public keys are needed as input;
/// validator identity private keys never leave their hosts.
///
/// # Errors
///
/// Returns an error if the operator set is empty, contains duplicate or invalid public keys, or
/// OS randomness cannot be read.
pub fn deal_from_os_rng(
    operators: &[OperatorEntry],
) -> Result<(dkg::DkgOutput, Vec<(Key, Share)>), String> {
    if operators.is_empty() {
        return Err("cannot deal term-0 key for an empty operator set".into());
    }
    let keys: Vec<Key> = operators.iter().map(|o| o.public_key).collect();
    let set = dkg::set_of(&keys)
        .ok_or_else(|| "operators contain duplicate or invalid ed25519 public keys".to_string())?;
    let seed = os_random_bytes::<32>().map_err(|e| format!("failed to read OS randomness: {e}"))?;
    let rng = StdRng::from_seed(seed);
    let (output, shares) = deal::<MinSig, ed25519::PublicKey, N3f1>(rng, Mode::NonZeroCounter, set)
        .map_err(|e| format!("term-0 dealing failed: {e:?}"))?;
    let pairs = shares
        .iter_pairs()
        .map(|(pk, s)| (key_of(pk), s.clone()))
        .collect();
    Ok((output, pairs))
}

/// Interactive N-party (e.g. 7-party) Feldman-Desmedt DKG from independent per-party OS entropy
/// (`VALUE-READINESS.md` #4; D-505: zero single-trusted-dealer genesis ceremony).
///
/// Each operator supplies its own Ed25519 signing key and runs a local [`crate::ceremony::Party`]
/// seeded from `/dev/urandom`; every dealer's commitments and encrypted shares are verified by all
/// peers and finalized through [`dkg::conclude`] to produce the joint `(DkgOutput, Vec<(Key, Share)>)`.
///
/// # Errors
///
/// Returns an error if the operator/key sets mismatch, are empty, or if any interactive DKG round
/// fails verification.
pub fn deal_interactive_from_os_rng(
    operators: &[OperatorEntry],
    signers: &[ed25519::PrivateKey],
    domain_seed: &[u8; 32],
) -> Result<(dkg::DkgOutput, Vec<(Key, Share)>), String> {
    if operators.is_empty() || operators.len() != signers.len() {
        return Err("interactive DKG requires one signer per operator".into());
    }
    let keys: Vec<Key> = operators.iter().map(|o| o.public_key).collect();
    for (i, (op, sk)) in operators.iter().zip(signers).enumerate() {
        if key_of(&sk.public_key()) != op.public_key {
            return Err(format!(
                "signer[{i}] public key does not match operator[{i}]"
            ));
        }
    }
    let info = dkg::info(domain_seed, 0, None, &keys, &keys)
        .ok_or_else(|| "failed to construct interactive DKG info".to_string())?;
    let mut parties: Vec<(Key, crate::ceremony::Party)> = Vec::with_capacity(signers.len());
    let mut dealings: Vec<(Key, Vec<(Key, crate::ceremony::Wire)>)> =
        Vec::with_capacity(signers.len());
    for sk in signers {
        let k = key_of(&sk.public_key());
        let party =
            crate::ceremony::Party::join(domain_seed, 0, info.clone(), sk, None, &keys, &keys);
        let out = party.dealings().to_vec();
        parties.push((k, party));
        dealings.push((k, out));
    }
    // Round 1: deliver each dealer's dealings to its recipients and collect acknowledgements.
    let mut acks: Vec<(Key, Key, crate::ceremony::Wire)> = Vec::new();
    for (from, msgs) in dealings {
        for (to, wire) in msgs {
            if let Some((_, party)) = parties.iter_mut().find(|(pk, _)| *pk == to) {
                if let Some(reply) = party.receive(&from, &wire) {
                    acks.push((to, from, reply));
                }
            }
        }
    }
    // Round 2: deliver each player's acknowledgement back to the originating dealer.
    for (from, to, wire) in acks {
        if let Some((_, dealer)) = parties.iter_mut().find(|(pk, _)| *pk == to) {
            let _ = dealer.receive(&from, &wire);
        }
    }
    // Finalize every dealer's signed log and derive the joint DKG output and individual shares.
    let mut logs = std::collections::BTreeMap::new();
    for (pk, party) in &mut parties {
        if let Some(log) = party.log() {
            logs.insert(*pk, log);
        }
    }
    let observed = dkg::conclude(&info, &logs);
    let output = observed
        .output
        .ok_or_else(|| "interactive DKG failed to produce a valid threshold output".to_string())?;
    let mut shares = Vec::with_capacity(parties.len());
    for (pk, party) in parties {
        let (_, share) = party.finish(&logs).ok_or_else(|| {
            "interactive DKG player failed to finalize its threshold share".to_string()
        })?;
        shares.push((pk, share));
    }
    Ok((output, shares))
}

/// Check whether a 32-byte Ed25519 public key / account ID equals one derived from any
/// [`crate::local::Local`] small-integer seed.
///
/// Covers all deterministic seed ranges used by `Local` and test helpers:
/// - `0..2048` (small integers and validators `1000 + i`)
/// - `7000..7064` (project bots `7000 + i`)
/// - `9000..9400` (treasury `9000`, faucet `9001`, fleet `9100 + i`, wallet test keys)
/// - `20_000..20_128` (newcomers `20_000 + i`)
/// - `51_000..52_064` and `60_000..61_000` (mempool test keys, including the `60_999` sentinel)
/// - `77_000..77_064` and `88_000..88_064` (gateway test keys)
/// - `1_000_000..1_000_256` (funded/mining test players `1_000_000 + i`)
/// - `3_000_000..3_000_256` (Local admin keys `3_000_000 + i`)
/// - `5_000_000..5_000_256` (load-test newcomer keys `5_000_000 + i`)
#[must_use]
pub fn match_small_seed(key: &Key) -> Option<u64> {
    static TABLE: std::sync::OnceLock<std::collections::HashMap<Key, u64>> =
        std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut map = std::collections::HashMap::with_capacity(4_700);
        let ranges = [
            0u64..2048,
            7000..7064,
            9000..9400,
            20_000..20_128,
            51_000..51_064,
            52_000..52_064,
            60_000..61_000,
            77_000..77_064,
            88_000..88_064,
            1_000_000..1_000_256,
            3_000_000..3_000_256,
            5_000_000..5_000_256,
        ];
        for range in ranges {
            for seed in range {
                let pubkey = key_of(&ed25519::PrivateKey::from_seed(seed).public_key());
                map.insert(pubkey, seed);
            }
        }
        map
    });
    table.get(key).copied()
}

/// Compute the insecure `Local::deal()` (`StdRng::seed_from_u64(42)`) group key for a set of
/// validator keys, for detection and refusal.
fn local_seed42_group_key(validator_keys: &[Key]) -> Option<Vec<u8>> {
    let set = dkg::set_of(validator_keys)?;
    let rng = StdRng::seed_from_u64(42);
    let (output, _) =
        deal::<MinSig, ed25519::PublicKey, N3f1>(rng, Mode::NonZeroCounter, set).ok()?;
    Some(dkg::group_key(output.public()))
}

/// Inspect a gateway `/describe` JSON document and return every key or term-0 group key that
/// matches a deterministic [`crate::local::Local`] small-integer seed or `StdRng::seed_from_u64(42)`.
///
/// Returns `Ok(())` when every privileged key in `/describe` is non-deterministic, or `Err(hits)`
/// listing every offending role and matched seed.
///
/// # Errors
///
/// Returns a list of human-readable violation strings if any key is malformed or matches a small
/// seed, or if the term-0 group key matches the public seed-42 deal.
pub fn check_describe_json(json: &Json) -> Result<(), Vec<String>> {
    let mut findings = Vec::new();

    let params = json.get("rules").and_then(|r| r.get("params"));
    if let Some(p) = params {
        check_describe_single_key(p.get("treasury"), "rules.params.treasury", &mut findings);
        check_describe_single_key(
            p.get("faucetOperator"),
            "rules.params.faucetOperator",
            &mut findings,
        );
        if let Some(bots) = p.get("bots").and_then(Json::as_arr) {
            for (i, item) in bots.iter().enumerate() {
                check_describe_single_key(
                    Some(item),
                    &format!("rules.params.bots[{i}]"),
                    &mut findings,
                );
            }
        }
        if let Some(fleet) = p.get("fleet").and_then(Json::as_arr) {
            for (i, item) in fleet.iter().enumerate() {
                check_describe_single_key(
                    Some(item),
                    &format!("rules.params.fleet[{i}]"),
                    &mut findings,
                );
            }
        }
    } else {
        findings.push("missing rules.params in /describe JSON".into());
    }

    if let Some(stage) = json.get("stage") {
        if let Some(places) = stage.get("places").and_then(Json::as_arr) {
            for (i, item) in places.iter().enumerate() {
                if !item.is_null() {
                    check_describe_single_key(
                        Some(item),
                        &format!("stage.places[{i}]"),
                        &mut findings,
                    );
                }
            }
        }
        if let Some(terms) = stage.get("terms").and_then(Json::as_arr) {
            for (ti, term) in terms.iter().enumerate() {
                let mut term_keys = Vec::new();
                if let Some(set) = term.get("set").and_then(Json::as_arr) {
                    for (ki, item) in set.iter().enumerate() {
                        if let Some(k) = check_describe_single_key(
                            Some(item),
                            &format!("stage.terms[{ti}].set[{ki}]"),
                            &mut findings,
                        ) {
                            term_keys.push(k);
                        }
                    }
                }
                if ti == 0 && !term_keys.is_empty() {
                    if let Some(group_hex) = term.get("key").and_then(Json::as_str) {
                        if let Some(group_bytes) = parse_hex(group_hex) {
                            if local_seed42_group_key(&term_keys).as_deref()
                                == Some(group_bytes.as_slice())
                            {
                                findings.push(
                                    "stage.terms[0].key matches Local StdRng::seed_from_u64(42) deal"
                                        .into(),
                                );
                            }
                        }
                    }
                }
            }
        }
    } else {
        findings.push("missing stage in /describe JSON".into());
    }

    if findings.is_empty() {
        Ok(())
    } else {
        Err(findings)
    }
}

fn check_describe_single_key(
    value: Option<&Json>,
    label: &str,
    findings: &mut Vec<String>,
) -> Option<Key> {
    let Some(s) = value.and_then(Json::as_str) else {
        findings.push(format!("{label}: missing or non-string key"));
        return None;
    };
    let Some(bytes) = parse_hex(s) else {
        findings.push(format!("{label}: invalid 0x hex"));
        return None;
    };
    let Ok(key) = Key::try_from(bytes.as_slice()) else {
        findings.push(format!("{label}: expected 32-byte key"));
        return None;
    };
    if let Some(seed) = match_small_seed(&key) {
        findings.push(format!("{label} matches insecure Local seed {seed}"));
    }
    Some(key)
}

fn valid_ed25519_public_key(key: &Key) -> bool {
    *key != [0u8; 32] && dec::<ed25519::PublicKey>(key).is_some()
}

fn validate_distinct_public_keys(keys: &[Key], label: &str) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for (i, key) in keys.iter().enumerate() {
        if !valid_ed25519_public_key(key) {
            return Err(format!("{label}[{i}] is not a valid ed25519 public key"));
        }
        if !seen.insert(*key) {
            return Err(format!("{label}[{i}] is duplicated"));
        }
    }
    Ok(())
}

fn validate_disjoint_from_operators(
    keys: &[Key],
    label: &str,
    operators: &[OperatorEntry],
) -> Result<(), String> {
    for (i, key) in keys.iter().enumerate() {
        if let Some((j, _)) = operators
            .iter()
            .enumerate()
            .find(|(_, op)| op.public_key == *key || op.account == *key)
        {
            return Err(format!(
                "mainnet genesis {label}[{i}] overlaps operator[{j}] key material"
            ));
        }
    }
    Ok(())
}

fn validate_mainnet_operator_diversity(operators: &[OperatorEntry]) -> Result<(), String> {
    // `Registry::genesis` checks exactly seven unique operators; a real launch must already
    // satisfy the spread diversity it otherwise could not reach without a live-chain migration.
    let rule = Stage::Spread.rule();
    let hosts: BTreeSet<u32> = operators.iter().map(|op| op.host).collect();
    if hosts.len() < usize::from(rule.min_hosts) {
        return Err(format!(
            "mainnet genesis requires operators on at least {} distinct hosts, got {}",
            rule.min_hosts,
            hosts.len()
        ));
    }
    let worst_host = hosts
        .iter()
        .map(|host| operators.iter().filter(|op| op.host == *host).count())
        .max()
        .unwrap_or(0);
    if worst_host > usize::from(rule.host_cap) {
        return Err(format!(
            "mainnet genesis allows at most {} operators on one host, got {worst_host}",
            rule.host_cap
        ));
    }
    let countries: BTreeSet<[u8; 2]> = operators.iter().map(|op| op.country).collect();
    if countries.len() < usize::from(rule.min_countries) {
        return Err(format!(
            "mainnet genesis requires operators in at least {} distinct countries, got {}",
            rule.min_countries,
            countries.len()
        ));
    }
    Ok(())
}

impl GenesisFile {
    /// Load and validate a genesis file from disk.
    ///
    /// Rejects malformed files, mismatched DKG outputs, and any key derived from [`crate::local::Local`]
    /// small-integer seeds or the public seed-42 deal.
    ///
    /// # Errors
    ///
    /// Returns a descriptive error if reading, parsing, or validation fails.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("failed to read genesis file {}: {e}", path.display()))?;
        let json = Json::parse(&text)
            .map_err(|e| format!("failed to parse genesis file {}: {e}", path.display()))?;
        let gf = Self::from_json(&json)?;
        gf.validate()?;
        Ok(gf)
    }

    /// Save this genesis file as canonical JSON (public data only).
    ///
    /// # Errors
    ///
    /// Returns any I/O error creating parent directories or writing the file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = format!("{}\n", self.to_json().canonical());
        fs::write(path, body)
    }

    /// Validate structural invariants, DKG output decoding, and absence of small-seed keys.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 && self.version != GENESIS_FILE_VERSION {
            return Err(format!(
                "unsupported genesis file version {} (expected 1 or {GENESIS_FILE_VERSION})",
                self.version
            ));
        }
        if self.name.is_empty() {
            return Err("genesis name must not be empty".into());
        }
        if !self.staged_devnet {
            if self.bootstrap_epochs > 0 {
                return Err("mainnet genesis forbids bootstrapEpochs > 0".into());
            }
            if self.tuning.is_some() {
                return Err("mainnet genesis forbids tuning overrides".into());
            }
            if self.faucet_opens_at.is_some() {
                return Err("mainnet genesis forbids faucetOpensAt override".into());
            }
            if self.owner_wait.is_some() {
                return Err("mainnet genesis forbids ownerWait override".into());
            }
            if self.operators.len() != 7 {
                return Err(format!(
                    "mainnet genesis requires exactly 7 operators, got {}",
                    self.operators.len()
                ));
            }
            if self.admin_keys.is_empty() {
                return Err("mainnet genesis requires explicit non-empty adminKeys".into());
            }
            if self.guardian_keys.is_empty() {
                return Err("mainnet genesis requires explicit non-empty guardianKeys".into());
            }
        }
        if self.operators.is_empty() {
            return Err("genesis must declare at least one operator".into());
        }
        let mut seen_ops = BTreeSet::new();
        for (i, op) in self.operators.iter().enumerate() {
            if !valid_ed25519_public_key(&op.public_key) {
                return Err(format!(
                    "operator[{i}] publicKey is not a valid ed25519 key"
                ));
            }
            if !seen_ops.insert(op.public_key) {
                return Err(format!("operator[{i}] publicKey is duplicated"));
            }
        }
        validate_distinct_public_keys(&self.admin_keys, "adminKeys")?;
        validate_distinct_public_keys(&self.guardian_keys, "guardianKeys")?;
        if !self.staged_devnet {
            validate_disjoint_from_operators(&self.admin_keys, "adminKeys", &self.operators)?;
            validate_disjoint_from_operators(&self.guardian_keys, "guardianKeys", &self.operators)?;
            validate_mainnet_operator_diversity(&self.operators)?;
        }
        self.wallet.check()?;
        let output = dkg::decode_output(&self.output)
            .ok_or_else(|| "genesis output does not decode as a DkgOutput".to_string())?;
        let op_keys: Vec<Key> = self.operators.iter().map(|o| o.public_key).collect();
        let expected_set = dkg::set_of(&op_keys)
            .ok_or_else(|| "operator public keys do not form a valid validator set".to_string())?;
        if output.players() != &expected_set {
            return Err("genesis DKG output players do not match declared operators".into());
        }
        self.verify_no_small_seed_keys(&output)?;
        if let Some(cfg) = &self.loss_claim {
            let params = self.params();
            if cfg.claimed_total != 0
                || cfg.merkle_root == [0u8; 32]
                || cfg.expires_height == 0
                || cfg.pool_cap == 0
                || cfg.pool_cap > params.loss_claim_mine
                || cfg.ve_lock_bps > 10_000
            {
                return Err("invalid genesis lossClaim configuration".into());
            }
            mine_kernel::validate_loss_claim_config(&params, cfg)
                .map_err(|e| format!("invalid genesis lossClaim configuration: {e:?}"))?;
        }
        if !self.markets.is_empty() {
            let _ = MarketLaunch::from_lines(&self.markets)?;
        }
        if !self.staged_devnet {
            self.custody
                .verify_d489_mainnet(self.project_keys.treasury)
                .map_err(|e| format!("mainnet genesis violates D-489 custody requirements: {e}"))?;
        }
        Ok(())
    }

    /// Refuse any key derived from [`crate::local::Local`] small-integer seeds and refuse any
    /// term-0 DKG output matching `StdRng::seed_from_u64(42)`.
    fn verify_no_small_seed_keys(&self, output: &dkg::DkgOutput) -> Result<(), String> {
        if let Some(seed) = match_small_seed(&self.project_keys.treasury.0) {
            return Err(format!(
                "refusing genesis: treasury key matches insecure Local seed {seed}"
            ));
        }
        if let Some(seed) = match_small_seed(&self.project_keys.faucet_operator.0) {
            return Err(format!(
                "refusing genesis: faucetOperator key matches insecure Local seed {seed}"
            ));
        }
        for (i, bot) in self.project_keys.bots.iter().enumerate() {
            if let Some(seed) = match_small_seed(&bot.0) {
                return Err(format!(
                    "refusing genesis: bot[{i}] key matches insecure Local seed {seed}"
                ));
            }
        }
        for (i, fleet) in self.project_keys.fleet.iter().enumerate() {
            if let Some(seed) = match_small_seed(&fleet.0) {
                return Err(format!(
                    "refusing genesis: fleet[{i}] key matches insecure Local seed {seed}"
                ));
            }
        }
        for (label, keys) in [
            ("adminKeys", &self.admin_keys),
            ("guardianKeys", &self.guardian_keys),
        ] {
            for (i, key) in keys.iter().enumerate() {
                if let Some(seed) = match_small_seed(key) {
                    return Err(format!(
                        "refusing genesis: {label}[{i}] matches insecure Local seed {seed}"
                    ));
                }
            }
        }
        for (vault, cfg) in [
            ("investors", &self.custody.investors),
            ("team", &self.custody.team),
            ("treasury", &self.custody.treasury),
        ] {
            if let Some(cfg) = cfg {
                for (i, key) in cfg.main.signers.iter().enumerate() {
                    if let Some(seed) = match_small_seed(&key.0) {
                        return Err(format!(
                            "refusing genesis: custody.{vault}.main.signers[{i}] matches insecure Local seed {seed}"
                        ));
                    }
                }
                if let Some(guardians) = &cfg.policy.guardians {
                    for (i, key) in guardians.signers.iter().enumerate() {
                        if let Some(seed) = match_small_seed(&key.0) {
                            return Err(format!(
                                "refusing genesis: custody.{vault}.guardians.signers[{i}] matches insecure Local seed {seed}"
                            ));
                        }
                    }
                }
            }
        }
        let mut op_keys = Vec::with_capacity(self.operators.len());
        for (i, op) in self.operators.iter().enumerate() {
            if let Some(seed) = match_small_seed(&op.public_key) {
                return Err(format!(
                    "refusing genesis: operator[{i}] publicKey matches insecure Local seed {seed}"
                ));
            }
            if let Some(seed) = match_small_seed(&op.account) {
                return Err(format!(
                    "refusing genesis: operator[{i}] account matches insecure Local seed {seed}"
                ));
            }
            op_keys.push(op.public_key);
        }
        if local_seed42_group_key(&op_keys).as_deref()
            == Some(dkg::group_key(output.public()).as_slice())
        {
            return Err(
                "refusing genesis: term-0 DKG output matches insecure Local seed 42 deal".into(),
            );
        }
        Ok(())
    }

    /// The validators' identity public keys as an ordered `Set`.
    ///
    /// # Errors
    ///
    /// Returns an error if operator keys are invalid or duplicated.
    pub fn validator_set(&self) -> Result<Set<ed25519::PublicKey>, String> {
        self.operators
            .iter()
            .map(|o| {
                dec::<ed25519::PublicKey>(&o.public_key)
                    .ok_or_else(|| "invalid operator public key".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .try_collect()
            .map_err(|_| "duplicate operator public keys".to_string())
    }

    /// All validators' TCP gateway addresses in operator order.
    #[must_use]
    pub fn gateways(&self) -> Vec<SocketAddr> {
        self.operators.iter().map(|o| o.gateway).collect()
    }

    /// Operator entry for validator `index`.
    ///
    /// # Errors
    ///
    /// Returns an error if `index >= self.operators.len()`.
    pub fn operator(&self, index: usize) -> Result<&OperatorEntry, String> {
        self.operators.get(index).ok_or_else(|| {
            format!(
                "validator index {index} out of range for {} operators",
                self.operators.len()
            )
        })
    }

    /// Build the kernel [`Params`] from this genesis file.
    #[must_use]
    pub fn params(&self) -> Params {
        let mut p = if self.staged_devnet {
            let mut p = Params::settled(self.project_keys.clone(), 0);
            p.genesis_ms = self.start_ms.saturating_sub(5 * p.epoch_ms);
            p.faucet_opens_at = 100 * MINE;
            p.tables_open_at = 50 * MINE;
            p.forward = mine_kernel::ForwardParams::staged();
            p.forward.open_ms = self.start_ms;
            p
        } else {
            let mut p = Params::settled(self.project_keys.clone(), self.start_ms);
            p.forward.open_ms = self.start_ms;
            p
        };
        p.admin_keys = self.admin_keys.clone();
        if let Some(t) = self.tuning {
            p.forward.day_ms = t.fwd_day_ms.unwrap_or(p.forward.day_ms);
            p.forward.life_days = t.fwd_life_days.unwrap_or(p.forward.life_days);
            p.forward.bank_blocks = t.fwd_bank_blocks.unwrap_or(p.forward.bank_blocks);
            p.epoch_ms = t.hour_ms.unwrap_or(p.epoch_ms);
            if self.staged_devnet {
                p.genesis_ms = self.start_ms.saturating_sub(5 * p.epoch_ms);
            }
            p.minutes = t.minutes.unwrap_or(p.minutes);
            if let Some(n) = t.house_mine {
                let a = u128::from(n) * MINE;
                p.house.allocation = a;
                p.house.tier2_from = a / 3 + MINE;
                p.house.tier3_from = a;
                p.house.floor = a / 20;
                p.house.k_min = a * 7 / 400;
            }
        }
        if let Some(wait) = self.owner_wait {
            p.owner_wait_blocks = wait;
        }
        if let Some(at) = self.faucet_opens_at {
            p.faucet_opens_at = at;
        }
        p
    }

    /// Build the table layer's [`Rules`] from this genesis file.
    #[must_use]
    pub fn table_rules(&self) -> Rules {
        let mut rules = Rules::settled(MINE);
        rules.house_floor = self.house_min;
        if let Some(window) = self.window_ms {
            rules.window_ms = window;
        }
        if self.tick_ms > 0 {
            for tier in rules.tiers.iter_mut().skip(1) {
                tier.tick_ms = self.tick_ms;
            }
        }
        rules
    }

    /// Convert this genesis file into an executable [`Genesis`].
    ///
    /// # Errors
    ///
    /// Returns an error if validation fails.
    pub fn to_genesis(&self) -> Result<Genesis, String> {
        self.validate()?;
        let params = self.params();
        let mut bootstrap = Vec::new();
        if self.bootstrap_epochs > 0 && !params.keys.fleet.is_empty() {
            let mut miners: Vec<AccountId> = params.keys.fleet.clone();
            miners.sort();
            miners.dedup();
            let every = u64::MAX >> (64 - params.minutes.clamp(1, 64));
            let shares: Vec<MinerShare> = miners
                .iter()
                .map(|a| MinerShare {
                    account: *a,
                    minutes: every,
                })
                .collect();
            for epoch in 0..u64::from(self.bootstrap_epochs) {
                bootstrap.push(Item::Mining(MiningClose {
                    epoch,
                    shares: shares.clone(),
                }));
            }
        }
        let operators = self
            .operators
            .iter()
            .map(|op| {
                let info = OperatorInfo {
                    account: op.account,
                    host: op.host,
                    country: op.country,
                    gateway: op.gateway.to_string(),
                };
                (op.public_key, info)
            })
            .collect();
        let mut node = NodeRules::settled();
        node.delay_steps = self.delay_steps;
        node.ceremony_blocks = self.ceremony_blocks;
        node.takeover_blocks = self.takeover_blocks;
        if let Some(t) = self.tuning {
            node.piece_squarings = t.piece.unwrap_or(node.piece_squarings);
            node.beacon_squarings = t.beacon.unwrap_or(node.beacon_squarings);
            node.claim_grace_ms = t.grace_ms.unwrap_or(node.claim_grace_ms);
            node.proving_ms = t.proving_ms.unwrap_or(node.proving_ms);
            node.claims_per_block = t.claims_per_block.unwrap_or(node.claims_per_block);
            node.claims_per_minute = t.claims_per_minute.unwrap_or(node.claims_per_minute);
            node.answers_per_block = t.answers_per_block.unwrap_or(node.answers_per_block);
        }
        if let Some(launch) = MarketLaunch::from_lines(&self.markets)? {
            launch.append_to(&mut bootstrap);
        }
        Ok(Genesis {
            name: self.name.clone(),
            params,
            custody: self.custody.clone(),
            loss_claim: self.loss_claim,
            guardian_keys: self.guardian_keys.clone(),
            staged_devnet: self.staged_devnet,
            fork_lineage: self.fork_lineage,
            table_rules: self.table_rules(),
            node,
            wallet: self.wallet.clone(),
            operators,
            output: self.output.clone(),
            bootstrap,
            bootstrap_ms: self.start_ms,
        })
    }

    /// Build the initial [`Chain`] state before block 1.
    ///
    /// # Errors
    ///
    /// Returns an error if validation or [`Genesis::build`] fails.
    pub fn chain(&self) -> Result<Chain, String> {
        self.to_genesis()?.build()
    }

    /// Serialize this genesis file to canonical JSON (public fields only).
    #[must_use]
    pub fn to_json(&self) -> Json {
        let wallet = Json::obj([
            (
                "rpIds",
                Json::Arr(self.wallet.rp_ids.iter().cloned().map(Json::from).collect()),
            ),
            (
                "origins",
                Json::Arr(
                    self.wallet
                        .origins
                        .iter()
                        .map(|(rp, origin)| {
                            Json::obj([
                                ("rpIndex", Json::Int(i64::from(*rp))),
                                ("origin", Json::from(origin.as_str())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("uvRequired", Json::Bool(self.wallet.uv_required)),
        ]);
        let project_keys = Json::obj([
            ("treasury", Json::from(hex(&self.project_keys.treasury.0))),
            (
                "faucetOperator",
                Json::from(hex(&self.project_keys.faucet_operator.0)),
            ),
            (
                "bots",
                Json::Arr(
                    self.project_keys
                        .bots
                        .iter()
                        .map(|a| Json::from(hex(&a.0)))
                        .collect(),
                ),
            ),
            (
                "fleet",
                Json::Arr(
                    self.project_keys
                        .fleet
                        .iter()
                        .map(|a| Json::from(hex(&a.0)))
                        .collect(),
                ),
            ),
        ]);
        let tuning = match self.tuning {
            Some(t) => tuning_to_json(t),
            None => Json::Null,
        };
        let custody_json = Json::obj([
            (
                "investors",
                self.custody
                    .investors
                    .as_ref()
                    .map(|c| Json::from(hex(&c.bytes())))
                    .unwrap_or(Json::Null),
            ),
            (
                "team",
                self.custody
                    .team
                    .as_ref()
                    .map(|c| Json::from(hex(&c.bytes())))
                    .unwrap_or(Json::Null),
            ),
            (
                "treasury",
                self.custody
                    .treasury
                    .as_ref()
                    .map(|c| Json::from(hex(&c.bytes())))
                    .unwrap_or(Json::Null),
            ),
        ]);
        let chain_id_json = self
            .to_genesis()
            .ok()
            .map(|g| Json::from(hex(&g.chain_id())))
            .unwrap_or(Json::Null);
        let mut root = Json::obj([
            ("version", Json::Int(i64::from(self.version))),
            ("name", Json::from(self.name.as_str())),
            ("chainId", chain_id_json),
            ("forkEpoch", Json::Int(self.fork_lineage.fork_epoch as i64)),
            (
                "forkHeight",
                Json::Int(self.fork_lineage.fork_height as i64),
            ),
            (
                "parentChainId",
                Json::from(hex(&self.fork_lineage.parent_chain_id)),
            ),
            (
                "genesisSnapshotRoot",
                Json::from(hex(&self.fork_lineage.genesis_snapshot_root)),
            ),
            ("startMs", Json::from(self.start_ms.to_string())),
            ("tickMs", Json::Int(self.tick_ms)),
            ("delaySteps", Json::Int(i64::from(self.delay_steps))),
            (
                "ceremonyBlocks",
                Json::from(self.ceremony_blocks.to_string()),
            ),
            (
                "takeoverBlocks",
                Json::from(self.takeover_blocks.to_string()),
            ),
            ("houseMin", Json::Bool(self.house_min)),
            (
                "windowMs",
                self.window_ms.map(Json::Int).unwrap_or(Json::Null),
            ),
            (
                "ownerWait",
                self.owner_wait
                    .map(|w| Json::from(w.to_string()))
                    .unwrap_or(Json::Null),
            ),
            ("tuning", tuning),
            ("wallet", wallet),
            ("stagedDevnet", Json::Bool(self.staged_devnet)),
            (
                "bootstrapEpochs",
                Json::Int(i64::from(self.bootstrap_epochs)),
            ),
            (
                "faucetOpensAt",
                self.faucet_opens_at
                    .map(|a| Json::from(a.to_string()))
                    .unwrap_or(Json::Null),
            ),
            ("projectKeys", project_keys),
            ("custody", custody_json),
            (
                "lossClaim",
                self.loss_claim
                    .as_ref()
                    .map(loss_claim_to_json)
                    .unwrap_or(Json::Null),
            ),
            (
                "guardianKeys",
                Json::Arr(
                    self.guardian_keys
                        .iter()
                        .map(|k| Json::from(hex(k)))
                        .collect(),
                ),
            ),
            (
                "markets",
                Json::Arr(
                    self.markets
                        .iter()
                        .map(|line| Json::from(line.as_str()))
                        .collect(),
                ),
            ),
            (
                "operators",
                Json::Arr(self.operators.iter().map(OperatorEntry::to_json).collect()),
            ),
            ("output", Json::from(hex(&self.output))),
        ]);
        if !self.admin_keys.is_empty() {
            if let Json::Obj(map) = &mut root {
                map.insert(
                    "adminKeys".to_string(),
                    Json::Arr(self.admin_keys.iter().map(|k| Json::from(hex(k))).collect()),
                );
            }
        }
        root
    }

    /// Parse a genesis file from JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if any field is missing or has the wrong type.
    pub fn from_json(json: &Json) -> Result<Self, String> {
        let version: u32 = json_u64(json, "version")?
            .try_into()
            .map_err(|_| "version overflows u32".to_string())?;
        let name = json_str(json, "name")?.to_string();
        let start_ms = json_u64(json, "startMs")?;
        let tick_ms = json_i64(json, "tickMs")?;
        let delay_steps: u32 = json_u64(json, "delaySteps")?
            .try_into()
            .map_err(|_| "delaySteps overflows u32".to_string())?;
        let ceremony_blocks = json_u64(json, "ceremonyBlocks")?;
        let takeover_blocks = json_u64(json, "takeoverBlocks")?;
        let house_min = json
            .get("houseMin")
            .and_then(Json::as_bool)
            .ok_or_else(|| "missing boolean field houseMin".to_string())?;
        let window_ms = match json.get("windowMs") {
            None | Some(Json::Null) => None,
            Some(Json::Int(v)) => Some(*v),
            Some(_) => return Err("windowMs must be an integer or null".into()),
        };
        let owner_wait = match json.get("ownerWait") {
            None | Some(Json::Null) => None,
            Some(v) => Some(parse_u64_json(v, "ownerWait")?),
        };
        let tuning = match json.get("tuning") {
            None | Some(Json::Null) => None,
            Some(v) => Some(tuning_from_json(v)?),
        };
        let wallet = match json.get("wallet") {
            None | Some(Json::Null) => WalletRules::settled(),
            Some(v) => wallet_from_json(v)?,
        };
        let staged_devnet = json
            .get("stagedDevnet")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let bootstrap_epochs: u32 = match json.get("bootstrapEpochs") {
            None | Some(Json::Null) => 0,
            Some(v) => parse_u64_json(v, "bootstrapEpochs")?
                .try_into()
                .map_err(|_| "bootstrapEpochs overflows u32".to_string())?,
        };
        let faucet_opens_at = match json.get("faucetOpensAt") {
            None | Some(Json::Null) => None,
            Some(Json::Str(v)) => Some(
                v.parse::<u128>()
                    .map_err(|_| "faucetOpensAt is not a valid amount".to_string())?,
            ),
            Some(Json::Int(v)) if *v >= 0 => Some(*v as u128),
            Some(_) => return Err("faucetOpensAt must be a decimal string or null".into()),
        };
        let pk_obj = json
            .get("projectKeys")
            .ok_or_else(|| "missing projectKeys object".to_string())?;
        let treasury = AccountId(json_key(pk_obj, "treasury")?);
        let faucet_operator = AccountId(json_key(pk_obj, "faucetOperator")?);
        let bots = json_key_vec(pk_obj, "bots")?
            .into_iter()
            .map(AccountId)
            .collect();
        let fleet = json_key_vec(pk_obj, "fleet")?
            .into_iter()
            .map(AccountId)
            .collect();
        let project_keys = ProjectKeys {
            treasury,
            faucet_operator,
            bots,
            fleet,
        };
        let ops_arr = json
            .get("operators")
            .and_then(Json::as_arr)
            .ok_or_else(|| "missing operators array".to_string())?;
        let operators = ops_arr
            .iter()
            .map(OperatorEntry::from_json)
            .collect::<Result<Vec<_>, _>>()?;
        let output_hex = json_str(json, "output")?;
        let output =
            parse_hex(output_hex).ok_or_else(|| "output must be 0x-prefixed hex".to_string())?;
        let custody = match json.get("custody") {
            None | Some(Json::Null) => GenesisCustody::default(),
            Some(cobj) => custody_from_json(cobj)?,
        };
        let loss_claim = match json.get("lossClaim") {
            None | Some(Json::Null) => None,
            Some(v) => Some(loss_claim_from_json(v)?),
        };
        let admin_keys = match json.get("adminKeys") {
            None | Some(Json::Null) => Vec::new(),
            Some(_) => json_key_vec(json, "adminKeys")?,
        };
        let guardian_keys = match json.get("guardianKeys") {
            None | Some(Json::Null) => Vec::new(),
            Some(_) => json_key_vec(json, "guardianKeys")?,
        };
        let markets = match json.get("markets") {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Arr(arr)) => arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("markets[{i}] must be a string"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("markets must be an array of strings or null".into()),
        };
        let fork_epoch = match json.get("forkEpoch").or_else(|| json.get("fork_epoch")) {
            None | Some(Json::Null) => 0,
            Some(v) => u32::try_from(parse_u64_json(v, "forkEpoch")?)
                .map_err(|_| "forkEpoch overflows u32".to_string())?,
        };
        let fork_height = match json.get("forkHeight").or_else(|| json.get("fork_height")) {
            None | Some(Json::Null) => 0,
            Some(v) => parse_u64_json(v, "forkHeight")?,
        };
        let parent_chain_id = match json
            .get("parentChainId")
            .or_else(|| json.get("parent_chain_id"))
        {
            None | Some(Json::Null) => [0u8; 32],
            Some(v) => parse_key_json(v, "parentChainId")?,
        };
        let genesis_snapshot_root = match json
            .get("genesisSnapshotRoot")
            .or_else(|| json.get("genesis_snapshot_root"))
        {
            None | Some(Json::Null) => [0u8; 32],
            Some(v) => parse_key_json(v, "genesisSnapshotRoot")?,
        };
        let fork_lineage = ForkLineage {
            parent_chain_id,
            fork_epoch,
            fork_height,
            genesis_snapshot_root,
        };
        Ok(Self {
            version,
            name,
            start_ms,
            tick_ms,
            delay_steps,
            ceremony_blocks,
            takeover_blocks,
            house_min,
            window_ms,
            owner_wait,
            tuning,
            wallet,
            staged_devnet,
            bootstrap_epochs,
            faucet_opens_at,
            project_keys,
            custody,
            loss_claim,
            admin_keys,
            guardian_keys,
            markets,
            fork_lineage,
            operators,
            output,
        })
    }
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn enforce_secret_file_mode(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} has overly broad permissions ({mode:04o}); chmod 0600 it",
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

fn write_secret_file(path: &Path, bytes: &[u8], mode: WriteMode) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
            }
        }
    }
    let mut opts = fs::OpenOptions::new();
    opts.write(true);
    match mode {
        WriteMode::CreateNew => {
            opts.create_new(true);
        }
        WriteMode::Overwrite => {
            opts.create(true).truncate(true);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()
}

fn read_hex_or_raw(path: &Path) -> io::Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    if let Ok(text) = std::str::from_utf8(&bytes) {
        let trimmed = text.trim();
        if let Some(decoded) = parse_hex(trimmed) {
            return Ok(decoded);
        }
        if !trimmed.is_empty()
            && trimmed.len() % 2 == 0
            && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let prefixed = format!("0x{trimmed}");
            if let Some(decoded) = parse_hex(&prefixed) {
                return Ok(decoded);
            }
        }
    }
    Ok(bytes)
}

fn json_str<'a>(obj: &'a Json, field: &str) -> Result<&'a str, String> {
    obj.get(field)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("missing string field {field}"))
}

fn json_i64(obj: &Json, field: &str) -> Result<i64, String> {
    obj.get(field)
        .and_then(Json::as_int)
        .ok_or_else(|| format!("missing integer field {field}"))
}

fn json_u64(obj: &Json, field: &str) -> Result<u64, String> {
    let v = obj
        .get(field)
        .ok_or_else(|| format!("missing integer field {field}"))?;
    parse_u64_json(v, field)
}

fn parse_u64_json(v: &Json, field: &str) -> Result<u64, String> {
    match v {
        Json::Int(n) if *n >= 0 => Ok(*n as u64),
        Json::Str(s) => s
            .parse::<u64>()
            .map_err(|_| format!("{field} is not a valid u64")),
        _ => Err(format!(
            "{field} must be a non-negative integer or numeric string"
        )),
    }
}

fn json_key(obj: &Json, field: &str) -> Result<Key, String> {
    let v = obj
        .get(field)
        .ok_or_else(|| format!("missing key field {field}"))?;
    parse_key_json(v, field)
}

fn parse_key_json(v: &Json, field: &str) -> Result<Key, String> {
    let s = v
        .as_str()
        .ok_or_else(|| format!("{field} must be a 0x hex string"))?;
    let bytes = parse_hex(s).ok_or_else(|| format!("{field} is not valid 0x hex"))?;
    Key::try_from(bytes.as_slice()).map_err(|_| format!("{field} must be 32 bytes"))
}

fn json_key_vec(obj: &Json, field: &str) -> Result<Vec<Key>, String> {
    let arr = obj
        .get(field)
        .and_then(Json::as_arr)
        .ok_or_else(|| format!("missing array field {field}"))?;
    arr.iter()
        .enumerate()
        .map(|(i, v)| parse_key_json(v, &format!("{field}[{i}]")))
        .collect()
}

fn wallet_from_json(json: &Json) -> Result<WalletRules, String> {
    let rp_ids = json
        .get("rpIds")
        .and_then(Json::as_arr)
        .ok_or_else(|| "wallet.rpIds must be an array".to_string())?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| "wallet.rpIds entries must be strings".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let origins = json
        .get("origins")
        .and_then(Json::as_arr)
        .ok_or_else(|| "wallet.origins must be an array".to_string())?
        .iter()
        .map(|v| {
            let idx: u8 = json_u64(v, "rpIndex")?
                .try_into()
                .map_err(|_| "wallet.origins rpIndex overflows u8".to_string())?;
            let origin = json_str(v, "origin")?.to_string();
            Ok((idx, origin))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let uv_required = json
        .get("uvRequired")
        .and_then(Json::as_bool)
        .unwrap_or(true);
    let rules = WalletRules {
        rp_ids,
        origins,
        uv_required,
    };
    rules.check()?;
    Ok(rules)
}

fn tuning_to_json(t: Tuning) -> Json {
    let opt_u64 = |v: Option<u64>| v.map(|x| Json::from(x.to_string())).unwrap_or(Json::Null);
    let opt_u32 = |v: Option<u32>| v.map(|x| Json::Int(i64::from(x))).unwrap_or(Json::Null);
    Json::obj([
        ("hourMs", opt_u64(t.hour_ms)),
        ("minutes", opt_u32(t.minutes)),
        ("piece", opt_u64(t.piece)),
        ("beacon", opt_u64(t.beacon)),
        ("graceMs", opt_u64(t.grace_ms)),
        ("provingMs", opt_u64(t.proving_ms)),
        ("claimsPerBlock", opt_u32(t.claims_per_block)),
        ("claimsPerMinute", opt_u32(t.claims_per_minute)),
        ("answersPerBlock", opt_u32(t.answers_per_block)),
        ("fwdDayMs", opt_u64(t.fwd_day_ms)),
        ("fwdLifeDays", opt_u64(t.fwd_life_days)),
        ("fwdBankBlocks", opt_u64(t.fwd_bank_blocks)),
        ("houseMine", opt_u64(t.house_mine)),
    ])
}

fn tuning_from_json(json: &Json) -> Result<Tuning, String> {
    let opt_u64 = |field: &str| -> Result<Option<u64>, String> {
        match json.get(field) {
            None | Some(Json::Null) => Ok(None),
            Some(v) => Ok(Some(parse_u64_json(v, field)?)),
        }
    };
    let opt_u32 = |field: &str| -> Result<Option<u32>, String> {
        match opt_u64(field)? {
            None => Ok(None),
            Some(v) => v
                .try_into()
                .map(Some)
                .map_err(|_| format!("{field} overflows u32")),
        }
    };
    Ok(Tuning {
        hour_ms: opt_u64("hourMs")?,
        minutes: opt_u32("minutes")?,
        piece: opt_u64("piece")?,
        beacon: opt_u64("beacon")?,
        grace_ms: opt_u64("graceMs")?,
        proving_ms: opt_u64("provingMs")?,
        claims_per_block: opt_u32("claimsPerBlock")?,
        claims_per_minute: opt_u32("claimsPerMinute")?,
        answers_per_block: opt_u32("answersPerBlock")?,
        fwd_day_ms: opt_u64("fwdDayMs")?,
        fwd_life_days: opt_u64("fwdLifeDays")?,
        fwd_bank_blocks: opt_u64("fwdBankBlocks")?,
        house_mine: opt_u64("houseMine")?,
    })
}

fn parse_u128_json(v: &Json, field: &str) -> Result<u128, String> {
    match v {
        Json::Int(n) if *n >= 0 => Ok(*n as u128),
        Json::Str(s) => s
            .parse::<u128>()
            .map_err(|_| format!("{field} is not a valid u128")),
        _ => Err(format!(
            "{field} must be a non-negative integer or numeric string"
        )),
    }
}

fn parse_u16_opt(json: &Json, field: &str) -> Result<u16, String> {
    match json.get(field) {
        None | Some(Json::Null) => Ok(0),
        Some(v) => parse_u64_json(v, field)?
            .try_into()
            .map_err(|_| format!("{field} overflows u16")),
    }
}

/// Encode a [`LossClaimConfig`] as canonical JSON for `genesis.json`.
#[must_use]
pub fn loss_claim_to_json(c: &LossClaimConfig) -> Json {
    Json::obj([
        ("merkleRoot", Json::from(hex(&c.merkle_root))),
        ("poolCap", Json::from(c.pool_cap.to_string())),
        ("claimedTotal", Json::from(c.claimed_total.to_string())),
        ("expiresHeight", Json::from(c.expires_height.to_string())),
        (
            "snapshotCutoffMs",
            Json::from(c.snapshot_cutoff_ms.to_string()),
        ),
        ("maxRateBps", Json::Int(i64::from(c.max_rate_bps))),
        ("maxVlr", Json::Int(i64::from(c.max_vlr))),
        ("veLockBps", Json::Int(i64::from(c.ve_lock_bps))),
    ])
}

/// Parse a [`LossClaimConfig`] from a `genesis.json` / CLI JSON object.
///
/// # Errors
///
/// Returns an error if any required field is missing or malformed.
pub fn loss_claim_from_json(json: &Json) -> Result<LossClaimConfig, String> {
    let merkle_root = json_key(json, "merkleRoot")?;
    let pool_cap_val = json
        .get("poolCap")
        .ok_or_else(|| "missing lossClaim.poolCap".to_string())?;
    let pool_cap = parse_u128_json(pool_cap_val, "lossClaim.poolCap")?;
    let claimed_total = match json.get("claimedTotal") {
        None | Some(Json::Null) => 0,
        Some(v) => parse_u128_json(v, "lossClaim.claimedTotal")?,
    };
    let expires_height = json_u64(json, "expiresHeight")?;
    let snapshot_cutoff_ms = match json.get("snapshotCutoffMs") {
        None | Some(Json::Null) => 0,
        Some(v) => parse_u64_json(v, "lossClaim.snapshotCutoffMs")?,
    };
    let max_rate_bps = parse_u16_opt(json, "maxRateBps")?;
    let max_vlr = parse_u16_opt(json, "maxVlr")?;
    let ve_lock_bps = parse_u16_opt(json, "veLockBps")?;
    Ok(LossClaimConfig {
        merkle_root,
        pool_cap,
        claimed_total,
        expires_height,
        snapshot_cutoff_ms,
        max_rate_bps,
        max_vlr,
        ve_lock_bps,
    })
}

fn parse_quorum_json(json: &Json, label: &str) -> Result<Quorum, String> {
    let threshold: u8 = json_u64(json, "threshold")?
        .try_into()
        .map_err(|_| format!("{label}.threshold overflows u8"))?;
    let signers = json_key_vec(json, "signers")?
        .into_iter()
        .map(AccountId)
        .collect();
    Ok(Quorum { signers, threshold })
}

fn parse_vault_config_json(v: &Json, field: &str, treasury: bool) -> Result<Config, String> {
    if let Some(s) = v.as_str() {
        let bytes =
            parse_hex(s).ok_or_else(|| format!("custody.{field} must be 0x-prefixed hex"))?;
        return custody_codec::read_config(&bytes)
            .ok_or_else(|| format!("custody.{field} is not a valid custody config"));
    }
    let main_val = v
        .get("main")
        .ok_or_else(|| format!("custody.{field}.main missing"))?;
    let main = parse_quorum_json(main_val, &format!("custody.{field}.main"))?;
    let guardians = match v.get("guardians") {
        None | Some(Json::Null) => None,
        Some(gval) => Some(parse_quorum_json(
            gval,
            &format!("custody.{field}.guardians"),
        )?),
    };
    let salt = match v.get("salt") {
        None | Some(Json::Null) => [0u8; 32],
        Some(sv) => parse_key_json(sv, &format!("custody.{field}.salt"))?,
    };
    let destinations = match v.get("destinations") {
        None | Some(Json::Null) => Vec::new(),
        Some(_) => json_key_vec(v, "destinations")?
            .into_iter()
            .map(AccountId)
            .collect(),
    };
    let timelock = match v.get("timelock") {
        None | Some(Json::Null) => Some((D489_TIMELOCK_THRESHOLD, ROTATE_DELAY_MS)),
        Some(tv) => {
            let above = tv
                .get("above")
                .map(|x| parse_u128_json(x, &format!("custody.{field}.timelock.above")))
                .transpose()?
                .unwrap_or(D489_TIMELOCK_THRESHOLD);
            let delay_ms = tv
                .get("delayMs")
                .map(|x| parse_u64_json(x, &format!("custody.{field}.timelock.delayMs")))
                .transpose()?
                .unwrap_or(ROTATE_DELAY_MS);
            Some((above, delay_ms))
        }
    };
    let day_limit_bps = match v.get("dayLimitBps") {
        None | Some(Json::Null) => treasury.then_some(D489_TREASURY_DAY_LIMIT_BPS),
        Some(dv) => Some(
            parse_u64_json(dv, &format!("custody.{field}.dayLimitBps"))?
                .try_into()
                .map_err(|_| format!("custody.{field}.dayLimitBps overflows u16"))?,
        ),
    };
    Ok(Config {
        main,
        policy: Policy {
            timelock,
            epoch_limit: None,
            day_limit_bps,
            destinations,
            guardians,
        },
        salt,
    })
}

/// Parse a [`GenesisCustody`] bundle from either `{"custody": ...}` or direct `{investors, team, treasury}` JSON.
///
/// # Errors
///
/// Returns an error if any present vault entry is malformed.
pub fn custody_from_json(json: &Json) -> Result<GenesisCustody, String> {
    let root = match json.get("custody") {
        Some(c) if !c.is_null() => c,
        _ => json,
    };
    let parse_one = |field: &str, treasury: bool| -> Result<Option<Config>, String> {
        match root.get(field) {
            None | Some(Json::Null) => Ok(None),
            Some(v) => Ok(Some(parse_vault_config_json(v, field, treasury)?)),
        }
    };
    Ok(GenesisCustody {
        investors: parse_one("investors", false)?,
        team: parse_one("team", false)?,
        treasury: parse_one("treasury", true)?,
    })
}
