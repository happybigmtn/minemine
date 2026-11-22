//! Executing a block.
//!
//! The chain's state is four things: the money kernel's state, the table layer's, the registry's
//! and the node's own (the head, the recent seeds, an open key ceremony, the ceremony outputs of
//! the live terms). [`Chain::execute`] runs one block over them, in this order:
//!
//! 1. the block's header and its seeds are checked against the state it builds on;
//! 2. the table layer moves with the clock ([`Tables::begin`]);
//! 3. mining moves with the clock ([`Mining::begin`]): the lists of the minutes this block
//!    closes, and an hour's check when its time has come, become items for the kernel. No
//!    transaction can state either;
//! 4. each transaction is routed: a kernel transaction or a buy-in becomes an item for the
//!    kernel, play goes to the table layer, an operator's input goes to the registry or the
//!    ceremony, a claim, an answer or a beacon goes to mining;
//! 5. opening windows close ([`Tables::end`]);
//! 6. the kernel applies the block's items: its `apply` is the only thing that moves money;
//! 7. the table layer is told what the kernel refused, the registry closes a day, counts leader
//!    turns, and a key ceremony opens or concludes;
//! 8. the state root is brought up to date, by rehashing only the leaves that changed.
//!
//! Nothing here reads a clock or draws a random number.
use crate::wallet::WalletRules;
use crate::{
    codec::{Reader, Writer},
    describe::{self, NodeRules},
    dkg, kcodec,
    kstate::KernelBytes,
    mining::{Claimed, Clock, Mining},
    tree::{Proof, Tree},
    types::{seed_id, Block, Call, Digest, Key, Lane, Seed, Tx, CHAIN_LANE, MAX_BLOCK_BYTES},
};
use commonware_codec::Encode;
use commonware_cryptography::bls12381::primitives::{sharing::Sharing, variant::MinSig};
use mine_core::{keccak256, Hash};
use mine_house::Houses;
use mine_kernel::{
    apply_tracked, AccountId, Beacon, BlockInputs, ChainInput, Effect, FirstCheck, GameId, Item,
    Key as KernelKey, Lobby, Params, PlaceHolder, State as Kernel, TableId, TxBody,
};
use mine_registry::{
    registry::{Ctx as RegCtx, Event as RegEvent, Input, Kind, Outcome as CeremonyOutcome, Stage},
    Handoff, Holder, OperatorInfo, Registry,
};
use mine_table::{
    entropy::DelayOutput, Commit, Ctx, Event as TableEvent, HashDelay, Refusal as TableRefusal,
    Rules, SeedId, Tables,
};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// How many recent seeds the state keeps.
const SEEDS_KEPT: usize = 64;

/// What is fixed for a chain's whole life and is not state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The chain's id: every signature names it.
    pub chain_id: Hash,
    /// The hash of the rules, which a buy-in pins.
    pub rules_hash: Hash,
    /// The hash of the frozen rules.
    pub frozen_hash: Hash,
    /// The node's own rules.
    pub node: NodeRules,
    /// Which sites' passkeys may own an account.
    pub wallet: WalletRules,
}

/// Where the chain stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    /// The height of the last block.
    pub height: u64,
    /// The term it was made in.
    pub term: u64,
    /// Its consensus view; 0 before the first block.
    pub view: u64,
    /// Its time.
    pub time_ms: u64,
}

/// A key ceremony that is open: its round, who deals, who receives, and the dealers' logs that
/// have been finalized so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ceremony {
    /// The round, the registry's.
    pub round: u64,
    /// A fresh key or the same key shared anew.
    pub kind: Kind,
    /// The dealers, ascending.
    pub dealers: Vec<Key>,
    /// The players: the set the key is shared among, ascending.
    pub players: Vec<Key>,
    /// The height it opened at.
    pub opened: u64,
    /// The height at which it concludes with whatever logs are in.
    pub deadline: u64,
    /// The logs finalized so far, by dealer.
    pub logs: BTreeMap<Key, Vec<u8>>,
}

impl Ceremony {
    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.round);
        w.u8(match self.kind {
            Kind::Rekey => 0,
            Kind::Reshare => 1,
            Kind::Rehearsal => 2,
        });
        for set in [&self.dealers, &self.players] {
            w.count(set.len());
            for key in set {
                w.fixed(key);
            }
        }
        w.u64(self.opened);
        w.u64(self.deadline);
        w.count(self.logs.len());
        for (dealer, log) in &self.logs {
            w.fixed(dealer);
            w.bytes(log);
        }
        w.0
    }

    fn decode(bytes: &[u8]) -> Option<Ceremony> {
        let mut r = Reader::new(bytes);
        let round = r.u64()?;
        let kind = match r.u8()? {
            0 => Kind::Rekey,
            1 => Kind::Reshare,
            2 => Kind::Rehearsal,
            _ => return None,
        };
        let mut sets = [Vec::new(), Vec::new()];
        for set in &mut sets {
            for _ in 0..r.count_of(32)? {
                set.push(r.arr()?);
            }
        }
        let [dealers, players] = sets;
        let (opened, deadline) = (r.u64()?, r.u64()?);
        let mut logs = BTreeMap::new();
        for _ in 0..r.count_of(36)? {
            logs.insert(r.arr()?, r.bytes()?.to_vec());
        }
        r.done().then_some(Ceremony {
            round,
            kind,
            dealers,
            players,
            opened,
            deadline,
            logs,
        })
    }
}

/// The checks of signatures a block needs, kept apart from execution so that a node which has
/// already checked a signature does not check it twice.
pub trait Checks {
    /// Whether the seed is the threshold signature of its view under its term's key.
    fn seed(&self, seed: &Seed) -> bool;
    /// Whether the transaction's signature is its signer's.
    fn tx(&self, tx: &Tx) -> bool;
}

/// Checks nothing: for replaying blocks whose signatures were checked before.
pub struct Unchecked;

impl Checks for Unchecked {
    fn seed(&self, _: &Seed) -> bool {
        true
    }
    fn tx(&self, _: &Tx) -> bool {
        true
    }
}

/// What became of one transaction of a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// The transaction's id.
    pub id: Digest,
    /// Whether it was carried out.
    pub ok: bool,
    /// If not, the refusal's code.
    pub why: String,
}

/// Something a block did, for the gateway and for tests.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// The table layer's.
    Table(TableEvent),
    /// The registry's.
    Registry(RegEvent),
    /// The kernel's.
    Kernel(Effect),
    /// A key ceremony opened.
    CeremonyOpened {
        /// Its round.
        round: u64,
        /// The height it concludes at, at the latest.
        deadline: u64,
    },
    /// A key ceremony concluded.
    CeremonyClosed {
        /// Its round.
        round: u64,
        /// Whether the logs gave a key.
        ok: bool,
        /// Dealers whose log was finalized.
        logs: usize,
    },
}

/// What a block did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// One receipt for each transaction, in order.
    pub receipts: Vec<Receipt>,
    /// Everything else.
    pub notes: Vec<Note>,
}

/// The whole state of the chain after a block.
#[derive(Clone)]
pub struct Chain {
    /// What is fixed.
    pub config: Arc<Config>,
    /// Where the chain stands.
    pub head: Head,
    /// The money kernel's state.
    pub kernel: Kernel,
    /// The table layer's state.
    pub tables: Tables,
    /// The house layer's state (`mine_house`).
    pub houses: Houses,
    /// The registry.
    pub registry: Registry,
    /// The open key ceremony, if any.
    pub ceremony: Option<Ceremony>,
    /// The ceremony output of the current term and of a term that is waiting to begin, encoded:
    /// the public polynomial a validator verifies partial signatures against.
    pub outputs: BTreeMap<u64, Vec<u8>>,
    /// The recent seeds, by view: the hash of each view's threshold signature.
    pub seeds: BTreeMap<SeedId, Hash>,
    /// Decisions of the chain's own rules that the kernel takes in the next block.
    pub queued: Vec<ChainInput>,
    /// Mining: the claims, the hours' beacons and the answers to the lot, from which a
    /// minute's list and an hour's check are made (`mining.rs`).
    pub mining: Mining,
    tree: Tree,
    root: Hash,
}

/// Everything a chain starts from.
#[derive(Clone)]
pub struct Genesis {
    /// A name, so that two networks with the same keys are still two chains.
    pub name: String,
    /// The kernel's parameters.
    pub params: Params,
    /// The table layer's rules.
    pub table_rules: Rules,
    /// The node's rules.
    pub node: NodeRules,
    /// Which sites' passkeys may own an account (`wallet.rs`).
    pub wallet: WalletRules,
    /// The project's operators, seven at launch.
    pub operators: Vec<(Key, OperatorInfo)>,
    /// The output of the key ceremony that made the first term's key, encoded.
    pub output: Vec<u8>,
    /// Items applied to the kernel before the first block of consensus, at `bootstrap_ms`. A
    /// real chain has none. A local network closes a few mining epochs here so that its accounts
    /// hold MINE, because the mining layer is another lane's.
    pub bootstrap: Vec<Item>,
    /// The time of the bootstrap.
    pub bootstrap_ms: u64,
}

fn diff<K: Ord, V: PartialEq>(
    old: &BTreeMap<K, V>,
    new: &BTreeMap<K, V>,
    mut changed: impl FnMut(&K, Option<&V>),
) {
    let mut a = old.iter().peekable();
    let mut b = new.iter().peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => break,
            (Some((ka, _)), None) => {
                changed(ka, None);
                a.next();
            }
            (None, Some((kb, vb))) => {
                changed(kb, Some(vb));
                b.next();
            }
            (Some((ka, va)), Some((kb, vb))) => match ka.cmp(kb) {
                Ordering::Less => {
                    changed(ka, None);
                    a.next();
                }
                Ordering::Greater => {
                    changed(kb, Some(vb));
                    b.next();
                }
                Ordering::Equal => {
                    if va != vb {
                        changed(kb, Some(vb));
                    }
                    a.next();
                    b.next();
                }
            },
        }
    }
}

fn key2(prefix: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut k = prefix.to_vec();
    k.extend_from_slice(rest);
    k
}

fn hold_key(lobby: &Lobby, key: &AccountId) -> Vec<u8> {
    let mut k = b"kh".to_vec();
    k.push(lobby.tier);
    k.extend_from_slice(&lobby.room.to_be_bytes());
    k.extend_from_slice(&key.0);
    k
}

/// The key of the leaf of one account's mining shares of one hour (`kcodec::share`).
pub fn share_key(epoch: u64, key: &AccountId) -> Vec<u8> {
    let mut k = b"km".to_vec();
    k.extend_from_slice(&epoch.to_be_bytes());
    k.extend_from_slice(&key.0);
    k
}

/// The key of the leaf the state root holds for one of the kernel's leaves.
fn kernel_key(key: &KernelKey) -> Vec<u8> {
    match key {
        KernelKey::Account(id) => key2(b"ka", &id.0),
        KernelKey::Share(epoch, id) => share_key(*epoch, id),
        KernelKey::Hold(lobby, id) => hold_key(lobby, id),
        KernelKey::Table(id) => key2(b"kt", &id.0.to_be_bytes()),
        KernelKey::Session(id) => key2(b"ke", &id.0),
        KernelKey::Keys(id) => key2(b"kk", &id.0),
        KernelKey::Stake(id) => key2(b"ks", &id.0),
        KernelKey::Waiting(id) => key2(b"kw", &id.0),
        KernelKey::PlayedToday(id) => revenue_key(0, id),
        KernelKey::PlayedClosed(id) => revenue_key(1, id),
        KernelKey::Forward => forward_key(),
        KernelKey::Position(id) => key2(b"kp", &id.0),
        KernelKey::Settled(contract) => key2(b"kz", &contract.to_be_bytes()),
        KernelKey::FwdQueue(entry) => fwd_queue_key(*entry),
        KernelKey::FwdObligation(id) => fwd_obligation_key(*id),
        KernelKey::HouseBank => house_bank_key(),
        KernelKey::HouseRound(id) => house_round_key(*id),
        KernelKey::HouseShared(id) => house_shared_key(*id),
        KernelKey::HouseQueue(entry) => house_queue_key(*entry),
        KernelKey::HouseTable(game) => house_exposure_key(*game),
        KernelKey::HouseEdge(id) => edge_key(id),
        KernelKey::HousePending(day) => house_pending_key(*day),
        KernelKey::HouseClose(day) => house_close_key(*day),
        KernelKey::HousePool(game) => jackpot_key(*game),
        KernelKey::HouseDay(id) => day_key(id),
        KernelKey::Hearth => hearth_key(),
        KernelKey::BizPool(b) => biz_key(*b, b'l', &[]),
        KernelKey::BizObligation(b, n) => biz_key(*b, b'o', &n.to_be_bytes()),
        KernelKey::BizQueue(b, n) => biz_key(*b, b'q', &n.to_be_bytes()),
        KernelKey::BizClaim(b, n) => biz_key(*b, b'c', &n.to_be_bytes()),
        KernelKey::BizAccount(b, id) => biz_key(*b, b'a', &id.0),
        KernelKey::BizPending(b, p) => biz_key(*b, b'n', &p.to_be_bytes()),
        KernelKey::BizClose(b, p) => biz_key(*b, b'd', &p.to_be_bytes()),
        KernelKey::BizProduct(b, p) => biz_key(*b, b'p', &p.0.to_be_bytes()),
        KernelKey::BizExposure(b, p) => biz_key(*b, b'x', &p.0.to_be_bytes()),
        KernelKey::BizPayable(b, y) => {
            let mut rest = vec![y.kind];
            rest.extend_from_slice(&y.id);
            biz_key(*b, b'y', &rest)
        }
        KernelKey::BizReceipt(k) => {
            let mut rest = k.product.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&k.activity.to_be_bytes());
            biz_key(k.business, b'r', &rest)
        }
        KernelKey::BizWindow(b, p, w) => {
            let mut rest = p.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&w.to_be_bytes());
            biz_key(*b, b'w', &rest)
        }
        KernelKey::PerpMarket(p) => perp_key(b'm', &p.0.to_be_bytes()),
        KernelKey::PerpPosition(b, n) => {
            let mut rest = b.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&n.to_be_bytes());
            perp_key(b'p', &rest)
        }
        KernelKey::PerpOpen(m, c, sb, bound, n) => {
            let mut rest = m.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&c.to_be_bytes());
            rest.push(*sb);
            rest.extend_from_slice(&bound.to_be_bytes());
            rest.extend_from_slice(&n.to_be_bytes());
            perp_key(b'i', &rest)
        }
        KernelKey::BizMatch(b, p, m) => {
            let mut rest = p.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&m.to_be_bytes());
            biz_key(*b, b'm', &rest)
        }
        KernelKey::ArtRelease(release_id) => art_release_key(*release_id),
        KernelKey::ArtToken(release_id, serial) => art_token_key(*release_id, *serial),
        KernelKey::ArtReleaseScript(release_id) => art_release_script_key(*release_id),
        KernelKey::ArtReleaseScriptChunk(release_id, chunk_index) => {
            art_release_script_chunk_key(*release_id, *chunk_index)
        }
        KernelKey::ArtDependency(dep_id) => art_dependency_key(*dep_id),
        KernelKey::ArtDependencyChunk(dep_id, chunk_index) => {
            art_dependency_chunk_key(*dep_id, *chunk_index)
        }
        KernelKey::SpotPool(a) => spot_key(*a, b'p', &[]),
        KernelKey::SpotLp(a, id) => spot_key(*a, b'l', &id.0),
        KernelKey::SpotLimit(a, id) => spot_key(*a, b'o', &id.0),
        KernelKey::MmGuard => mm_guard_key(),
        KernelKey::Globals => b"kg".to_vec(),
    }
}

