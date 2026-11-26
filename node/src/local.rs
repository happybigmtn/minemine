//! A local network's keys and genesis, all derived from small numbers so that every process
//! builds the same ones. None of this is for a real chain: its first key is dealt by one dealer
//! from a public seed, where a real chain's first key comes from a ceremony among the seven,
//! and its accounts are funded by a bootstrap that stands in for mining.
use crate::{
    describe::NodeRules,
    dkg,
    exec::{markets::MarketLaunch, Chain, Genesis},
    types::{key_of, Key},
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
use mine_kernel::{
    AccountId, Asset, Item, MinerShare, MiningClose, Params, ProjectKeys, TxBody, MINE,
};
use mine_registry::OperatorInfo;
use mine_table::Rules;
use rand::{rngs::StdRng, SeedableRng};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// The settings every process of one local network is started with.
#[derive(Clone, Debug)]
pub struct Local {
    /// How many validators: one to seven.
    pub validators: usize,
    /// How many funded player accounts.
    pub players: usize,
    /// The first port; validator `i` listens for peers on `base_port + i` and serves its gateway
    /// on `base_port + 100 + i`.
    pub base_port: u16,
    /// When the network starts, in milliseconds since the Unix epoch: the bootstrap's time.
    pub start_ms: u64,
    /// The tick of the first batched tier, in milliseconds; the settled figure is 60,000.
    pub tick_ms: i64,
    /// The steps of the stand-in delay.
    pub delay_steps: u32,
    /// Blocks a ceremony's dealers have for their logs.
    pub ceremony_blocks: u64,
    /// Blocks between a ceremony's result and the takeover.
    pub takeover_blocks: u64,
    /// The address of each validator's host, in the order of the validators. Empty when every
    /// validator runs on this machine, which is then 127.0.0.1 for all of them.
    pub hosts: Vec<IpAddr>,
    /// Whether every public table keeps its game's minimum of house seats (GDD section 7,
    /// decision 62), which is the settled rule: four people and four house seats at Roulette.
    /// Off, eight people fill a table alone and only a newcomer's waiting table has house
    /// seats; the tests written for eight people at a table run on such a chain.
    pub house_min: bool,
    /// The opening and reveal window in milliseconds of the table's clock (`Rules::window_ms`),
    /// when the network sets one; the settled rules' 750 if not. It is in the rules, so a
    /// network with another window has another rules hash and anchor.
    pub window_ms: Option<i64>,
}

/// A test network's own figures for mining, where it does not use the settled ones: a short
/// hour so that a run sees hours checked, and small delays so that many scripted miners fit
/// on one machine. `None` leaves the settled figure. It is set once for a process, before the
/// genesis is built ([`tune`]), because every process of a network must build the same
/// genesis and `Local`'s fields are fixed by the crates that construct it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tuning {
    /// The kernel's epoch, the mining hour, in milliseconds.
    pub hour_ms: Option<u64>,
    /// Minutes in an hour.
    pub minutes: Option<u32>,
    /// Squarings in a minute's piece.
    pub piece: Option<u64>,
    /// Squarings in the hour's beacon.
    pub beacon: Option<u64>,
    /// The grace after a minute's end, in milliseconds.
    pub grace_ms: Option<u64>,
    /// The time to answer the lot, in milliseconds.
    pub proving_ms: Option<u64>,
    /// Claims in a block.
    pub claims_per_block: Option<u32>,
    /// Claims in a minute.
    pub claims_per_minute: Option<u32>,
    /// Answers in a block.
    pub answers_per_block: Option<u32>,
    /// One of the forward's days, in milliseconds (`ForwardParams::day_ms`).
    pub fwd_day_ms: Option<u64>,
    /// A contract's life, in the forward's days.
    pub fwd_life_days: Option<u64>,
    /// How often the forward's bank trades, in blocks.
    pub fwd_bank_blocks: Option<u64>,
    /// The casino house's genesis allocation in whole MINE, in place of the settled 100,000,000,
    /// with its tiers, floor and least capacity scaled with it: so a local network's limits
    /// (A1 to A4) are small enough for a page's check to reach with the MINE it holds.
    pub house_mine: Option<u64>,
}

