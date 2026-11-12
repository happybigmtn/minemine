//! A local network's keys and genesis, all derived from small numbers so that every process
//! builds the same ones. None of this is for a real chain: its first key is dealt by one dealer
//! from a public seed, where a real chain's first key comes from a ceremony among the seven,
//! and its accounts are funded by a bootstrap that stands in for mining.
use crate::{
    describe::NodeRules,
    dkg,
    exec::{Chain, Genesis},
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
use mine_kernel::{AccountId, Item, MinerShare, MiningClose, Params, ProjectKeys, MINE};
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
}

const HOUR: u64 = 3_600_000;

impl Local {
    /// Validator `index`'s identity key.
    pub fn validator_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(1000 + index as u64)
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
        let mut p = Params::settled(keys, self.start_ms - 4 * HOUR);
        p.faucet_opens_at = 100 * MINE;
        p.tables_open_at = 50 * MINE;
        p
    }

    /// The table layer's rules: the settled ones, with every batched tier's tick set to the
    /// local network's.
    pub fn table_rules(&self) -> Rules {
        let mut rules = Rules::settled(MINE);
        if self.tick_ms > 0 {
            for tier in rules.tiers.iter_mut().skip(1) {
                tier.tick_ms = self.tick_ms;
            }
        }
        rules
    }

    /// The genesis every process builds.
    pub fn genesis(&self) -> Genesis {
        let params = self.params();
        let mut miners: Vec<AccountId> = (0..self.players)
            .map(|i| AccountId(key_of(&self.player_key(i).public_key())))
            .chain(params.keys.fleet.iter().copied())
            .collect();
        miners.sort();
        let shares: Vec<MinerShare> = miners
            .iter()
            .map(|a| MinerShare {
                account: *a,
                minutes: (1 << 60) - 1,
            })
            .collect();
        let bootstrap = (0..3)
            .map(|epoch| {
                Item::Mining(MiningClose {
                    epoch,
                    shares: shares.clone(),
                })
            })
            .collect();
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
        Genesis {
            name: "draupnir-local".into(),
            params,
            table_rules: self.table_rules(),
            node,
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