/// The key of an ART release leaf (`ka\x01<release_id:be4>`, 7 bytes; disjoint from 34-byte
/// `ka<account>` account leaves and matching `services/art-ledger/src/leaves.rs`).
pub fn art_release_key(release_id: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(7);
    k.extend_from_slice(b"ka");
    k.push(0x01);
    k.extend_from_slice(&release_id.to_be_bytes());
    k
}

/// The key of an ART token leaf (`ka\x02<release_id:be4><serial:be4>`, 11 bytes; matching
/// `services/art-ledger/src/leaves.rs`).
pub fn art_token_key(release_id: u32, serial: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(11);
    k.extend_from_slice(b"ka");
    k.push(0x02);
    k.extend_from_slice(&release_id.to_be_bytes());
    k.extend_from_slice(&serial.to_be_bytes());
    k
}

/// The key of an on-chain ART release script metadata leaf (`ka\x04<release_id:be4>`, 7 bytes).
pub fn art_release_script_key(release_id: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(7);
    k.extend_from_slice(b"ka");
    k.push(0x04);
    k.extend_from_slice(&release_id.to_be_bytes());
    k
}

/// The key of one chunk of an on-chain ART release script (`ka\x05<release_id:be4><chunk:be4>`, 11 bytes).
pub fn art_release_script_chunk_key(release_id: u32, chunk_index: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(11);
    k.extend_from_slice(b"ka");
    k.push(0x05);
    k.extend_from_slice(&release_id.to_be_bytes());
    k.extend_from_slice(&chunk_index.to_be_bytes());
    k
}

/// The key of an on-chain ART dependency leaf (`ka\x06<dep_id:be4>`, 7 bytes).
pub fn art_dependency_key(dep_id: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(7);
    k.extend_from_slice(b"ka");
    k.push(0x06);
    k.extend_from_slice(&dep_id.to_be_bytes());
    k
}

/// The key of one chunk of an on-chain ART dependency (`ka\x07<dep_id:be4><chunk:be4>`, 11 bytes).
pub fn art_dependency_chunk_key(dep_id: u32, chunk_index: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(11);
    k.extend_from_slice(b"ka");
    k.push(0x07);
    k.extend_from_slice(&dep_id.to_be_bytes());
    k.extend_from_slice(&chunk_index.to_be_bytes());
    k
}

/// The key of a drop-token spot market leaf: `kS`, a 5-byte asset tag (`0` + four zero bytes for
/// `Edge`, `1` + big-endian `BusinessId` for `Biz`), a kind byte (`p` pool, `l` LP shares, `o`
/// resting limit order), and the leaf's own key. Disjoint on byte 2 (`0`/`1`) from PERP `ku`
/// leaves (`b'm'`/`b'p'`/`b'i'`).
pub fn spot_key(asset: mine_kernel::SpotAsset, kind: u8, rest: &[u8]) -> Vec<u8> {
    let mut k = b"kS".to_vec();
    match asset {
        mine_kernel::SpotAsset::Edge => {
            k.push(0);
            k.extend_from_slice(&[0u8; 4]);
        }
        mine_kernel::SpotAsset::Biz(b) => {
            k.push(1);
            k.extend_from_slice(&b.0.to_be_bytes());
        }
    }
    k.push(kind);
    k.extend_from_slice(rest);
    k
}

/// The key of a business pool's leaf: `kl`, the pool's id, a kind byte, and the leaf's own key
/// (`docs/build/BUSINESS-POOL.md`; `mine_kernel::biz`).
pub fn biz_key(business: mine_kernel::BusinessId, kind: u8, rest: &[u8]) -> Vec<u8> {
    let mut k = b"kl".to_vec();
    k.extend_from_slice(&business.0.to_be_bytes());
    k.push(kind);
    k.extend_from_slice(rest);
    k
}

/// The key of a PERP product leaf: `ku`, a kind byte and the leaf's own key — the product's
/// own namespace, never the pool's `kl` (PERP-PRODUCT §3, `docs/build/NODE.md`).
pub fn perp_key(kind: u8, rest: &[u8]) -> Vec<u8> {
    let mut k = b"ku".to_vec();
    k.push(kind);
    k.extend_from_slice(rest);
    k
}

/// Encode one [`KernelKey`] into its canonical state-tree leaf key bytes (`AUD-01`).
pub fn kernel_leaf_key(key: &KernelKey) -> Vec<u8> {
    kernel_key(key)
}

/// The bytes of one of the kernel's leaves, or none if the kernel holds nothing there.
fn kernel_leaf(k: &Kernel, key: &KernelKey) -> Option<Vec<u8>> {
    match key {
        KernelKey::Account(id) => k.accounts.get(id).map(kcodec::account),
        KernelKey::Share(epoch, id) => k.shares.get(&(*epoch, *id)).map(kcodec::share),
        KernelKey::Hold(lobby, id) => k.holds.get(&(*lobby, *id)).map(kcodec::hold),
        KernelKey::Table(id) => k.tables.get(id).map(kcodec::table),
        KernelKey::Session(id) => k.sessions.get(id).map(kcodec::session),
        KernelKey::Keys(id) => k.keys.get(id).map(kcodec::keys),
        KernelKey::Stake(id) => k.stakes.get(id).map(kcodec::stake),
        KernelKey::Waiting(id) => k.waiting.get(id).map(kcodec::waiting),
        KernelKey::PlayedToday(id) => k
            .revenue
            .played_today
            .get(id)
            .map(|v| v.to_be_bytes().to_vec()),
        KernelKey::PlayedClosed(id) => k
            .revenue
            .played_closed
            .get(id)
            .map(|v| v.to_be_bytes().to_vec()),
        KernelKey::Forward => k.params.forward.on().then(|| kcodec::forward(k)),
        KernelKey::Position(id) => k.positions.get(id).map(kcodec::position),
        KernelKey::Settled(contract) => k.settled.get(contract).map(kcodec::settled),
        KernelKey::FwdQueue(entry) => k.fwd_queue.get(entry).map(kcodec::house_queued),
        KernelKey::FwdObligation(id) => k.fwd_obligations.get(id).map(kcodec::fwd_obligation),
        KernelKey::HouseBank => Some(kcodec::house_bank(&k.house)),
        KernelKey::HouseRound(id) => k.house_rounds.get(id).map(kcodec::house_round),
        KernelKey::HouseShared(id) => k.house_shared.get(id).map(kcodec::house_shared),
        KernelKey::HouseQueue(entry) => k.house_queue.get(entry).map(kcodec::house_queued),
        KernelKey::HouseTable(game) => k.house_tables.get(game).map(kcodec::house_exposure),
        KernelKey::HouseEdge(id) => k.house_edge.get(id).map(kcodec::edge_account),
        KernelKey::HousePending(day) => k.house_pending.get(day).map(|v| kcodec::amount_leaf(*v)),
        KernelKey::HouseClose(day) => k.house_closes.get(day).map(|v| kcodec::amount_leaf(*v)),
        KernelKey::HousePool(game) => k.house_pools.get(game).map(kcodec::jackpot_pool),
        KernelKey::HouseDay(id) => k.house_days.get(id).map(kcodec::day_tally),
        KernelKey::Hearth => Some(kcodec::hearth(&k.hearth)),
        KernelKey::BizPool(b) => k.biz_pools.get(b).map(kcodec::biz_pool),
        KernelKey::BizObligation(b, n) => {
            k.biz_obligations.get(&(*b, *n)).map(kcodec::biz_obligation)
        }
        KernelKey::BizQueue(b, n) => k.biz_queue.get(&(*b, *n)).map(kcodec::biz_queued),
        KernelKey::BizClaim(b, n) => k.biz_claims.get(&(*b, *n)).map(kcodec::biz_funded),
        KernelKey::BizAccount(b, id) => k.biz_accounts.get(&(*b, *id)).map(kcodec::biz_holder),
        KernelKey::BizPending(b, p) => k
            .biz_pending
            .get(&(*b, *p))
            .map(|v| kcodec::amount_leaf(*v)),
        KernelKey::BizClose(b, p) => k.biz_closes.get(&(*b, *p)).map(|v| kcodec::amount_leaf(*v)),
        KernelKey::BizProduct(b, p) => k.biz_products.get(&(*b, *p)).map(kcodec::biz_product),
        KernelKey::BizExposure(b, p) => k
            .biz_exposure
            .get(&(*b, *p))
            .map(|v| kcodec::amount_leaf(*v)),
        KernelKey::BizPayable(b, y) => k
            .biz_payables
            .get(&(*b, *y))
            .map(|v| kcodec::amount_leaf(*v)),
        KernelKey::BizReceipt(key) => k.biz_receipts.get(key).map(kcodec::biz_receipt),
        KernelKey::BizWindow(b, p, w) => k
            .biz_windows
            .get(&(*b, *p, *w))
            .map(|v| kcodec::amount_leaf(*v)),
        KernelKey::PerpMarket(p) => k.perp_markets.get(p).map(kcodec::perp_market),
        KernelKey::PerpPosition(b, n) => k.perp_positions.get(&(*b, *n)).map(kcodec::perp_position),
        KernelKey::PerpOpen(m, c, sb, bound, n) => k
            .perp_open
            .get(&(*m, *c, *sb, *bound, *n))
            .map(kcodec::perp_open),
        KernelKey::BizMatch(b, p, m) => k.biz_matches.get(&(*b, *p, *m)).map(kcodec::biz_match),
        KernelKey::ArtRelease(release_id) => {
            k.art_releases.get(release_id).map(kcodec::art_release)
        }
        KernelKey::ArtToken(release_id, serial) => k
            .art_tokens
            .get(&(*release_id, *serial))
            .map(kcodec::art_token),
        KernelKey::ArtReleaseScript(release_id) => k
            .art_release_scripts
            .get(release_id)
            .map(kcodec::art_release_script),
        KernelKey::ArtReleaseScriptChunk(release_id, chunk_index) => k
            .art_release_script_chunks
            .get(&(*release_id, *chunk_index))
            .cloned(),
        KernelKey::ArtDependency(dep_id) => {
            k.art_dependencies.get(dep_id).map(kcodec::art_dependency)
        }
        KernelKey::ArtDependencyChunk(dep_id, chunk_index) => {
            k.art_dep_chunks.get(&(*dep_id, *chunk_index)).cloned()
        }
        KernelKey::SpotPool(a) => k.spot_pools.get(a).map(kcodec::spot_pool),
        KernelKey::SpotLp(a, id) => k.spot_lp.get(&(*a, *id)).map(|v| kcodec::amount_leaf(*v)),
        KernelKey::SpotLimit(a, id) => k.spot_limits.get(&(*a, *id)).map(kcodec::spot_limit),
        KernelKey::MmGuard => Some(kcodec::mm_guard(&k.mm_guard)),
        KernelKey::Globals => Some(kcodec::globals(k)),
    }
}

/// The key of the rule-bound MM rebalancing guard's leaf (`State::mm_guard`, D-307).
pub fn mm_guard_key() -> Vec<u8> {
    b"kG".to_vec()
}

/// The key of the house bank's leaf (`docs/build/HOUSE-API.md`).
pub fn house_bank_key() -> Vec<u8> {
    b"kb".to_vec()
}

/// The key of an open book's money, as the kernel holds it.
pub fn house_round_key(id: u64) -> Vec<u8> {
    key2(b"kq", &id.to_be_bytes())
}