impl Tuning {
    /// Figures from text such as `hour_ms=240000,minutes=4,piece=2000`. An unknown name or a
    /// value that is not a number is an error.
    pub fn parse(text: &str) -> Result<Tuning, String> {
        let mut t = Tuning::default();
        for part in text.split(',').filter(|p| !p.is_empty()) {
            let (name, value) = part.split_once('=').ok_or(format!("no value in {part}"))?;
            let n: u64 = value
                .parse()
                .map_err(|_| format!("{value} is not a number"))?;
            match name {
                "hour_ms" => t.hour_ms = Some(n),
                "minutes" => t.minutes = Some(n as u32),
                "piece" => t.piece = Some(n),
                "beacon" => t.beacon = Some(n),
                "grace_ms" => t.grace_ms = Some(n),
                "proving_ms" => t.proving_ms = Some(n),
                "claims_per_block" => t.claims_per_block = Some(n as u32),
                "claims_per_minute" => t.claims_per_minute = Some(n as u32),
                "answers_per_block" => t.answers_per_block = Some(n as u32),
                "fwd_day_ms" => t.fwd_day_ms = Some(n.max(1)),
                "fwd_life_days" => t.fwd_life_days = Some(n.max(1)),
                "fwd_bank_blocks" => t.fwd_bank_blocks = Some(n.max(1)),
                "house_mine" => t.house_mine = Some(n.max(1_000)),
                _ => return Err(format!("{name} is not a figure of mining")),
            }
        }
        Ok(t)
    }
}

static TUNING: std::sync::OnceLock<Tuning> = std::sync::OnceLock::new();
static WALLET: std::sync::OnceLock<crate::wallet::WalletRules> = std::sync::OnceLock::new();
static OWNER_WAIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
static UPGRADE_LEAD: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
static MARKETS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Sets the market launch lines for this process's local network, once, before anything builds a
/// genesis.
///
/// # Errors
///
/// Returns an error if `lines` fail [`MarketLaunch::from_lines`] validation or conflict with an
/// already-installed market launch.
pub fn set_markets(lines: Vec<String>) -> Result<(), String> {
    let _ = MarketLaunch::from_lines(&lines)?;
    match MARKETS.set(lines) {
        Ok(()) => Ok(()),
        Err(rejected) => {
            if MARKETS.get() == Some(&rejected) {
                Ok(())
            } else {
                Err("local markets already set to a different launch list".into())
            }
        }
    }
}

/// Sets how many blocks ahead a rules upgrade must be named on this process's local network, if
/// not the settled week (`Params::upgrade_lead_blocks`). Like [`tune`]: once, before anything
/// builds a genesis. Tests use it to cross an upgrade's height in a few blocks.
pub fn set_upgrade_lead(blocks: u64) -> bool {
    UPGRADE_LEAD.set(blocks).is_ok() || UPGRADE_LEAD.get() == Some(&blocks)
}

/// Sets which sites' passkeys this process's local network takes, where it is not served from
/// the settled site, and how many blocks a change of owners waits there, if not the settled
/// day. Like [`tune`]: once, before anything builds a genesis, and the same in every process.
pub fn set_wallet(rules: Option<crate::wallet::WalletRules>, owner_wait: Option<u64>) -> bool {
    let a = rules.is_none_or(|rules| WALLET.set(rules).is_ok());
    let b = owner_wait.is_none_or(|wait| OWNER_WAIT.set(wait).is_ok());
    a && b
}

/// Sets this process's figures for mining on a local network. Call it once, before anything
/// builds a genesis; a second call changes nothing and returns false.
pub fn tune(tuning: Tuning) -> bool {
    TUNING.set(tuning).is_ok()
}

/// How many of a local network's players hold ordinary MINE sent by the treasury. The rest hold
/// mined MINE. It matches the kernel's base allowance of general transactions an account may send
/// in a settled 20-minute epoch (20): the treasury's transfers are counted against its allowance
/// like anyone's, and what it was credited in the bootstrap's own epoch adds nothing to that
/// allowance yet.
pub const FUNDED: usize = 20;