/// The key of an open shared round's exposure, by its first book's number.
pub fn house_shared_key(id: u64) -> Vec<u8> {
    key2(b"kj", &id.to_be_bytes())
}

/// The key of a waiting winner's leaf, by its queue entry.
pub fn house_queue_key(entry: u64) -> Vec<u8> {
    key2(b"kx", &entry.to_be_bytes())
}

/// The key of a casino game's open exposure.
pub fn house_exposure_key(game: mine_kernel::GameId) -> Vec<u8> {
    key2(b"ko", &game.0.to_be_bytes())
}

/// The key of an account's EDGE leaf.
pub fn edge_key(account: &AccountId) -> Vec<u8> {
    key2(b"kc", &account.0)
}

/// The key of the EDGE finalized on a day and not yet eligible.
pub fn house_pending_key(day: u64) -> Vec<u8> {
    key2(b"kn", &day.to_be_bytes())
}

/// The key of the reward index after a day's close.
pub fn house_close_key(day: u64) -> Vec<u8> {
    key2(b"kd", &day.to_be_bytes())
}

/// The key of a casino game's jackpot pool (`docs/build/HOUSE-API.md`, "Jackpot pools").
pub fn jackpot_key(game: mine_kernel::GameId) -> Vec<u8> {
    key2(b"ky", &game.0.to_be_bytes())
}

/// The key of an account's casino day: its net against the house, the expected cost it paid and
/// what it took from the Hearth since the last close.
pub fn day_key(account: &AccountId) -> Vec<u8> {
    key2(b"kv", &account.0)
}

/// The key of the Hearth's leaf.
pub fn hearth_key() -> Vec<u8> {
    b"ki".to_vec()
}

/// The key of one of the house layer's leaves: `B` and the house layer's own key
/// (`mine_house::state`).
pub fn house_key(key: &[u8]) -> Vec<u8> {
    key2(b"B", key)
}

/// The key of the leaf that holds the forward on MINE's launch price.
pub fn forward_key() -> Vec<u8> {
    b"kf".to_vec()
}

/// The key of the leaf that holds an account's shares of the forward.
pub fn position_key(account: &Key) -> Vec<u8> {
    key2(b"kp", account)
}

/// The key of a settled contract's leaf.
pub fn settled_key(contract: u32) -> Vec<u8> {
    key2(b"kz", &contract.to_be_bytes())
}

/// The key of a waiting NDF house winner's leaf, by its FIFO queue entry.
pub fn fwd_queue_key(entry: u64) -> Vec<u8> {
    key2(b"kQ", &entry.to_be_bytes())
}

/// The key of an open NDF house obligation's leaf, by its obligation id.
pub fn fwd_obligation_key(id: u64) -> Vec<u8> {
    key2(b"kO", &id.to_be_bytes())
}

/// The draw the kernel is handed with a block (`BlockInputs::seed`), from which the forward's
/// bank draws its trade: a hash, under a name of its own, of the chain's id, the forward's
/// contract, the bank's period, and the seed of the **parent block's own view** with that
/// view's term and number.
///
/// **The timeline of a block in this chain** (`docs/build/FORWARD-BUILD.md`, section 6):
///
/// 1. The leader of view `v` fixes the block's transactions and their order, executes it, and
///    proposes it with the state root that execution gave. So a block is executed, by its
///    leader and by every validator before it votes, **before its own view's seed exists**.
/// 2. Validators vote on the proposal; each vote carries a share of the view's seed. The seed
///    is the threshold signature over the term and the view's number: nobody chooses it, it
///    is the same whatever the block holds, and it exists only once a quorum has voted in
///    view `v`. That is after the order of the block of view `v` was fixed.
/// 3. The next block carries that seed (`Chain::seeds_wanted`) and it enters the state.
///
/// A block cannot draw from its own seed, since it is executed before that seed exists. So
/// the bank's trade at height `h` is drawn from the seed of the view of block `h - 1`, and the
/// kernel carries it out at the head of block `h`, before any of its transactions. Nobody
/// knew the draw when the order of block `h - 1` was fixed; the leader of `h` knows it while
/// it orders `h`, and cannot put anything in front of the trade.
///
/// **No re-roll.** The draw does not read the view of block `h` or any view skipped between
/// the two blocks: whoever proposes `h`, and after however many skipped views, the draw is the
/// same. Mixing in the view of `h` would hand its leader a re-roll for the price of a skipped
/// view. With no parent view (the first block) the draw is all zero and the bank does not
/// trade.
pub fn bank_draw(
    chain_id: &Hash,
    contract: u32,
    period: u64,
    parent: SeedId,
    seed: Option<&Hash>,
) -> Hash {
    let Some(seed) = seed else {
        return [0; 32];
    };
    let mut w = Writer::default();
    w.fixed(b"draupnir/forward/bank-draw/v1");
    w.fixed(chain_id);
    w.u32(contract);
    w.u64(period);
    w.u64(parent.term);
    w.u64(parent.view);
    w.fixed(seed);
    let mut draw = keccak256(&w.0);
    // A draw is never all zero, which the kernel reads as none.
    if draw.iter().all(|byte| *byte == 0) {
        draw[31] = 1;
    }
    draw
}

/// The key of an account's leaf.
pub fn account_key(account: &Key) -> Vec<u8> {
    key2(b"ka", account)
}

/// The key of the leaf that holds an account's session keys.
pub fn keys_key(account: &Key) -> Vec<u8> {
    key2(b"kk", account)
}

/// The key of an account's stake's leaf.
pub fn stake_key(account: &Key) -> Vec<u8> {
    key2(b"ks", account)
}

/// The key of the leaf that holds everything the kernel does not keep by key: the supply, the
/// Ember's pool, the bank ([`kcodec::read_market`] reads what a client needs of it).
pub fn globals_key() -> Vec<u8> {
    kernel_key(&KernelKey::Globals)
}

/// The key of a table's leaf in the table layer.
pub fn table_key(table: u64) -> Vec<u8> {
    key2(b"Tt", &table.to_be_bytes())
}

/// Encode a [`ChainInput`] into its canonical wire bytes (`AUD-01`).
pub fn encode_chain_input(w: &mut Writer, input: &ChainInput) {
    chain_input(w, input);
}

/// Decode a [`ChainInput`] from its canonical wire bytes (`AUD-01`).
pub fn decode_chain_input(r: &mut Reader<'_>) -> Option<ChainInput> {
    read_chain_input(r)
}

fn chain_input(w: &mut Writer, input: &ChainInput) {
    match input {
        ChainInput::AnnounceBigBang { epoch } => {
            w.u8(0);
            w.u64(*epoch);
        }
        ChainInput::SetPlace { index, holder } => {
            w.u8(1);
            w.u8(*index);
            match holder {
                PlaceHolder::Empty => w.u8(0),
                PlaceHolder::Project => w.u8(1),
                PlaceHolder::Outsider(a) => {
                    w.u8(2);
                    w.fixed(&a.0);
                }
            }
        }
        ChainInput::Evidence { reporter } => {
            w.u8(2);
            w.fixed(&reporter.0);
        }
        ChainInput::GameReleased { game } => {
            w.u8(3);
            w.u32(game.0);
        }
        ChainInput::Notice { change, epoch } => {
            w.u8(4);
            kcodec::write_change(w, change);
            w.u64(*epoch);
        }
        ChainInput::HouseGame { game, on } => {
            w.u8(5);
            w.u32(game.0);
            w.u8(u8::from(*on));
        }
        ChainInput::PoolAdmin { business, call } => {
            w.u8(6);
            w.u32(business.0);
            kcodec::pool_admin(w, call);
        }
        ChainInput::HouseWindDown => w.u8(7),
        ChainInput::HouseRetire => w.u8(8),
        ChainInput::FwdWindDown => w.u8(9),
        ChainInput::FwdRetire => w.u8(10),
        ChainInput::SpotCreatePool {
            asset,
            fee_bps,
            holder_fee_bps,
        } => {
            w.u8(11);
            kcodec::spot_asset(w, *asset);
            w.u32(*fee_bps);
            w.u32(*holder_fee_bps);
        }
        ChainInput::Perp { call } => {
            w.u8(12);
            kcodec::perp_call(w, call);
        }
        ChainInput::MmRebalance { venue, max_mine } => {
            w.u8(13);
            kcodec::mm_venue(w, *venue);
            w.u128(*max_mine);
        }
        ChainInput::ArtAdmin { call } => {
            w.u8(14);
            kcodec::art_admin(w, call);
        }
    }
}

fn read_chain_input(r: &mut Reader<'_>) -> Option<ChainInput> {
    Some(match r.u8()? {
        0 => ChainInput::AnnounceBigBang { epoch: r.u64()? },
        1 => ChainInput::SetPlace {
            index: r.u8()?,
            holder: match r.u8()? {
                0 => PlaceHolder::Empty,
                1 => PlaceHolder::Project,
                2 => PlaceHolder::Outsider(AccountId(r.arr()?)),
                _ => return None,
            },
        },
        2 => ChainInput::Evidence {
            reporter: AccountId(r.arr()?),
        },
        3 => ChainInput::GameReleased {
            game: mine_kernel::GameId(r.u32()?),
        },
        4 => ChainInput::Notice {
            change: kcodec::read_change(r)?,
            epoch: r.u64()?,
        },
        5 => ChainInput::HouseGame {
            game: mine_kernel::GameId(r.u32()?),
            on: match r.u8()? {
                0 => false,
                1 => true,
                _ => return None,
            },
        },
        6 => ChainInput::PoolAdmin {
            business: mine_kernel::BusinessId(r.u32()?),
            call: Box::new(kcodec::read_pool_admin(r)?),
        },
        7 => ChainInput::HouseWindDown,
        8 => ChainInput::HouseRetire,
        9 => ChainInput::FwdWindDown,
        10 => ChainInput::FwdRetire,
        11 => ChainInput::SpotCreatePool {
            asset: kcodec::read_spot_asset(r)?,
            fee_bps: r.u32()?,
            holder_fee_bps: r.u32()?,
        },
        12 => ChainInput::Perp {
            call: Box::new(kcodec::read_perp_call(r)?),
        },
        13 => ChainInput::MmRebalance {
            venue: kcodec::read_mm_venue(r)?,
            max_mine: r.u128()?,
        },
        14 => ChainInput::ArtAdmin {
            call: kcodec::read_art_admin(r)?,
        },
        _ => return None,
    })
}

fn place_holder(holder: Holder) -> PlaceHolder {
    match holder {
        Holder::Empty => PlaceHolder::Empty,
        Holder::Project => PlaceHolder::Project,
        Holder::Outsider(account) => PlaceHolder::Outsider(AccountId(account)),
    }
}

fn table_refusal(r: TableRefusal) -> String {
    match &r {
        TableRefusal::Game(why) => format!("{}: {why}", r.code()),
        _ => r.code().to_string(),
    }
}

impl Genesis {
    /// The chain's id.
    pub fn chain_id(&self) -> Hash {
        let mut w = Writer::default();
        w.fixed(b"draupnir/chain/v1");
        w.bytes(self.name.as_bytes());
        w.fixed(&describe::rules_hash(
            &self.params,
            &self.table_rules,
            self.node,
            &self.wallet,
        ));
        w.count(self.operators.len());
        for (key, info) in &self.operators {
            w.fixed(key);
            w.fixed(&info.account);
            w.u32(info.host);
            w.fixed(&info.country);
            w.bytes(info.gateway.as_bytes());
        }
        w.bytes(&self.output);
        w.u64(self.bootstrap_ms);
        keccak256(&w.0)
    }

    /// The state before the first block of consensus.
    pub fn build(&self) -> Result<Chain, String> {
        let chain_id = self.chain_id();
        self.wallet.check()?;
        let output =
            dkg::decode_output(&self.output).ok_or("the first term's output does not decode")?;
        let registry = Registry::genesis_local(
            chain_id,
            mine_registry::Rules::settled(),
            self.operators.clone(),
            dkg::group_key(output.public()),
        )
        .map_err(|r| format!("the registry does not begin: {r:?}"))?;
        let mut kernel = Kernel::genesis(self.params.clone()).map_err(str::to_string)?;
        let mut head = Head {
            height: 0,
            term: 0,
            view: 0,
            time_ms: kernel.time_ms,
        };
        if !self.bootstrap.is_empty() {
            let mut items: Vec<Item> = (0..registry.places.len())
                .filter(|place| registry.places[*place].is_some())
                .map(|place| {
                    Item::Chain(ChainInput::SetPlace {
                        index: place as u8,
                        holder: PlaceHolder::Project,
                    })
                })
                .collect();
            items.extend(self.bootstrap.iter().cloned());
            let inputs = BlockInputs {
                height: 1,
                time_ms: self.bootstrap_ms,
                beacon: None,
                seed: [0; 32],
                items,
            };
            // The root is built from every leaf below, so nothing needs the changed keys here.
            let (effects, _) = apply_tracked(&mut kernel, &inputs);
            if let Some(bad) = effects
                .iter()
                .find(|e| matches!(e, Effect::BlockRefused(_) | Effect::Refused { .. }))
            {
                return Err(format!("the bootstrap was refused: {bad:?}"));
            }
            head.height = 1;
            head.time_ms = self.bootstrap_ms;
        }
        let config = Config {
            chain_id,
            rules_hash: describe::rules_hash(
                &self.params,
                &self.table_rules,
                self.node,
                &self.wallet,
            ),
            frozen_hash: describe::frozen_hash(&self.params),
            node: self.node,
            wallet: self.wallet.clone(),
        };
        // The chain's identity binds every poker hand's transcript (POKER-HEADSUP §4.4); it is
        // set here, not in `table_rules`, because it derives from the genesis the rules feed.
        let mut table_rules = self.table_rules.clone();
        table_rules.chain_id = chain_id;
        let mut tables = Tables::new(table_rules);
        tables.take_dirty();
        let mining = Mining::genesis(&chain_id, &Clock::of(&self.params), head.time_ms);
        let mut chain = Chain {
            config: Arc::new(config),
            head,
            kernel,
            tables,
            houses: Houses::new(),
            registry,
            ceremony: None,
            outputs: BTreeMap::from([(0, self.output.clone())]),
            seeds: BTreeMap::new(),
            queued: Vec::new(),
            mining,
            tree: Tree::new(),
            root: [0; 32],
        };
        chain.root = chain.rebuilt_root();
        let mut tree = Tree::new();
        for (key, value) in chain.leaves() {
            tree.set(&key, Some(&value));
        }
        tree.root();
        chain.tree = tree;
        Ok(chain)
    }
}