impl Local {
    /// Validator `index`'s identity key.
    pub fn validator_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(1000 + index as u64)
    }

    /// A local-only Ed25519 admin key, separate from the validator and player keys.
    pub fn admin_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(3_000_000 + index as u64)
    }

    /// Player `index`'s key.
    pub fn player_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(1_000_000 + index as u64)
    }

    /// Project bot `index`'s key: one of the sixteen the kernel knows.
    pub fn bot_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(7000 + index as u64)
    }

    /// The faucet operator's key.
    pub fn faucet_key(&self) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(9001)
    }

    /// A newcomer's key: an account that exists only once the faucet grants to it.
    pub fn newcomer_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(20_000 + index as u64)
    }

    fn fixed_key(&self, seed: u64) -> AccountId {
        AccountId(key_of(&ed25519::PrivateKey::from_seed(seed).public_key()))
    }

    /// The validators' identity keys, ascending.
    pub fn validator_set(&self) -> Set<ed25519::PublicKey> {
        (0..self.validators)
            .map(|i| self.validator_key(i).public_key())
            .try_collect()
            .expect("validator keys are distinct")
    }

    /// The first term's ceremony output and every validator's share of the key, from one dealer.
    pub fn deal(&self) -> (dkg::DkgOutput, Vec<(ed25519::PublicKey, Share)>) {
        let rng = StdRng::seed_from_u64(42);
        let (output, shares) = deal::<MinSig, ed25519::PublicKey, N3f1>(
            rng,
            Mode::NonZeroCounter,
            self.validator_set(),
        )
        .expect("a set of validators can be dealt to");
        let shares = shares
            .iter_pairs()
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect();
        (output, shares)
    }

    /// Validator `index`'s share of the first term's key.
    pub fn share(&self, index: usize) -> Share {
        let me = self.validator_key(index).public_key();
        let (_, shares) = self.deal();
        shares
            .into_iter()
            .find(|(k, _)| *k == me)
            .map(|(_, s)| s)
            .expect("every validator has a share")
    }

    /// The kernel's parameters: the settled ones, with the two balances that open the faucet and
    /// the tables lowered so that a bootstrap of three hours opens both.
    pub fn params(&self) -> Params {
        let keys = ProjectKeys {
            treasury: self.fixed_key(9000),
            faucet_operator: AccountId(key_of(&self.faucet_key().public_key())),
            bots: (0..16)
                .map(|i| AccountId(key_of(&self.bot_key(i).public_key())))
                .collect(),
            fleet: (0..10).map(|i| self.fixed_key(9100 + i)).collect(),
        };
        let mut p = Params::settled(keys, 0);
        p.genesis_ms = self.start_ms - 5 * p.epoch_ms;
        // Local test networks bootstrap with a small set of test accounts rather than 36,000.
        p.full_crowd = 0;
        p.mining_daily_cap = 0;
        p.faucet_opens_at = 100 * MINE;
        p.tables_open_at = 50 * MINE;
        // The forward is staged on a test network (GDD 9.5, "Staged"): the settled rules on a
        // compressed clock, so that openings, price finding and settlements are seen in days.
        p.forward = mine_kernel::ForwardParams::staged();
        // The first contract's life begins when the network does, not at its genesis, which
        // sits five of its hours before: the first block would close thirty days at once.
        p.forward.open_ms = self.start_ms;
        if let Some(t) = TUNING.get() {
            p.forward.day_ms = t.fwd_day_ms.unwrap_or(p.forward.day_ms);
            p.forward.life_days = t.fwd_life_days.unwrap_or(p.forward.life_days);
            p.forward.bank_blocks = t.fwd_bank_blocks.unwrap_or(p.forward.bank_blocks);
            // The genesis stays five of the network's hours before its start.
            p.epoch_ms = t.hour_ms.unwrap_or(p.epoch_ms);
            p.genesis_ms = self.start_ms - 5 * p.epoch_ms;
            p.minutes = t.minutes.unwrap_or(p.minutes);
            if let Some(n) = t.house_mine {
                // D-469 / MINE V2 house tiers scaled: tier 2 from the allocation (keeps 50%
                // until 2x allocation), tier 3 from 2x allocation, floor 5%, least capacity 1.75%.
                // Explicit pre-funded local test house disables zero-bankroll Papertrade bootstrap.
                let a = u128::from(n) * MINE;
                p.house.allocation = a;
                p.house.lp_target = 0;
                p.house.tier2_from = a;
                p.house.tier3_from = a * 2;
                p.house.floor = a / 20;
                p.house.k_min = a * 7 / 400;
            }
        }
        if let Some(wait) = OWNER_WAIT.get() {
            p.owner_wait_blocks = *wait;
        }
        if let Some(lead) = UPGRADE_LEAD.get() {
            p.upgrade_lead_blocks = *lead;
        }
        p
    }

    /// The table layer's rules: the settled ones, with every batched tier's tick set to the
    /// local network's.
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

    /// The genesis every process builds.
    pub fn genesis(&self) -> Genesis {
        let mut params = self.params();
        params.admin_keys = (0..self.validators.clamp(2, 32))
            .map(|i| key_of(&self.admin_key(i).public_key()))
            .collect();
        // Two kinds of account a real chain has: players from `FUNDED` on mine the bootstrap's
        // hours beside the fleet and hold mined MINE, which is ordinary MINE (GDD 9.1; decision
        // 150). The first `FUNDED` do not mine: the treasury, which is credited one for one with what is
        // mined and keeps half as ordinary MINE, sends each of them ordinary MINE by a transfer,
        // inside its allowance of transactions for the hour.
        let player = |i: usize| AccountId(key_of(&self.player_key(i).public_key()));
        let funded = if params.treasury_equal_credit {
            self.players
                .min(FUNDED)
                .min(params.general_allowance as usize)
        } else {
            0
        };
        let mut miners: Vec<AccountId> = (funded..self.players)
            .map(player)
            .chain(params.keys.fleet.iter().copied())
            .collect();
        miners.sort();
        // Every minute of each of the bootstrap's hours.
        let every = u64::MAX >> (64 - params.minutes.clamp(1, 64));
        let shares: Vec<MinerShare> = miners
            .iter()
            .map(|a| MinerShare {
                account: *a,
                minutes: every,
            })
            .collect();
        let mut bootstrap: Vec<Item> = (0..3)
            .map(|epoch| {
                Item::Mining(MiningClose {
                    epoch,
                    shares: shares.clone(),
                })
            })
            .collect();
        if funded > 0 {
            // Three hours of the first era, of which the treasury keeps what its fixed shares
            // leave: the kernel refuses a transfer the treasury cannot cover, and the bootstrap
            // with it.
            // A minute's pool is divided equally and its remainder is not minted, so a hundredth
            // is left aside.
            let n = miners.len() as u128;
            let denom = n.max(u128::from(params.full_crowd)).max(1);
            let per_min = (params.minute_pool(0) / denom) * n;
            let minted = 3 * params.minutes as u128 * per_min / 100 * 99;
            let kept = minted * (10_000 - params.treasury_shares.total() as u128) / 10_000;
            let each = (kept / funded as u128 / MINE * MINE).min(2_500 * MINE);
            bootstrap.extend((0..funded).map(|i| {
                Item::Tx(mine_kernel::Tx {
                    signer: params.keys.treasury,
                    nonce: i as u64,
                    body: TxBody::Transfer {
                        to: player(i),
                        asset: Asset::Mine,
                        amount: each,
                        tag: 0,
                    },
                })
            }));
        }
        let operators = (0..self.validators)
            .map(|i| {
                let key: Key = key_of(&self.validator_key(i).public_key());
                let info = OperatorInfo {
                    account: key,
                    host: i as u32 % 4,
                    country: if i % 2 == 0 { *b"DE" } else { *b"FI" },
                    gateway: self.gateway_addr(i).to_string(),
                };
                (key, info)
            })
            .collect();
        let (output, _) = self.deal();
        let mut node = NodeRules::settled();
        node.delay_steps = self.delay_steps;
        node.ceremony_blocks = self.ceremony_blocks;
        node.takeover_blocks = self.takeover_blocks;
        if let Some(t) = TUNING.get() {
            node.piece_squarings = t.piece.unwrap_or(node.piece_squarings);
            node.beacon_squarings = t.beacon.unwrap_or(node.beacon_squarings);
            node.claim_grace_ms = t.grace_ms.unwrap_or(node.claim_grace_ms);
            node.proving_ms = t.proving_ms.unwrap_or(node.proving_ms);
            node.claims_per_block = t.claims_per_block.unwrap_or(node.claims_per_block);
            node.claims_per_minute = t.claims_per_minute.unwrap_or(node.claims_per_minute);
            node.answers_per_block = t.answers_per_block.unwrap_or(node.answers_per_block);
        }
        if let Some(lines) = MARKETS.get() {
            let launch = MarketLaunch::from_lines(lines)
                .expect("the market launch list must be valid")
                .expect("configured local markets must be non-empty");
            launch.append_to(&mut bootstrap);
        }
        Genesis {
            name: "draupnir-local".into(),
            custody: Default::default(),
            loss_claim: None,
            guardian_keys: Vec::new(),
            staged_devnet: true,
            fork_lineage: Default::default(),
            params,
            table_rules: self.table_rules(),
            node,
            wallet: WALLET
                .get()
                .cloned()
                .unwrap_or_else(crate::wallet::WalletRules::settled),
            operators,
            output: output.encode().to_vec(),
            bootstrap,
            bootstrap_ms: self.start_ms,
        }
    }

    /// The state before the first block.
    pub fn chain(&self) -> Chain {
        self.genesis().build().expect("the local genesis builds")
    }

    /// Validator `index`'s peer-to-peer port.
    pub fn p2p_port(&self, index: usize) -> u16 {
        self.base_port + index as u16
    }

    /// Validator `index`'s gateway port.
    pub fn gateway_port(&self, index: usize) -> u16 {
        self.base_port + 100 + index as u16
    }

    /// The address of validator `index`'s host.
    ///
    /// # Panics
    ///
    /// If hosts are given and there is none for `index`.
    pub fn host(&self, index: usize) -> IpAddr {
        if self.hosts.is_empty() {
            return IpAddr::V4(Ipv4Addr::LOCALHOST);
        }
        *self
            .hosts
            .get(index)
            .unwrap_or_else(|| panic!("no host is given for validator {index}"))
    }

    /// Where validator `index` listens for its peers.
    pub fn p2p_addr(&self, index: usize) -> SocketAddr {
        SocketAddr::new(self.host(index), self.p2p_port(index))
    }

    /// Where validator `index` serves its gateway.
    pub fn gateway_addr(&self, index: usize) -> SocketAddr {
        SocketAddr::new(self.host(index), self.gateway_port(index))
    }
}