impl Chain {
    /// The state root.
    pub fn root(&self) -> Hash {
        self.root
    }

    /// The whole state as bytes: what a snapshot holds (`snapshot.rs`). What is fixed for the
    /// chain's life (its id, its rules, the kernel's parameters) is not in them.
    pub fn state_bytes(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(&self.head_leaf());
        w.bytes(&self.kernel.to_bytes());
        w.bytes(&self.tables.encode());
        w.bytes(&self.registry.encode());
        match &self.ceremony {
            None => w.u8(0),
            Some(c) => {
                w.u8(1);
                w.bytes(&c.encode());
            }
        }
        w.count(self.outputs.len());
        for (term, output) in &self.outputs {
            w.u64(*term);
            w.bytes(output);
        }
        w.bytes(&self.seeds_leaf());
        w.bytes(&self.mining.encode());
        w.bytes(&self.houses.encode());
        w.0
    }

    /// The state [`Chain::state_bytes`] wrote, on the chain `self` is a state of: `self` gives
    /// what is fixed, and is usually the genesis. The state's root is built from every leaf of
    /// what was read, so it is the root of exactly that state. Whether that state is the
    /// chain's is the caller's to decide, by comparing the root with a certified block's.
    pub fn restore(&self, bytes: &[u8]) -> Option<Chain> {
        let mut r = Reader::new(bytes);
        let mut h = Reader::new(r.bytes()?);
        let head = Head {
            height: h.u64()?,
            term: h.u64()?,
            view: h.u64()?,
            time_ms: h.u64()?,
        };
        let mut queued = Vec::new();
        for _ in 0..h.count()? {
            queued.push(read_chain_input(&mut h)?);
        }
        if !h.done() {
            return None;
        }
        let kernel = Kernel::from_bytes(self.kernel.params.clone(), r.bytes()?)?;
        let mut tables = Tables::decode(self.tables.rules.clone(), r.bytes()?)?;
        tables.take_dirty();
        let registry = Registry::decode(r.bytes()?)?;
        let ceremony = match r.u8()? {
            0 => None,
            1 => Some(Ceremony::decode(r.bytes()?)?),
            _ => return None,
        };
        let mut outputs = BTreeMap::new();
        for _ in 0..r.count_of(12)? {
            outputs.insert(r.u64()?, r.bytes()?.to_vec());
        }
        let mut seeds = BTreeMap::new();
        let mut s = Reader::new(r.bytes()?);
        for _ in 0..s.count_of(48)? {
            let id = SeedId {
                term: s.u64()?,
                view: s.u64()?,
            };
            seeds.insert(id, s.arr()?);
        }
        let mining = Mining::decode(r.bytes()?)?;
        let mut houses = Houses::decode(r.bytes()?)?;
        houses.take_dirty();
        if !s.done() || !r.done() {
            return None;
        }
        let mut chain = Chain {
            config: self.config.clone(),
            head,
            kernel,
            tables,
            houses,
            registry,
            ceremony,
            outputs,
            seeds,
            queued,
            mining,
            tree: Tree::new(),
            root: [0; 32],
        };
        let mut tree = Tree::new();
        for (key, value) in chain.leaves() {
            tree.set(&key, Some(&value));
        }
        chain.root = tree.root();
        chain.tree = tree;
        Some(chain)
    }

    /// The kernel's parameters.
    pub fn params(&self) -> &Params {
        &self.kernel.params
    }

    /// The nonce a counted call of this signer must carry next: the account's for a kernel
    /// transaction or a buy-in, or the session key's own if one signs; the operator's for a
    /// registry input.
    pub fn next_nonce(&self, signer: &Key, session: Option<&Key>, call: &Call) -> u64 {
        match (call, session) {
            (
                Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. } | Call::HouseBet(_),
                None,
            ) => self
                .kernel
                .accounts
                .get(&AccountId(*signer))
                .map_or(0, |a| a.nonce),
            (
                Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. } | Call::HouseBet(_),
                Some(key),
            ) => self.kernel.keys.get(&AccountId(*signer)).map_or(0, |ring| {
                let key = AccountId(*key);
                match ring.get(&key) {
                    Some(live) => live.nonce,
                    // A grant whose height has come but that is not written into the ring
                    // yet is written there, at the floor, by the key's first counted
                    // transaction (`owners::settle`); as `key_may` honours it, so must
                    // this, or the nonce it gives is refused.
                    None => match ring.due_grant(self.head.height + 1) {
                        Some(grant)
                            if grant.key == key
                                && ring.has_room(
                                    &key,
                                    self.head.height + 1,
                                    self.kernel.params.keys_most as usize,
                                ) =>
                        {
                            ring.floor
                        }
                        _ => 0,
                    },
                }
            }),
            _ => self.registry.nonce_of(signer),
        }
    }

    /// Whether the key that signed a transaction may sign it at all on this state, in the
    /// block after this one.
    ///
    /// - **An owner's proof** may carry a kernel transaction or a buy-in, and nothing else, and
    ///   its owner must be one of the account's (the kernel then holds a passkey to what a
    ///   passkey may sign).
    /// - **A session key** may sign a kernel transaction or a buy-in if the account has it and
    ///   it has not expired (the kernel then holds it to its scope and its limits); play, if
    ///   its scope has play; a mining claim, an answer or a beacon, if its scope has mining; and
    ///   nothing else.
    /// - **The key a transaction's signer is named by** signs anything, except that play and a
    ///   mining claim are an account's, and an account whose owners no longer include that key
    ///   is not its to play or mine for.
    ///
    /// A validator asks this before it takes a transaction into its mempool, and a gateway
    /// before it counts one against anybody's quota: anybody can make a key and sign for an
    /// account that never authorised it, and such a transaction must cost the account nothing.
    pub fn may_sign(&self, tx: &Tx) -> Result<(), String> {
        let (account, height) = (AccountId(tx.signer), self.head.height + 1);
        if !tx.live_at(height) {
            return Err("node/expired".into());
        }
        let not_owner = || format!("kernel/{:?}", mine_kernel::Refusal::NotOwner);
        if let Some((owner, home)) = tx.proved() {
            if !matches!(
                tx.call,
                Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. } | Call::HouseBet(_)
            ) {
                return Err("node/owner-form".into());
            }
            return if self.kernel.accounts.contains_key(&account)
                && self.kernel.owns(&account, &owner, &home, height)
            {
                Ok(())
            } else {
                Err(not_owner())
            };
        }
        let Some(key) = tx.session else {
            let accounts = matches!(
                tx.call,
                Call::Play(_) | Call::HouseAct(_) | Call::HouseGlow(_) | Call::Claim { .. }
            );
            let own = mine_kernel::Owner::Key(tx.signer);
            return if accounts && !self.kernel.owns(&account, &own, &account, height) {
                Err(not_owner())
            } else {
                Ok(())
            };
        };
        let scope = match &tx.call {
            Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. } | Call::HouseBet(_) => 0,
            Call::Play(_) | Call::HouseAct(_) | Call::HouseGlow(_) | Call::Delay { .. } => {
                mine_kernel::keys::PLAY
            }
            Call::Claim { .. } | Call::Answer { .. } | Call::First { .. } | Call::Beacon { .. } => {
                mine_kernel::keys::MINE
            }
            _ => return Err("node/owner-only".into()),
        };
        self.kernel
            .key_may(&account, &AccountId(key), scope, height)
            .map_err(|why| format!("kernel/{why:?}"))
    }

    /// Whether a counted transaction of an account could be carried on this state, in the block
    /// after this one, **and would cost its sender something**: the kernel takes a nonce and an
    /// allowance only once a transaction is past its account, its signer, its nonce, its lane
    /// and its allowance. One it refuses before that costs nothing, so a mempool that held it
    /// would put it in every block for ever. A validator asks this before it takes a counted
    /// transaction in and again before it puts one in a block. What is not an account's counted
    /// transaction passes.
    pub fn carriable(&self, tx: &Tx) -> Result<(), &'static str> {
        const SPENT: &str = "kernel/AllowanceSpent";
        let (account, height) = (AccountId(tx.signer), self.head.height + 1);
        // A transaction past the last height its signer gave it cannot be carried, whatever
        // else is true of it: execution refuses it before its nonce counts (`live_at`).
        if !tx.live_at(height) {
            return Err("node/expired");
        }
        let body = match &tx.call {
            Call::Kernel(TxBody::Enter { .. }) => return Err("node/bare-enter"),
            Call::Kernel(TxBody::HouseBet { .. }) => return Err("node/bare-house-bet"),
            Call::HouseBet(bet) => {
                mine_house::round::quote(bet.game, &bet.bets)?;
                None
            }
            Call::Kernel(TxBody::AddOwner { .. }) => return Err("node/bare-add-owner"),
            Call::Enter { pinned, .. } if *pinned != self.config.rules_hash => {
                return Err("node/pinned-other-rules");
            }
            Call::AddOwner { expires, .. } if *expires < height => {
                return Err("wallet/AcceptExpired");
            }
            Call::Kernel(body) => Some(body.clone()),
            Call::AddOwner { owner, .. } => Some(TxBody::AddOwner { owner: *owner }),
            Call::Enter { .. } => None,
            _ => return Ok(()),
        };
        let record = self
            .kernel
            .accounts
            .get(&account)
            .ok_or("kernel/NoAccount")?;
        let allowance = self.kernel.allowance_of(&account);
        let general = tx.call.lane() == Lane::General;
        let used = if record.lane.general_epoch == self.kernel.epoch {
            record.lane.general
        } else {
            0
        };
        if tx.session.is_some() {
            // Whether the key is the account's was asked already (`may_sign`). The allowance
            // is the account's, one count for its owners and its session keys together.
            return if general && used >= allowance {
                Err(SPENT)
            } else {
                Ok(())
            };
        }
        let (owner, home) = tx
            .proved()
            .unwrap_or((mine_kernel::Owner::Key(tx.signer), account));
        if !self.kernel.owns(&account, &owner, &home, height) {
            return Err("kernel/NotOwner");
        }
        let spare = body
            .as_ref()
            .is_some_and(|body| self.kernel.has_spare(&account, &owner, body));
        if general && used >= allowance && !spare {
            return Err(SPENT);
        }
        Ok(())
    }

    /// Whether the strongest owner's spare allowance would pay for `tx` were the account's own
    /// spent (the kernel's `owners::spare`): an owner's removal of an owner, cancelling or
    /// revocation of a session key.
    pub fn carriable_by_spare(&self, tx: &Tx) -> bool {
        let account = AccountId(tx.signer);
        let (Call::Kernel(body), None) = (&tx.call, tx.session) else {
            return false;
        };
        let owner = tx
            .proved()
            .map_or(mine_kernel::Owner::Key(tx.signer), |(owner, _)| owner);
        self.kernel.has_spare(&account, &owner, body)
    }

    /// How many more general-lane transactions the kernel would take this hour from whoever
    /// signed `tx`: what is left of the account's allowance (`State::allowance_of`), which is
    /// one count for its owners and its session keys together. A proposer lines up no more of an account's than this.
    pub fn general_left(&self, tx: &Tx) -> usize {
        let account = AccountId(tx.signer);
        let allowance = self.kernel.allowance_of(&account);
        let used = self
            .kernel
            .accounts
            .get(&account)
            .filter(|record| record.lane.general_epoch == self.kernel.epoch)
            .map_or(0, |record| record.lane.general);
        allowance.saturating_sub(used) as usize
    }

    /// How strong the owner that signed a transaction is among its account's owners, lower
    /// being stronger (the kernel's `OwnerSet::rank`). A proposer takes an account's
    /// transactions from its strongest owner first.
    pub fn owner_rank(&self, tx: &Tx) -> (u8, usize) {
        let owner = tx
            .proved()
            .map_or(mine_kernel::Owner::Key(tx.signer), |(owner, _)| owner);
        self.kernel
            .owner_set(&AccountId(tx.signer))
            .map_or((0, 0), |set| set.rank(&owner))
    }

    /// The public polynomial of a term's key, if the state still holds its ceremony output.
    pub fn sharing(&self, term: u64) -> Option<Sharing<MinSig>> {
        let output = dkg::decode_output(self.outputs.get(&term)?)?;
        Some(output.public().clone())
    }

    /// The description of the ceremony round that is open.
    pub fn ceremony_info(&self) -> Option<dkg::DkgInfo> {
        let c = self.ceremony.as_ref()?;
        self.info_of(c)
    }

    fn info_of(&self, c: &Ceremony) -> Option<dkg::DkgInfo> {
        let previous = match c.kind {
            Kind::Reshare => Some(dkg::decode_output(
                self.outputs.get(&self.registry.term().number)?,
            )?),
            _ => None,
        };
        dkg::info(
            &self.config.chain_id,
            c.round,
            previous,
            &c.dealers,
            &c.players,
        )
    }

    /// The term a block at `height` belongs to.
    pub fn term_at(&self, height: u64) -> u64 {
        self.registry.term_at(height).number
    }

    /// The last height of the current term, once a ceremony has fixed it.
    pub fn takeover(&self) -> Option<u64> {
        let latest = self.registry.term();
        (latest.number > self.head.term).then(|| latest.start_height - 1)
    }

    /// The seeds a block at `view` of `term` built on this state must carry, in order: the seed
    /// of this state's own view, then of every view skipped since.
    pub fn seeds_wanted(&self, term: u64, view: u64) -> Vec<SeedId> {
        let mut want = Vec::new();
        if self.head.view >= 1 {
            want.push(SeedId {
                term: self.head.term,
                view: self.head.view,
            });
        }
        let first = if term == self.head.term {
            self.head.view + 1
        } else {
            1
        };
        want.extend((first..view).map(|view| SeedId { term, view }));
        want
    }

    fn head_leaf(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.head.height);
        w.u64(self.head.term);
        w.u64(self.head.view);
        w.u64(self.head.time_ms);
        w.count(self.queued.len());
        for input in &self.queued {
            chain_input(&mut w, input);
        }
        w.0
    }

    fn seeds_leaf(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.count(self.seeds.len());
        for (id, hash) in &self.seeds {
            w.u64(id.term);
            w.u64(id.view);
            w.fixed(hash);
        }
        w.0
    }

    /// Every leaf of the state, for building the root from nothing.
    pub fn leaves(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let k = &self.kernel;
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        out.extend(
            k.accounts
                .iter()
                .map(|(id, a)| (key2(b"ka", &id.0), kcodec::account(a))),
        );
        out.extend(
            k.stakes
                .iter()
                .map(|(id, s)| (key2(b"ks", &id.0), kcodec::stake(s))),
        );
        out.extend(
            k.shares
                .iter()
                .map(|((epoch, id), s)| (share_key(*epoch, id), kcodec::share(s))),
        );
        out.extend(
            k.holds
                .iter()
                .map(|((l, id), h)| (hold_key(l, id), kcodec::hold(h))),
        );
        out.extend(
            k.tables
                .iter()
                .map(|(id, t)| (key2(b"kt", &id.0.to_be_bytes()), kcodec::table(t))),
        );
        out.extend(
            k.sessions
                .iter()
                .map(|(id, s)| (key2(b"ke", &id.0), kcodec::session(s))),
        );
        out.extend(
            k.waiting
                .iter()
                .map(|(id, x)| (key2(b"kw", &id.0), kcodec::waiting(x))),
        );
        out.extend(
            k.keys
                .iter()
                .map(|(id, ring)| (key2(b"kk", &id.0), kcodec::keys(ring))),
        );
        let r = &k.revenue;
        for (kind, map) in [&r.played_today, &r.played_closed].into_iter().enumerate() {
            out.extend(
                map.iter()
                    .map(|(id, v)| (revenue_key(kind as u8, id), v.to_be_bytes().to_vec())),
            );
        }
        out.push((b"kg".to_vec(), kcodec::globals(k)));
        out.push((house_bank_key(), kcodec::house_bank(&k.house)));
        out.extend(
            k.house_rounds
                .iter()
                .map(|(id, x)| (house_round_key(*id), kcodec::house_round(x))),
        );
        out.extend(
            k.house_shared
                .iter()
                .map(|(id, x)| (house_shared_key(*id), kcodec::house_shared(x))),
        );
        out.extend(
            k.house_queue
                .iter()
                .map(|(e, q)| (house_queue_key(*e), kcodec::house_queued(q))),
        );
        out.extend(
            k.house_tables
                .iter()
                .map(|(g, x)| (house_exposure_key(*g), kcodec::house_exposure(x))),
        );
        out.extend(
            k.house_edge
                .iter()
                .map(|(id, a)| (edge_key(id), kcodec::edge_account(a))),
        );
        out.extend(
            k.house_pending
                .iter()
                .map(|(d, v)| (house_pending_key(*d), kcodec::amount_leaf(*v))),
        );
        out.extend(
            k.house_closes
                .iter()
                .map(|(d, v)| (house_close_key(*d), kcodec::amount_leaf(*v))),
        );
        out.extend(
            k.house_pools
                .iter()
                .map(|(g, p)| (jackpot_key(*g), kcodec::jackpot_pool(p))),
        );
        out.extend(
            k.house_days
                .iter()
                .map(|(a, t)| (day_key(a), kcodec::day_tally(t))),
        );
        out.push((hearth_key(), kcodec::hearth(&k.hearth)));
        out.extend(
            k.biz_pools
                .iter()
                .map(|(b, p)| (biz_key(*b, b'l', &[]), kcodec::biz_pool(p))),
        );
        out.extend(k.biz_obligations.iter().map(|((b, n), o)| {
            (
                biz_key(*b, b'o', &n.to_be_bytes()),
                kcodec::biz_obligation(o),
            )
        }));
        out.extend(
            k.biz_queue
                .iter()
                .map(|((b, n), q)| (biz_key(*b, b'q', &n.to_be_bytes()), kcodec::biz_queued(q))),
        );
        out.extend(
            k.biz_claims
                .iter()
                .map(|((b, n), c)| (biz_key(*b, b'c', &n.to_be_bytes()), kcodec::biz_funded(c))),
        );
        out.extend(
            k.biz_accounts
                .iter()
                .map(|((b, id), a)| (biz_key(*b, b'a', &id.0), kcodec::biz_holder(a))),
        );
        out.extend(
            k.biz_pending
                .iter()
                .map(|((b, p), v)| (biz_key(*b, b'n', &p.to_be_bytes()), kcodec::amount_leaf(*v))),
        );
        out.extend(
            k.biz_closes
                .iter()
                .map(|((b, p), v)| (biz_key(*b, b'd', &p.to_be_bytes()), kcodec::amount_leaf(*v))),
        );
        out.extend(k.biz_products.iter().map(|((b, p), e)| {
            (
                biz_key(*b, b'p', &p.0.to_be_bytes()),
                kcodec::biz_product(e),
            )
        }));
        out.extend(k.biz_exposure.iter().map(|((b, p), v)| {
            (
                biz_key(*b, b'x', &p.0.to_be_bytes()),
                kcodec::amount_leaf(*v),
            )
        }));
        out.extend(k.biz_payables.iter().map(|((b, y), v)| {
            let mut rest = vec![y.kind];
            rest.extend_from_slice(&y.id);
            (biz_key(*b, b'y', &rest), kcodec::amount_leaf(*v))
        }));
        out.extend(k.biz_receipts.iter().map(|(key, x)| {
            let mut rest = key.product.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&key.activity.to_be_bytes());
            (biz_key(key.business, b'r', &rest), kcodec::biz_receipt(x))
        }));
        out.extend(k.biz_windows.iter().map(|((b, p, w), v)| {
            let mut rest = p.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&w.to_be_bytes());
            (biz_key(*b, b'w', &rest), kcodec::amount_leaf(*v))
        }));
        out.extend(
            k.perp_markets
                .iter()
                .map(|(p, m)| (perp_key(b'm', &p.0.to_be_bytes()), kcodec::perp_market(m))),
        );
        out.extend(k.perp_positions.iter().map(|((b, n), x)| {
            let mut rest = b.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&n.to_be_bytes());
            (perp_key(b'p', &rest), kcodec::perp_position(x))
        }));
        out.extend(k.perp_open.iter().map(|(key, v)| {
            let mut rest = key.0 .0.to_be_bytes().to_vec();
            rest.extend_from_slice(&key.1.to_be_bytes());
            rest.push(key.2);
            rest.extend_from_slice(&key.3.to_be_bytes());
            rest.extend_from_slice(&key.4.to_be_bytes());
            (perp_key(b'i', &rest), kcodec::perp_open(v))
        }));
        out.extend(k.biz_matches.iter().map(|((b, p, n), m)| {
            let mut rest = p.0.to_be_bytes().to_vec();
            rest.extend_from_slice(&n.to_be_bytes());
            (biz_key(*b, b'm', &rest), kcodec::biz_match(m))
        }));
        out.extend(
            k.art_releases
                .iter()
                .map(|(id, rel)| (art_release_key(*id), kcodec::art_release(rel))),
        );
        out.extend(
            k.art_tokens
                .iter()
                .map(|((rel, ser), tok)| (art_token_key(*rel, *ser), kcodec::art_token(tok))),
        );
        out.extend(k.art_release_scripts.iter().map(|(id, script)| {
            (
                art_release_script_key(*id),
                kcodec::art_release_script(script),
            )
        }));
        out.extend(
            k.art_release_script_chunks
                .iter()
                .map(|((rel, idx), chunk)| {
                    (art_release_script_chunk_key(*rel, *idx), chunk.clone())
                }),
        );
        out.extend(
            k.art_dependencies
                .iter()
                .map(|(id, dep)| (art_dependency_key(*id), kcodec::art_dependency(dep))),
        );
        out.extend(k.art_dep_chunks.iter().map(|((dep_id, idx), chunk)| {
            (art_dependency_chunk_key(*dep_id, *idx), chunk.clone())
        }));
        out.extend(
            k.spot_pools
                .iter()
                .map(|(a, p)| (spot_key(*a, b'p', &[]), kcodec::spot_pool(p))),
        );
        out.extend(
            k.spot_lp
                .iter()
                .map(|((a, id), v)| (spot_key(*a, b'l', &id.0), kcodec::amount_leaf(*v))),
        );
        out.extend(
            k.spot_limits
                .iter()
                .map(|((a, id), l)| (spot_key(*a, b'o', &id.0), kcodec::spot_limit(l))),
        );
        out.push((mm_guard_key(), kcodec::mm_guard(&k.mm_guard)));
        for key in self.houses.leaf_keys() {
            if let Some(value) = self.houses.leaf(&key) {
                out.push((house_key(&key), value));
            }
        }
        if k.params.forward.on() {
            out.push((forward_key(), kcodec::forward(k)));
        }
        out.extend(
            k.positions
                .iter()
                .map(|(id, p)| (key2(b"kp", &id.0), kcodec::position(p))),
        );
        out.extend(
            k.settled
                .iter()
                .map(|(c, x)| (settled_key(*c), kcodec::settled(x))),
        );
        out.extend(
            k.fwd_queue
                .iter()
                .map(|(e, q)| (fwd_queue_key(*e), kcodec::house_queued(q))),
        );
        out.extend(
            k.fwd_obligations
                .iter()
                .map(|(id, o)| (fwd_obligation_key(*id), kcodec::fwd_obligation(o))),
        );
        for key in self.tables.leaf_keys() {
            if let Some(value) = self.tables.leaf(&key) {
                out.push((key2(b"T", &key), value));
            }
        }
        out.push((b"R".to_vec(), self.registry.encode()));
        if let Some(c) = &self.ceremony {
            out.push((b"C".to_vec(), c.encode()));
        }
        out.push((b"S".to_vec(), self.seeds_leaf()));
        out.push((b"H".to_vec(), self.head_leaf()));
        out.extend(
            self.outputs
                .iter()
                .map(|(term, o)| (key2(b"O", &term.to_be_bytes()), o.clone())),
        );
        out.extend(self.mining.leaves());
        out
    }

    /// The root built from every leaf, sharing nothing with the tree kept block by block.
    pub fn rebuilt_root(&self) -> Hash {
        let mut tree = Tree::new();
        for (key, value) in self.leaves() {
            tree.set(&key, Some(&value));
        }
        tree.root()
    }

    /// How many leaves the state has.
    pub fn leaf_count(&self) -> u64 {
        self.tree.len()
    }

    /// The bytes of one leaf, or none if the state has no such leaf.
    pub fn leaf(&self, key: &[u8]) -> Option<Vec<u8>> {
        let k = &self.kernel;
        let account = |rest: &[u8]| -> Option<AccountId> { Some(AccountId(rest.try_into().ok()?)) };
        match key {
            [b'k', b'a', rest @ ..] if rest.len() == 32 => {
                k.accounts.get(&account(rest)?).map(kcodec::account)
            }
            [b'k', b'a', 0x01, rest @ ..] if rest.len() == 4 => k
                .art_releases
                .get(&u32::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::art_release),
            [b'k', b'a', 0x02, rest @ ..] if rest.len() == 8 => {
                let rel = u32::from_be_bytes(rest[..4].try_into().ok()?);
                let ser = u32::from_be_bytes(rest[4..].try_into().ok()?);
                k.art_tokens.get(&(rel, ser)).map(kcodec::art_token)
            }
            [b'k', b'a', 0x04, rest @ ..] if rest.len() == 4 => k
                .art_release_scripts
                .get(&u32::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::art_release_script),
            [b'k', b'a', 0x05, rest @ ..] if rest.len() == 8 => {
                let rel = u32::from_be_bytes(rest[..4].try_into().ok()?);
                let idx = u32::from_be_bytes(rest[4..].try_into().ok()?);
                k.art_release_script_chunks.get(&(rel, idx)).cloned()
            }
            [b'k', b'a', 0x06, rest @ ..] if rest.len() == 4 => k
                .art_dependencies
                .get(&u32::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::art_dependency),
            [b'k', b'a', 0x07, rest @ ..] if rest.len() == 8 => {
                let dep_id = u32::from_be_bytes(rest[..4].try_into().ok()?);
                let idx = u32::from_be_bytes(rest[4..].try_into().ok()?);
                k.art_dep_chunks.get(&(dep_id, idx)).cloned()
            }
            [b'k', b's', rest @ ..] => k.stakes.get(&account(rest)?).map(kcodec::stake),
            [b'k', b'm', rest @ ..] if rest.len() == 40 => {
                let epoch = u64::from_be_bytes(rest[..8].try_into().ok()?);
                k.shares
                    .get(&(epoch, account(&rest[8..])?))
                    .map(kcodec::share)
            }
            [b'k', b'h', tier, rest @ ..] if rest.len() == 40 => {
                let lobby = Lobby {
                    tier: *tier,
                    room: u64::from_be_bytes(rest[..8].try_into().ok()?),
                };
                k.holds
                    .get(&(lobby, account(&rest[8..])?))
                    .map(kcodec::hold)
            }
            [b'k', b't', rest @ ..] => k
                .tables
                .get(&TableId(u64::from_be_bytes(rest.try_into().ok()?)))
                .map(kcodec::table),
            [b'k', b'e', rest @ ..] => k.sessions.get(&account(rest)?).map(kcodec::session),
            [b'k', b'w', rest @ ..] => k.waiting.get(&account(rest)?).map(kcodec::waiting),
            [b'k', b'f'] => k.params.forward.on().then(|| kcodec::forward(k)),
            [b'k', b'p', rest @ ..] => k.positions.get(&account(rest)?).map(kcodec::position),
            [b'k', b'z', rest @ ..] => k
                .settled
                .get(&u32::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::settled),
            [b'k', b'Q', rest @ ..] => k
                .fwd_queue
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::house_queued),
            [b'k', b'O', rest @ ..] => k
                .fwd_obligations
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::fwd_obligation),
            [b'k', b'k', rest @ ..] => k.keys.get(&account(rest)?).map(kcodec::keys),
            [b'k', b'r', kind, rest @ ..] => {
                let r = &k.revenue;
                let map = match kind {
                    0 => &r.played_today,
                    1 => &r.played_closed,
                    _ => return None,
                };
                map.get(&account(rest)?).map(|v| v.to_be_bytes().to_vec())
            }
            [b'k', b'g'] => Some(kcodec::globals(k)),
            [b'k', b'G'] => Some(kcodec::mm_guard(&k.mm_guard)),
            [b'k', b'b'] => Some(kcodec::house_bank(&k.house)),
            [b'k', b'q', rest @ ..] => k
                .house_rounds
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::house_round),
            [b'k', b'j', rest @ ..] => k
                .house_shared
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::house_shared),
            [b'k', b'x', rest @ ..] => k
                .house_queue
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(kcodec::house_queued),
            [b'k', b'o', rest @ ..] => k
                .house_tables
                .get(&mine_kernel::GameId(u32::from_be_bytes(
                    rest.try_into().ok()?,
                )))
                .map(kcodec::house_exposure),
            [b'k', b'c', rest @ ..] => k.house_edge.get(&account(rest)?).map(kcodec::edge_account),
            [b'k', b'n', rest @ ..] => k
                .house_pending
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(|v| kcodec::amount_leaf(*v)),
            [b'k', b'd', rest @ ..] => k
                .house_closes
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .map(|v| kcodec::amount_leaf(*v)),
            [b'k', b'y', rest @ ..] => k
                .house_pools
                .get(&mine_kernel::GameId(u32::from_be_bytes(
                    rest.try_into().ok()?,
                )))
                .map(kcodec::jackpot_pool),
            [b'k', b'v', rest @ ..] => k.house_days.get(&account(rest)?).map(kcodec::day_tally),
            [b'k', b'i'] => Some(kcodec::hearth(&k.hearth)),
            [b'k', b'l', rest @ ..] if rest.len() >= 5 => {
                let b = mine_kernel::BusinessId(u32::from_be_bytes(rest[..4].try_into().ok()?));
                let tail = &rest[5..];
                match rest[4] {
                    b'l' if tail.is_empty() => k.biz_pools.get(&b).map(kcodec::biz_pool),
                    b'o' if tail.len() == 8 => k
                        .biz_obligations
                        .get(&(b, u64::from_be_bytes(tail.try_into().ok()?)))
                        .map(kcodec::biz_obligation),
                    b'q' if tail.len() == 8 => k
                        .biz_queue
                        .get(&(b, u64::from_be_bytes(tail.try_into().ok()?)))
                        .map(kcodec::biz_queued),
                    b'c' if tail.len() == 8 => k
                        .biz_claims
                        .get(&(b, u64::from_be_bytes(tail.try_into().ok()?)))
                        .map(kcodec::biz_funded),
                    b'a' if tail.len() == 32 => k
                        .biz_accounts
                        .get(&(b, account(tail)?))
                        .map(kcodec::biz_holder),
                    b'n' if tail.len() == 8 => k
                        .biz_pending
                        .get(&(b, u64::from_be_bytes(tail.try_into().ok()?)))
                        .map(|v| kcodec::amount_leaf(*v)),
                    b'd' if tail.len() == 8 => k
                        .biz_closes
                        .get(&(b, u64::from_be_bytes(tail.try_into().ok()?)))
                        .map(|v| kcodec::amount_leaf(*v)),
                    b'p' if tail.len() == 4 => k
                        .biz_products
                        .get(&(
                            b,
                            mine_kernel::ProductId(u32::from_be_bytes(tail.try_into().ok()?)),
                        ))
                        .map(kcodec::biz_product),
                    b'x' if tail.len() == 4 => k
                        .biz_exposure
                        .get(&(
                            b,
                            mine_kernel::ProductId(u32::from_be_bytes(tail.try_into().ok()?)),
                        ))
                        .map(|v| kcodec::amount_leaf(*v)),
                    b'y' if tail.len() == 33 => k
                        .biz_payables
                        .get(&(
                            b,
                            mine_kernel::biz::PayeeRef {
                                kind: tail[0],
                                id: tail[1..].try_into().ok()?,
                            },
                        ))
                        .map(|v| kcodec::amount_leaf(*v)),
                    b'r' if tail.len() == 12 => k
                        .biz_receipts
                        .get(&mine_kernel::biz::ReceiptKey {
                            business: b,
                            product: mine_kernel::ProductId(u32::from_be_bytes(
                                tail[..4].try_into().ok()?,
                            )),
                            activity: u64::from_be_bytes(tail[4..].try_into().ok()?),
                        })
                        .map(kcodec::biz_receipt),
                    b'w' if tail.len() == 12 => k
                        .biz_windows
                        .get(&(
                            b,
                            mine_kernel::ProductId(u32::from_be_bytes(tail[..4].try_into().ok()?)),
                            u64::from_be_bytes(tail[4..].try_into().ok()?),
                        ))
                        .map(|v| kcodec::amount_leaf(*v)),
                    b'm' if tail.len() == 12 => k
                        .biz_matches
                        .get(&(
                            b,
                            mine_kernel::ProductId(u32::from_be_bytes(tail[..4].try_into().ok()?)),
                            u64::from_be_bytes(tail[4..].try_into().ok()?),
                        ))
                        .map(kcodec::biz_match),
                    _ => None,
                }
            }
            [b'k', b'S', rest @ ..] if rest.len() >= 6 => {
                let asset = match rest[0] {
                    0 if rest[1..5] == [0; 4] => mine_kernel::SpotAsset::Edge,
                    1 => mine_kernel::SpotAsset::Biz(mine_kernel::BusinessId(u32::from_be_bytes(
                        rest[1..5].try_into().ok()?,
                    ))),
                    _ => return None,
                };
                let tail = &rest[6..];
                match rest[5] {
                    b'p' if tail.is_empty() => k.spot_pools.get(&asset).map(kcodec::spot_pool),
                    b'l' if tail.len() == 32 => k
                        .spot_lp
                        .get(&(asset, account(tail)?))
                        .map(|v| kcodec::amount_leaf(*v)),
                    b'o' if tail.len() == 32 => k
                        .spot_limits
                        .get(&(asset, account(tail)?))
                        .map(kcodec::spot_limit),
                    _ => None,
                }
            }
            [b'k', b'u', kind, rest @ ..] => match (kind, rest.len()) {
                (b'm', 4) => k
                    .perp_markets
                    .get(&mine_kernel::ProductId(u32::from_be_bytes(
                        rest.try_into().ok()?,
                    )))
                    .map(kcodec::perp_market),
                (b'p', 12) => k
                    .perp_positions
                    .get(&(
                        mine_kernel::BusinessId(u32::from_be_bytes(rest[..4].try_into().ok()?)),
                        u64::from_be_bytes(rest[4..].try_into().ok()?),
                    ))
                    .map(kcodec::perp_position),
                (b'i', 33) => {
                    let bound = u128::from_be_bytes(rest[9..25].try_into().ok()?);
                    k.perp_open
                        .get(&(
                            mine_kernel::ProductId(u32::from_be_bytes(rest[..4].try_into().ok()?)),
                            u32::from_be_bytes(rest[4..8].try_into().ok()?),
                            rest[8],
                            bound,
                            u64::from_be_bytes(rest[25..].try_into().ok()?),
                        ))
                        .map(kcodec::perp_open)
                }
                _ => None,
            },
            [b'B', rest @ ..] => self.houses.leaf(rest),
            [b'T', rest @ ..] => self.tables.leaf(rest),
            [b'R'] => Some(self.registry.encode()),
            [b'C'] => self.ceremony.as_ref().map(Ceremony::encode),
            [b'S'] => Some(self.seeds_leaf()),
            [b'H'] => Some(self.head_leaf()),
            [b'O', rest @ ..] => self
                .outputs
                .get(&u64::from_be_bytes(rest.try_into().ok()?))
                .cloned(),
            [b'M', ..] => self.mining.leaf(key),
            _ => None,
        }
    }

    /// A leaf with the proof that it is, or is not, under the state root.
    pub fn prove(&self, key: &[u8]) -> (Option<Vec<u8>>, Proof) {
        (self.leaf(key), self.tree.prove(key))
    }

    /// Bring the tree up to date with what changed since `before`, hashing only changed leaves.
    ///
    /// The kernel names its own: `changed` is what `apply_tracked` returned for the block, exactly
    /// the kernel's leaves whose value is not what it was. Nothing of the kernel's state is walked.
    fn update_root(&mut self, before: &Chain, changed: &[KernelKey]) {
        let seeds_leaf = (self.seeds != before.seeds).then(|| self.seeds_leaf());
        let head_leaf = self.head_leaf();
        let tree = &mut self.tree;
        for key in changed {
            tree.set(&kernel_key(key), kernel_leaf(&self.kernel, key).as_deref());
        }
        for key in self.tables.take_dirty() {
            tree.set(&key2(b"T", &key), self.tables.leaf(&key).as_deref());
        }
        for key in self.mining.take_dirty() {
            tree.set(&key, self.mining.leaf(&key).as_deref());
        }
        for key in self.houses.take_dirty() {
            tree.set(&house_key(&key), self.houses.leaf(&key).as_deref());
        }
        if self.registry != before.registry {
            tree.set(b"R", Some(&self.registry.encode()));
        }
        if self.ceremony != before.ceremony {
            tree.set(
                b"C",
                self.ceremony.as_ref().map(Ceremony::encode).as_deref(),
            );
        }
        if let Some(leaf) = seeds_leaf {
            tree.set(b"S", Some(&leaf));
        }
        tree.set(b"H", Some(&head_leaf));
        diff(&before.outputs, &self.outputs, |term, o| {
            tree.set(&key2(b"O", &term.to_be_bytes()), o.map(|o| o.as_slice()))
        });
        self.root = self.tree.root();
    }

    /// Whether an account has yet to pass an hour's check: the mining lane keeps a part of
    /// each minute's room for such accounts, and the kernel holds their shares until they do.
    fn newcomer(&self, account: &Key) -> bool {
        !self
            .kernel
            .accounts
            .get(&AccountId(*account))
            .is_some_and(|a| a.checked > 0)
    }

    /// Whether a call that is not always in order could be carried out on this state, by
    /// everything that is cheap to check. Other calls are not this rule's and pass. A
    /// validator asks it before it takes such a transaction into its mempool and again
    /// before it puts one in a block, so that nobody fills a lane with transactions
    /// execution will refuse.
    ///
    /// - **A notice** comes from a place the project holds, at the stages Home and Spread.
    ///   From the shared key on it needs the places' vote, which is not built.
    /// - **A claim** is for a minute that is open, from an account that has not claimed it,
    ///   inside the minute's room.
    /// - **An answer** is for an hour being proven and an account not yet answered for, names
    ///   exactly the account's lot, and each result is the one the claim committed to.
    /// - **A first check** is for an account that has never passed a check, names the first
    ///   minute it claimed once that minute's list is fixed, and carries the committed result.
    /// - **A beacon** is for the hour whose beacon is due.
    ///
    /// The proofs of an answer and of a beacon are not checked here: [`Chain::admits`] does.
    /// No transaction states who mined or who passed a check: those follow from the claims
    /// and the answers, and execution makes them (`mining.rs`).
    pub fn sendable(&self, signer: &Key, call: &Call) -> Result<(), &'static str> {
        let rules = &self.config.node;
        match call {
            Call::Notice { .. } => {
                let Some(place) = self.place_of(signer) else {
                    return Err("node/not-seated");
                };
                if self.registry.holder(place) != Holder::Project {
                    return Err("node/not-a-project-place");
                }
                if !matches!(self.registry.stage, Stage::Home | Stage::Spread) {
                    return Err("node/notice-needs-a-vote");
                }
                Ok(())
            }
            Call::Claim { minute, .. } => self.mining.claimable(
                &Clock::of(&self.kernel.params),
                rules,
                &Claimed {
                    account: signer,
                    minute: *minute,
                    newcomer: self.newcomer(signer),
                },
                self.head.time_ms,
            ),
            Call::Answer {
                hour,
                account,
                proven,
            } => self.mining.answerable(rules, *hour, account, proven),
            Call::First {
                account,
                minute,
                output,
                ..
            } => self.mining.first_answerable(
                &Clock::of(&self.kernel.params),
                account,
                *minute,
                output,
                self.newcomer(account),
            ),
            Call::Beacon { hour, .. } => self
                .mining
                .due(&self.config.chain_id)
                .filter(|due| due.hour == *hour)
                .map(|_| ())
                .ok_or("mining/no-beacon-due"),
            _ => Ok(()),
        }
    }

    /// Whether a validator takes an uncounted transaction into its mempool on this state:
    /// [`Chain::sendable`], and the proofs an answer or a beacon carries. A proof is checked
    /// here once, so that a transaction whose proof fails never takes room in a block.
    pub fn admits(&self, signer: &Key, call: &Call) -> Result<(), &'static str> {
        self.sendable(signer, call)?;
        let (chain, rules) = (&self.config.chain_id, &self.config.node);
        match call {
            Call::Answer {
                hour,
                account,
                proven,
            } => self.mining.verify_answer(
                chain,
                &Clock::of(&self.kernel.params),
                rules,
                *hour,
                account,
                proven,
            ),
            Call::First {
                account,
                minute,
                output,
                proof,
            } => self.mining.verify_first(
                chain,
                &Clock::of(&self.kernel.params),
                rules,
                account,
                *minute,
                output,
                proof,
                self.newcomer(account),
            ),
            Call::Beacon {
                hour,
                output,
                proof,
            } => self
                .mining
                .beacon_of(chain, rules, *hour, output, proof)
                .map(|_| ()),
            _ => Ok(()),
        }
    }

    fn place_of(&self, operator: &Key) -> Option<u8> {
        self.registry
            .places
            .iter()
            .position(|p| p.as_ref() == Some(operator))
            .map(|p| p as u8)
    }

    /// Take the registry's events: a place that changed hands is queued for the kernel.
    fn absorb(&mut self, events: Vec<RegEvent>, notes: &mut Vec<Note>) {
        for event in events {
            if let RegEvent::PlaceSet { place, holder } = &event {
                self.queued.push(ChainInput::SetPlace {
                    index: *place,
                    holder: place_holder(*holder),
                });
            }
            notes.push(Note::Registry(event));
        }
    }

    fn dealer_log(
        &mut self,
        signer: &Key,
        round: u64,
        log: &[u8],
        rctx: RegCtx,
        notes: &mut Vec<Note>,
    ) -> Result<(), String> {
        let Some(c) = self.ceremony.as_ref().filter(|c| c.round == round) else {
            return Err("node/no-ceremony".into());
        };
        if !c.dealers.contains(signer) {
            return Err("node/not-a-dealer".into());
        }
        let info = self.info_of(c).ok_or("node/no-ceremony")?;
        let checked = dkg::decode_log(log).and_then(|signed| signed.check(&info));
        let Some((dealer, _)) = checked else {
            return Err("node/bad-dealer-log".into());
        };
        if crate::types::key_of(&dealer) != *signer {
            return Err("node/bad-dealer-log".into());
        }
        match c.logs.get(signer) {
            None => {
                let c = self.ceremony.as_mut().expect("the ceremony is open");
                c.logs.insert(*signer, log.to_vec());
                Ok(())
            }
            Some(first) if first.as_slice() == log => Err("node/log-already-in".into()),
            Some(_) => {
                // Two different signed logs for one round: removal by rule (Validators 6.1).
                if let Ok(events) = self
                    .registry
                    .apply(rctx, Input::Slash { operator: *signer })
                {
                    self.absorb(events, notes);
                }
                Err("node/log-already-in".into())
            }
        }
    }

    /// Open a ceremony the registry says is due, or conclude the open one.
    fn ceremony_step(&mut self, rctx: RegCtx, notes: &mut Vec<Note>) {
        let rules = self.config.node;
        if let Some(c) = &self.ceremony {
            if c.logs.len() < c.dealers.len() && rctx.height < c.deadline {
                return;
            }
            let c = self.ceremony.take().expect("just seen");
            let observed = self.info_of(&c).map(|info| dkg::conclude(&info, &c.logs));
            let output = observed.as_ref().and_then(|o| o.output.clone());
            let outcome = CeremonyOutcome {
                round: c.round,
                kind: c.kind,
                ok: output.is_some(),
                new_set: c.players.clone(),
                new_key: output
                    .as_ref()
                    .map(|o| dkg::group_key(o.public()))
                    .unwrap_or_default(),
                takeover_height: rctx.height + rules.takeover_blocks,
                reveals: observed.map(|o| o.reveals).unwrap_or_default(),
            };
            notes.push(Note::CeremonyClosed {
                round: c.round,
                ok: outcome.ok,
                logs: c.logs.len(),
            });
            if let Ok(events) = self.registry.apply(rctx, Input::Ceremony(outcome)) {
                let began = events.iter().find_map(|e| match e {
                    RegEvent::TermBegan { number, .. } => Some(*number),
                    _ => None,
                });
                if let (Some(number), Some(output)) = (began, output) {
                    self.outputs.insert(number, output.encode().to_vec());
                }
                self.absorb(events, notes);
            }
            return;
        }
        // No ceremony opens while a term waits to begin or its handoff is not yet stored.
        let latest = self.registry.term();
        if latest.start_height > rctx.height || (latest.number > 0 && latest.handoff.is_none()) {
            return;
        }
        let Some(plan) = self.registry.plan(rctx) else {
            return;
        };
        let dealers = match plan.kind {
            Kind::Rekey => plan.set.clone(),
            Kind::Reshare => self.registry.seated(),
            Kind::Rehearsal => return,
        };
        let deadline = rctx.height + rules.ceremony_blocks;
        notes.push(Note::CeremonyOpened {
            round: plan.round,
            deadline,
        });
        self.ceremony = Some(Ceremony {
            round: plan.round,
            kind: plan.kind,
            dealers,
            players: plan.set,
            opened: rctx.height,
            deadline,
            logs: BTreeMap::new(),
        });
    }

    /// Run `block` on this state. The result is the state after it and what it did, or the
    /// reason the block is not a valid child of this state. The block's state root is not
    /// compared here: the caller compares it with [`Chain::root`] of the result, or sets it.
    pub fn execute(&self, block: &Block, checks: &dyn Checks) -> Result<(Chain, Outcome), String> {
        let head = self.head;
        if block.height != head.height + 1 {
            return Err(format!("height {} on {}", block.height, head.height));
        }
        let term = self.term_at(block.height);
        if block.term != term {
            return Err(format!("term {} where {term} is due", block.term));
        }
        let same_term = term == head.term;
        let views_follow = if same_term {
            block.view > head.view && block.parent_view == head.view
        } else {
            block.view >= 1 && block.parent_view == 0
        };
        if !views_follow {
            return Err("the views do not follow".into());
        }
        if block.timestamp < head.time_ms {
            return Err("time went back".into());
        }
        // The seeds: the count is checked against the gap of views before anything is built from
        // it, because the proposer chooses the view; then each seed's view is checked in turn.
        let first = if same_term { head.view + 1 } else { 1 };
        let own = u64::from(head.view >= 1);
        let carried = block.seeds.len() as u64;
        if carried < own || block.view - first != carried - own {
            return Err("the block does not carry the seeds it must".into());
        }
        let mut ids = block.seeds.iter().map(seed_id);
        let parents = (own == 1).then_some(SeedId {
            term: head.term,
            view: head.view,
        });
        let in_order = parents.is_none_or(|id| ids.next() == Some(id))
            && ids
                .zip(first..)
                .all(|(id, view)| id == SeedId { term, view });
        if !in_order {
            return Err("the block does not carry the seeds it must".into());
        }
        if !block.seeds.iter().all(|seed| checks.seed(seed)) {
            return Err("a seed is not its view's".into());
        }
        let params = &self.kernel.params;
        let lanes = |lane: Lane| block.txs.iter().filter(|tx| tx.call.lane() == lane).count();
        if lanes(Lane::General) > params.general_lane as usize
            || lanes(Lane::Play) > params.play_lane as usize
            || lanes(Lane::Chain) > CHAIN_LANE
            || lanes(Lane::Mining) > self.config.node.claims_per_block as usize
            || lanes(Lane::Answers) > self.config.node.answers_per_block as usize
            || block.txs.iter().map(Tx::passkey_checks).sum::<usize>()
                > self.config.node.passkeys_per_block as usize
            || block.txs.iter().filter(|tx| tx.is_poker_shuffle()).count()
                > self.config.node.poker_shuffles_per_block as usize
            || block.encode().len() > MAX_BLOCK_BYTES
        {
            return Err("a lane of the block is over its space".into());
        }
        if !block.txs.iter().all(|tx| checks.tx(tx)) {
            return Err("a transaction's signature is not its signer's".into());
        }
        // The leader is the one the library's round-robin gives the view: the participant at
        // (epoch + view) mod n in ascending key order. Only that validator is credited the turn.
        let set = &self.registry.term_at(block.height).set;
        let turn = (term.wrapping_add(block.view) % set.len().max(1) as u64) as usize;
        if set.get(turn) != Some(&block.leader) {
            return Err("the leader is not the leader of the view".into());
        }
        let leader_place = self.place_of(&block.leader);

        let mut next = self.clone();
        let rules = next.config.node;
        // This block is its term's last if the next term starts right after it.
        let last_of_term = next.registry.term().start_height == block.height + 1;
        let after = if last_of_term {
            SeedId {
                term: term + 1,
                view: 1,
            }
        } else {
            SeedId {
                term,
                view: block.view + 1,
            }
        };
        for seed in &block.seeds {
            next.seeds
                .insert(seed_id(seed), keccak256(&seed.signature.encode()));
        }
        while next.seeds.len() > SEEDS_KEPT {
            next.seeds.pop_first();
        }
        let day = params.day_of(params.epoch_at(block.timestamp));
        let rctx = RegCtx {
            height: block.height,
            day,
        };

        let mut items: Vec<Item> = std::mem::take(&mut next.queued)
            .into_iter()
            .map(Item::Chain)
            .collect();
        let mut out: Vec<TableEvent> = Vec::new();
        let mut notes: Vec<Note> = Vec::new();
        // Where each transaction's verdict comes from: an item of the kernel's, or decided here.
        let mut verdicts: Vec<Result<Option<usize>, String>> = Vec::with_capacity(block.txs.len());
        let mut entered: Vec<(usize, Lobby, AccountId, Commit, Option<GameId>)> = Vec::new();
        let mut plays: BTreeMap<Key, u32> = BTreeMap::new();
        // The accounts whose first check this block carries: one each, so that a copy of a
        // valid one under another signer costs no second proof check and no second place.
        let mut firsts: BTreeSet<Key> = BTreeSet::new();
        let delay = HashDelay {
            steps: rules.delay_steps,
        };
        {
            let ctx = Ctx {
                height: block.height,
                time_ms: block.timestamp,
                next: after,
                seeds: &next.seeds,
            };
            next.tables.begin(&next.kernel, &ctx, &mut items, &mut out);
            next.houses.begin(&next.kernel, &ctx, &mut items);
        }
        // Mining: the lists of the minutes this block closes and an hour's check whose time
        // has come, made from the claims and answers of earlier blocks. They go to the kernel
        // before any of this block's transactions, and no transaction can add to them.
        let clock = Clock::of(params);
        let newest = next.seeds.values().next_back().copied().unwrap_or_default();
        next.mining
            .begin(&clock, &rules, block.timestamp, &newest, &mut items);
        // The hour's beacon, if a transaction of this block lands it.
        let mut beacon: Option<Beacon> = None;
        for tx in &block.txs {
            let signer = AccountId(tx.signer);
            let tx_session = tx.session.map(AccountId);
            // A kernel transaction or a buy-in of a session key is the kernel's to judge, at its
            // place in the block. Anything else a session key signs moves no money, and is
            // judged here on the state the block builds on: so a key authorised in this block
            // plays and mines from the next, and one revoked in this block until its end.
            let kernels = matches!(
                tx.call,
                Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. } | Call::HouseBet(_)
            );
            let proved = tx.proved();
            let by = |tx: mine_kernel::Tx| match (tx_session, proved) {
                (Some(key), _) => Item::Session { key, tx },
                (None, Some((by, home))) => Item::Owner { by, home, tx },
                (None, None) => Item::Tx(tx),
            };
            // A transaction past the last height its signer gave it is refused before anything
            // of it counts: its nonce, its allowance and its call are as if it never came, so a
            // gateway that held it cannot land it late (the proofs and keys review, 2026-11-15).
            let verdict: Result<Option<usize>, String> = if !tx.live_at(block.height) {
                Err("node/expired".into())
            } else if !tx.call.counted() && tx.nonce != 0 {
                Err("node/nonce-not-zero".into())
            } else if let (false, Err(why)) = (kernels, self.may_sign(tx)) {
                Err(why)
            } else {
                match &tx.call {
                    Call::Kernel(TxBody::Enter { .. }) => Err("node/bare-enter".into()),
                    Call::Kernel(TxBody::HouseBet { .. }) => Err("node/bare-house-bet".into()),
                    Call::HouseBet(bet) => match next.houses.prepare(&signer, bet) {
                        Err(why) => Err(why.into()),
                        Ok(body) => {
                            items.push(by(mine_kernel::Tx {
                                signer,
                                nonce: tx.nonce,
                                body: body.clone(),
                            }));
                            let ctx = Ctx {
                                height: block.height,
                                time_ms: block.timestamp,
                                next: after,
                                seeds: &next.seeds,
                            };
                            let id: [u8; 32] = tx.id().as_ref().try_into().unwrap_or([0; 32]);
                            next.houses.placed(
                                items.len() - 1,
                                signer,
                                tx_session,
                                id,
                                bet,
                                &body,
                                &ctx,
                            );
                            Ok(Some(items.len() - 1))
                        }
                    },
                    Call::HouseAct(act) => {
                        let used = plays.entry(tx.signer).or_default();
                        *used += 1;
                        if *used > rules.play_per_account_per_block {
                            next.houses.refuse_ladder_act(&signer, act);
                            Err("node/play-quota".into())
                        } else {
                            let ctx = Ctx {
                                height: block.height,
                                time_ms: block.timestamp,
                                next: after,
                                seeds: &next.seeds,
                            };
                            match next.houses.act(&signer, tx_session, act, &ctx) {
                                Err(why) => Err(why.into()),
                                Ok(None) => Ok(None),
                                // A choice that adds to the stake (a double, a split): the
                                // kernel locks it from the round's own account, or refuses it
                                // and the round waits for another choice.
                                Ok(Some(input)) => {
                                    items.push(Item::Table(input));
                                    next.houses.raised(items.len() - 1, act.round);
                                    Ok(None)
                                }
                            }
                        }
                    }
                    // A gift of glow moves no money: the casino layer checks that both accounts
                    // are present at the game, and keeps it.
                    Call::HouseGlow(glow) => {
                        let used = plays.entry(tx.signer).or_default();
                        *used += 1;
                        if *used > rules.play_per_account_per_block {
                            Err("node/play-quota".into())
                        } else {
                            let ctx = Ctx {
                                height: block.height,
                                time_ms: block.timestamp,
                                next: after,
                                seeds: &next.seeds,
                            };
                            next.houses
                                .glow(&signer, glow, &ctx)
                                .map(|()| None)
                                .map_err(String::from)
                        }
                    }
                    // An owner is added only with its agreement, which the call that carries
                    // it had checked with the transaction's signature.
                    Call::Kernel(TxBody::AddOwner { .. }) => Err("node/bare-add-owner".into()),
                    Call::AddOwner { expires, .. } if *expires < block.height => {
                        Err("wallet/AcceptExpired".into())
                    }
                    Call::AddOwner { owner, .. } => {
                        items.push(by(mine_kernel::Tx {
                            signer,
                            nonce: tx.nonce,
                            body: TxBody::AddOwner { owner: *owner },
                        }));
                        Ok(Some(items.len() - 1))
                    }
                    Call::Kernel(body) => {
                        items.push(by(mine_kernel::Tx {
                            signer,
                            nonce: tx.nonce,
                            body: body.clone(),
                        }));
                        Ok(Some(items.len() - 1))
                    }
                    Call::Enter {
                        lobby,
                        commit,
                        pinned,
                        game,
                    } => {
                        if *pinned != next.config.rules_hash {
                            Err("node/pinned-other-rules".into())
                        } else {
                            let body = TxBody::Enter { lobby: *lobby };
                            items.push(by(mine_kernel::Tx {
                                signer,
                                nonce: tx.nonce,
                                body,
                            }));
                            entered.push((items.len() - 1, *lobby, signer, *commit, *game));
                            Ok(Some(items.len() - 1))
                        }
                    }
                    Call::Play(call) => {
                        let used = plays.entry(tx.signer).or_default();
                        *used += 1;
                        if *used > rules.play_per_account_per_block {
                            Err("node/play-quota".into())
                        } else {
                            next.tables
                                .play(&signer, call, &next.kernel, &mut items, &mut out)
                                .map(|()| None)
                                .map_err(table_refusal)
                        }
                    }
                    Call::Delay {
                        table,
                        round,
                        value,
                        proof,
                    } => {
                        let output = DelayOutput {
                            value: *value,
                            proof: proof.clone(),
                        };
                        next.tables
                            .delay_result(
                                *table,
                                *round,
                                &output,
                                &delay,
                                &next.kernel,
                                &mut items,
                                &mut out,
                            )
                            .map(|()| None)
                            .map_err(table_refusal)
                    }
                    Call::Register(_)
                    | Call::Update { .. }
                    | Call::Probe { .. }
                    | Call::Vote(_) => {
                        let (signer, nonce) = (tx.signer, tx.nonce);
                        let input = match tx.call.clone() {
                            Call::Register(info) => Input::Register {
                                signer,
                                nonce,
                                info,
                            },
                            Call::Update {
                                host,
                                country,
                                gateway,
                            } => Input::Update {
                                signer,
                                nonce,
                                host,
                                country,
                                gateway,
                            },
                            Call::Probe {
                                target,
                                up_bps,
                                rtt_ms,
                            } => Input::Probe {
                                signer,
                                nonce,
                                target,
                                up_bps,
                                rtt_ms,
                            },
                            Call::Vote(motion) => Input::Vote {
                                signer,
                                nonce,
                                motion,
                            },
                            _ => unreachable!("matched above"),
                        };
                        match next.registry.apply(rctx, input) {
                            Ok(events) => {
                                next.absorb(events, &mut notes);
                                Ok(None)
                            }
                            Err(r) => Err(format!("registry/{r:?}")),
                        }
                    }
                    // A claim that the signer did a minute's piece of work.
                    Call::Claim { minute, commitment } => next
                        .mining
                        .claim(
                            &clock,
                            &rules,
                            &Claimed {
                                account: &tx.signer,
                                minute: *minute,
                                newcomer: next.newcomer(&tx.signer),
                            },
                            commitment,
                            block.timestamp,
                        )
                        .map(|()| None)
                        .map_err(Into::into),
                    // The answer to an account's lot: its proofs are checked here.
                    Call::Answer {
                        hour,
                        account,
                        proven,
                    } => next
                        .mining
                        .answer(
                            &next.config.chain_id,
                            &clock,
                            &rules,
                            *hour,
                            account,
                            proven,
                        )
                        .map(|()| None)
                        .map_err(Into::into),
                    // A new account's first check: its proof is checked here, and the kernel
                    // lands its waiting share, or refuses (decision 138). One an account a block.
                    Call::First { account, .. } if firsts.contains(account) => {
                        Err("mining/first-already-in-block".into())
                    }
                    Call::First {
                        account,
                        minute,
                        output,
                        proof,
                    } => match next.mining.verify_first(
                        &next.config.chain_id,
                        &clock,
                        &rules,
                        account,
                        *minute,
                        output,
                        proof,
                        next.newcomer(account),
                    ) {
                        Ok(()) => {
                            firsts.insert(*account);
                            items.push(Item::FirstCheck(FirstCheck {
                                account: AccountId(*account),
                            }));
                            Ok(Some(items.len() - 1))
                        }
                        Err(why) => Err(why.into()),
                    },
                    // An hour's beacon. The kernel takes one a block.
                    Call::Beacon { .. } if beacon.is_some() => {
                        Err("mining/one-beacon-a-block".into())
                    }
                    Call::Beacon {
                        hour,
                        output,
                        proof,
                    } => next
                        .mining
                        .land(
                            &next.config.chain_id,
                            &rules,
                            *hour,
                            output,
                            proof,
                            block.timestamp,
                        )
                        .map(|value| {
                            beacon = Some(Beacon {
                                epoch: *hour,
                                value,
                            });
                            None
                        })
                        .map_err(Into::into),
                    // A notice of a parameter can move MINE, so who may send one is a rule of
                    // its own (`Chain::sendable`); the kernel then holds it to its notice.
                    Call::Notice { .. } if next.sendable(&tx.signer, &tx.call).is_err() => {
                        Err(next
                            .sendable(&tx.signer, &tx.call)
                            .err()
                            .unwrap_or_default()
                            .into())
                    }
                    Call::Notice { change, epoch } => {
                        let waits = next
                            .kernel
                            .notices
                            .iter()
                            .any(|n| n.change == *change && n.epoch == *epoch);
                        if waits {
                            Err("node/notice-already-waiting".into())
                        } else {
                            items.push(Item::Chain(ChainInput::Notice {
                                change: *change,
                                epoch: *epoch,
                            }));
                            Ok(Some(items.len() - 1))
                        }
                    }
                    Call::DealerLog { round, log } => next
                        .dealer_log(&tx.signer, *round, log, rctx, &mut notes)
                        .map(|()| None),
                    Call::Handoff(bytes) => match Handoff::decode(bytes) {
                        None => Err("node/bad-handoff".into()),
                        Some(handoff) => match next.registry.apply(rctx, Input::Handoff(handoff)) {
                            Ok(events) => {
                                next.absorb(events, &mut notes);
                                Ok(None)
                            }
                            Err(r) => Err(format!("registry/{r:?}")),
                        },
                    },
                }
            };
            verdicts.push(verdict);
        }
        {
            let ctx = Ctx {
                height: block.height,
                time_ms: block.timestamp,
                next: after,
                seeds: &next.seeds,
            };
            next.tables.end(&ctx, &mut out);
        }

        // Money: the kernel's apply, and nothing else.
        // The block's draw, for the forward's bank (`bank_draw`).
        let parent = SeedId {
            term: head.term,
            view: head.view,
        };
        let seed = bank_draw(
            &self.config.chain_id,
            next.kernel.forward.contract,
            block.height / params.forward.bank_blocks.max(1),
            parent,
            next.seeds.get(&parent),
        );
        let inputs = BlockInputs {
            height: block.height,
            time_ms: block.timestamp,
            beacon,
            seed,
            items,
        };
        let (effects, changed) = apply_tracked(&mut next.kernel, &inputs);
        // A debug build's kernel checked the block's invariants on the way out of `apply`; a
        // release build checks them here, where `self.kernel` is still the state the block was
        // applied to. The scan is the same order as the `next = self.clone()` above.
        #[cfg(not(debug_assertions))]
        if let Err(breach) =
            mine_kernel::invariants::check_block(&self.kernel, &next.kernel, &effects)
        {
            panic!(
                "kernel invariant broken at height {}: {breach:?}",
                block.height
            );
        }
        let mut refused: BTreeMap<usize, String> = BTreeMap::new();
        for effect in &effects {
            match effect {
                Effect::BlockRefused(why) => {
                    return Err(format!("the kernel refused the block: {why:?}"));
                }
                Effect::Refused { item, why } => {
                    refused.insert(*item as usize, format!("kernel/{why:?}"));
                }
                _ => {}
            }
        }
        let refused_at: BTreeSet<usize> = refused.keys().copied().collect();
        next.tables.after(&next.kernel, &refused_at);
        next.houses.after(
            &next.kernel,
            &refused_at,
            &effects,
            block.height,
            block.timestamp,
        );
        for (index, lobby, who, commit, game) in entered {
            if !refused.contains_key(&index) {
                next.tables
                    .entered_game(&next.kernel, lobby, who, commit, game);
            }
        }

        // The registry: the day, the leader turns, the ceremony.
        if next.kernel.day > next.registry.closed_day {
            let newest = next.seeds.values().next_back().copied();
            let beacon = if next.kernel.day.is_multiple_of(7) {
                newest
            } else {
                None
            };
            let ctx = RegCtx {
                height: block.height,
                day: next.kernel.day,
            };
            if let Ok(events) = next.registry.apply(ctx, Input::CloseDay { beacon }) {
                next.absorb(events, &mut notes);
            }
        }
        let set = next.registry.term_at(block.height).set.clone();
        for view in first..block.view {
            // The library's round-robin: the leader of a view is the participant at
            // (epoch + view) mod n, in ascending key order.
            let missed = set[((term + view) % set.len() as u64) as usize];
            if let Some(place) = next.place_of(&missed) {
                let _ = next.registry.apply(
                    rctx,
                    Input::LeaderTurn {
                        place,
                        taken: false,
                    },
                );
            }
        }
        if let Some(place) = leader_place {
            let _ = next
                .registry
                .apply(rctx, Input::LeaderTurn { place, taken: true });
        }
        next.ceremony_step(rctx, &mut notes);
        if last_of_term && next.registry.term().handoff.is_none() {
            return Err("the block that ends a term must leave the handoff stored".into());
        }

        next.head = Head {
            height: block.height,
            term,
            view: block.view,
            time_ms: block.timestamp,
        };
        next.update_root(self, &changed);

        let receipts = block
            .txs
            .iter()
            .zip(verdicts)
            .map(|(tx, verdict)| {
                let why = match verdict {
                    Ok(Some(index)) => refused.get(&index).cloned(),
                    Ok(None) => None,
                    Err(why) => Some(why),
                };
                Receipt {
                    id: tx.id(),
                    ok: why.is_none(),
                    why: why.unwrap_or_default(),
                }
            })
            .collect();
        notes.extend(out.into_iter().map(Note::Table));
        notes.extend(
            effects
                .into_iter()
                .filter(|e| !matches!(e, Effect::Refused { .. }))
                .map(Note::Kernel),
        );
        Ok((next, Outcome { receipts, notes }))
    }
}

fn revenue_key(kind: u8, id: &AccountId) -> Vec<u8> {
    let mut k = b"kr".to_vec();
    k.push(kind);
    k.extend_from_slice(&id.0);
    k
}
