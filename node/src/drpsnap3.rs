//! `DRPSNAP3` (`DRPSNAP-CANON`) canonical tagged-section snapshots, Keccak-256 `CSMT` proofs,
//! deterministic transient unwind, and zero-diff balance comparator (`docs/build/SNAPSHOT-AND-FORK.md`).
//!
//! Design guarantees:
//! 1. **Storage-engine independent:** encodes sorted `(key, value)` records across explicit
//!    tagged namespaces (`0x0100`–`0x0A0F`), independent of `Tree` or QMDB layout.
//! 2. **D-505b ART provenance preserved:** ART release script manifests (`0x0602`), script chunks
//!    (`0x0603`), and dependency bundles/chunks (`0x0604`) remain in consensus state and snapshots.
//! 3. **Compact `< 1 KB` balance proofs (`CSMT`):** 2-level domain-separated balanced Keccak-256
//!    Merkle tree over sorted namespace records and sorted namespaces.
//! 4. **Zero-diff regenesis:** `Mode 0 (LiveCheckpoint)` exports exact live state; `Mode 1
//!    (RegenesisCutUnwound)` strips transient `Vec<Fed>` replay logs and refunds resting orders
//!    and active game escrows with exact `0 wei` discrepancy.
use crate::codec::{Reader, Writer};
use mine_core::{keccak256, Hash};
use std::collections::BTreeMap;

/// Container magic for `DRPSNAP3`.
pub const DRPSNAP3_MAGIC: &[u8; 8] = b"DRPSNAP3";
/// Canonical container format version.
pub const CANON_FORMAT_VERSION: u16 = 3;

/// Canonical namespace identifiers (`SNAPSHOT-AND-FORK.md` §2.3).
pub mod ns {
    /// Accounts (`AccountId -> canonical Account`).
    pub const ACCOUNTS: u16 = 0x0100;
    /// Rule accounts (`rule[0..14]`).
    pub const RULE_ACCOUNTS: u16 = 0x0101;
    /// Supply & issuance globals.
    pub const SUPPLY_GLOBALS: u16 = 0x0102;
    /// Auth keyrings & passkey owners.
    pub const KEY_RINGS: u16 = 0x0103;

    /// Product token balances.
    pub const PRODUCT_BALANCES: u16 = 0x0200;
    /// Business pools & holder ledgers.
    pub const BIZ_POOLS: u16 = 0x0201;
    /// SPOT pools, MEME curve & holders.
    pub const AMM_AND_MEME: u16 = 0x0202;
    /// SPOT LP shares.
    pub const SPOT_LP: u16 = 0x0203;
    /// D-498 launch auctions.
    pub const LAUNCH_AUCTIONS: u16 = 0x0204;

    /// Staking / ve-locks.
    pub const STAKING_LOCKS: u16 = 0x0300;

    /// Native custody vaults (`kC`).
    pub const CUSTODY_VAULTS: u16 = 0x0400;
    /// Genesis custody beneficiaries.
    pub const CUSTODY_BENEFICIARIES: u16 = 0x0401;
    /// Public admin queue (`G`).
    pub const ADMIN_QUEUE: u16 = 0x0402;

    /// Settled FIFO payout queues & payables.
    pub const PAYOUT_QUEUES: u16 = 0x0500;
    /// Jackpots, Hearth, House/Forward banks.
    pub const BANKS_AND_HEARTH: u16 = 0x0501;
    /// Open PERP & NDF positions.
    pub const PERP_AND_NDF: u16 = 0x0502;
    /// Open ODDS markets & positions (H3 staged).
    pub const ODDS_MARKETS: u16 = 0x0503;
    /// Resting orders (`spot_limits`, `waiting`) — MUST be empty in Mode 1.
    pub const RESTING_ORDERS: u16 = 0x0504;
    /// Live game tables, holds, rounds — MUST be empty in Mode 1.
    pub const LIVE_GAMES: u16 = 0x0505;

    /// ART releases (`ka\x01`).
    pub const ART_RELEASES: u16 = 0x0600;
    /// ART tokens & burn bitmaps (`ka\x02`, `ka\x03`).
    pub const ART_TOKENS: u16 = 0x0601;
    /// ART release script manifests (`ka\x04`, retained per D-505b).
    pub const ART_SCRIPTS: u16 = 0x0602;
    /// ART release script chunks (`ka\x05`, retained per D-505b).
    pub const ART_SCRIPT_CHUNKS: u16 = 0x0603;
    /// ART dependencies & chunks (`ka\x06`, `ka\x07`, retained per D-505b).
    pub const ART_DEPENDENCIES: u16 = 0x0604;

    /// MYTH base card counts (H3 staged).
    pub const MYTH_BASE_CARDS: u16 = 0x0700;
    /// MYTH account leaves (H3 staged).
    pub const MYTH_ACCOUNTS: u16 = 0x0701;
    /// MYTH Gilded overlays (H3 staged).
    pub const MYTH_GILDED: u16 = 0x0702;
    /// MYTH packs (H3 staged).
    pub const MYTH_PACKS: u16 = 0x0703;
    /// MYTH provenance manifest root.
    pub const MYTH_PROVENANCE: u16 = 0x0704;

    /// Loss-claim airdrop config (`kL\x00`).
    pub const LOSS_CLAIM_CONFIG: u16 = 0x0801;
    /// Loss-claim nullifier bitset pages (`kL\x01`).
    pub const LOSS_CLAIM_NULLIFIERS: u16 = 0x0802;
    /// Faucet, storage deposits & newcomer state.
    pub const FAUCET_AND_RSD: u16 = 0x0803;

    /// Registered bridged assets & bridge config (`kX`).
    pub const BRIDGE_CONFIG: u16 = 0x0900;
    /// Bridged external asset balances (`kB`).
    pub const BRIDGED_BALANCES: u16 = 0x0901;

    /// Chain identity, fork lineage & metadata.
    pub const CHAIN_METADATA: u16 = 0x0A00;
    /// Validator registry & term handoffs.
    pub const VALIDATOR_REGISTRY: u16 = 0x0A01;
    /// Validator bonds (`kY`) & protocol guards.
    pub const BONDS_AND_GUARDS: u16 = 0x0A02;
    /// Raw opaque `Chain::state_bytes()` payload (Mode 0 live fast-sync & Mode 1 restored state).
    pub const FULL_STATE_BLOB: u16 = 0x0F00;
}

/// Snapshot operating mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SnapshotMode {
    /// Exact live checkpoint at finalized height `H`.
    LiveCheckpoint = 0,
    /// Deterministically unwound regenesis cut (zero transient orders/tables/`Vec<Fed>`).
    RegenesisCutUnwound = 1,
}

impl SnapshotMode {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::LiveCheckpoint),
            1 => Some(Self::RegenesisCutUnwound),
            _ => None,
        }
    }
}

/// Fixed 216-byte big-endian `DRPSNAP3` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// Snapshot mode (Live vs. RegenesisCutUnwound).
    pub mode: SnapshotMode,
    /// Container flags (0 = uncompressed canonical records).
    pub flags: u8,
    /// State schema version.
    pub schema_version: u32,
    /// Active consensus rules version.
    pub rules_version: u32,
    /// Fork epoch (0 at mainnet genesis; +1 per regenesis fork).
    pub fork_epoch: u32,
    /// Finalized block height `H`.
    pub height: u64,
    /// Validator term at `H`.
    pub term: u64,
    /// Simplex view at `H`.
    pub view: u64,
    /// Consensus timestamp (ms) at `H`.
    pub time_ms: u64,
    /// Source chain identifier.
    pub chain_id: Hash,
    /// Parent chain identifier (`[0; 32]` at genesis).
    pub parent_chain_id: Hash,
    /// Finalized block digest at `H`.
    pub block_hash: Hash,
    /// Live state root at `H`.
    pub live_state_root: Hash,
    /// 2-level Keccak-256 Canonical Snapshot Merkle Tree (`CSMT`) root.
    pub canonical_snapshot_root: Hash,
}

/// Conservation totals verified on export and import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConservationTotals {
    /// Total MINE across all accounts, rule accounts, escrows, and storage deposits (wei).
    pub total_mine_wei: u128,
    /// Total bridged USDC across L2 balances and pending withdrawals (micro-USDC).
    pub total_bridged_usdc: u128,
    /// Active ART edition count.
    pub art_active_count: u64,
    /// Active custody vault count.
    pub custody_vault_count: u64,
}

/// One canonical tagged section sorted strictly ascending by record key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Canonical namespace identifier (`ns::*`).
    pub ns_id: u16,
    /// Per-section encoding version.
    pub codec_ver: u16,
    /// Sorted `(key, value)` records.
    pub records: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Section {
    /// Create a new empty section for `ns_id`.
    #[must_use]
    pub fn new(ns_id: u16) -> Self {
        Self {
            ns_id,
            codec_ver: 1,
            records: BTreeMap::new(),
        }
    }

    /// Compute the Keccak-256 `CSMT` subtree root for this section.
    #[must_use]
    pub fn merkle_root(&self) -> Hash {
        let leaves: Vec<Hash> = self
            .records
            .iter()
            .map(|(k, v)| csmt_leaf_hash(self.ns_id, k, v))
            .collect();
        csmt_tree_root(&leaves)
    }

    /// Compute the namespace directory entry hash included in the top-level `CSMT`.
    #[must_use]
    pub fn ns_entry_hash(&self) -> Hash {
        csmt_ns_entry_hash(
            self.ns_id,
            self.codec_ver,
            self.records.len() as u64,
            &self.merkle_root(),
        )
    }
}

/// Complete `DRPSNAP3` canonical snapshot container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonSnapshot {
    /// Fixed header metadata & cryptographic roots.
    pub header: Header,
    /// Optional finality proof envelope (`block_bytes`, `bls_qc_bytes`, `handoff_chain_bytes`).
    pub block_bytes: Vec<u8>,
    /// Finality certificate bytes.
    pub bls_qc_bytes: Vec<u8>,
    /// Handoff chain bytes.
    pub handoff_chain_bytes: Vec<u8>,
    /// Conservation totals footer.
    pub totals: ConservationTotals,
    /// Tagged sections strictly ordered by `ns_id`.
    pub sections: BTreeMap<u16, Section>,
}

/// `< 1 KB` Keccak-256 Canonical Snapshot Merkle Tree (`CSMT`) inclusion proof for a single record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsmtProof {
    /// Namespace ID of the proven record.
    pub ns_id: u16,
    /// Section codec version.
    pub codec_ver: u16,
    /// Total records in this section.
    pub record_count: u64,
    /// Index of this record inside the sorted section.
    pub record_index: u64,
    /// Key bytes of the record.
    pub key: Vec<u8>,
    /// Canonical value bytes of the record.
    pub value: Vec<u8>,
    /// Sibling hashes from leaf up to `section_merkle_root`.
    pub record_siblings: Vec<Hash>,
    /// Index of this namespace inside the sorted namespace directory.
    pub ns_index: u64,
    /// Sibling hashes from `ns_entry_hash` up to `canonical_snapshot_root`.
    pub ns_siblings: Vec<Hash>,
}

/// Empty subtree sentinel `keccak256(b"DRPSNAP3/EMPTY")`.
#[must_use]
pub fn csmt_empty() -> Hash {
    keccak256(b"DRPSNAP3/EMPTY")
}

/// Domain-separated `CSMT` leaf hash (`0x00 || "DRPSNAP3/LEAF" || ns_id || key_len || key || keccak256(val)`).
#[must_use]
pub fn csmt_leaf_hash(ns_id: u16, key: &[u8], value: &[u8]) -> Hash {
    let val_hash = keccak256(value);
    let mut buf = Vec::with_capacity(1 + 13 + 2 + 4 + key.len() + 32);
    buf.push(0x00);
    buf.extend_from_slice(b"DRPSNAP3/LEAF");
    buf.extend_from_slice(&ns_id.to_be_bytes());
    buf.extend_from_slice(&(key.len() as u32).to_be_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&val_hash);
    keccak256(&buf)
}

/// Domain-separated `CSMT` internal node hash (`0x01 || "DRPSNAP3/NODE" || left || right`).
#[must_use]
pub fn csmt_node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut buf = [0u8; 1 + 13 + 64];
    buf[0] = 0x01;
    buf[1..14].copy_from_slice(b"DRPSNAP3/NODE");
    buf[14..46].copy_from_slice(left);
    buf[46..78].copy_from_slice(right);
    keccak256(&buf)
}

/// Domain-separated `CSMT` namespace entry hash (`0x02 || "DRPSNAP3/NS" || ns_id || codec_ver || count || root`).
#[must_use]
pub fn csmt_ns_entry_hash(
    ns_id: u16,
    codec_ver: u16,
    record_count: u64,
    section_root: &Hash,
) -> Hash {
    let mut buf = [0u8; 1 + 11 + 2 + 2 + 8 + 32];
    buf[0] = 0x02;
    buf[1..12].copy_from_slice(b"DRPSNAP3/NS");
    buf[12..14].copy_from_slice(&ns_id.to_be_bytes());
    buf[14..16].copy_from_slice(&codec_ver.to_be_bytes());
    buf[16..24].copy_from_slice(&record_count.to_be_bytes());
    buf[24..56].copy_from_slice(section_root);
    keccak256(&buf)
}

/// Compute balanced binary Merkle root over `leaves`, padded to next power of 2 with [`csmt_empty`].
#[must_use]
pub fn csmt_tree_root(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return csmt_empty();
    }
    let width = leaves.len().next_power_of_two();
    let empty = csmt_empty();
    let mut level = Vec::with_capacity(width);
    level.extend_from_slice(leaves);
    level.resize(width, empty);
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len() / 2);
        for pair in level.chunks_exact(2) {
            next.push(csmt_node_hash(&pair[0], &pair[1]));
        }
        level = next;
    }
    level[0]
}

fn csmt_siblings(leaves: &[Hash], index: usize) -> Vec<Hash> {
    if leaves.len() <= 1 {
        return Vec::new();
    }
    let width = leaves.len().next_power_of_two();
    let empty = csmt_empty();
    let mut level = Vec::with_capacity(width);
    level.extend_from_slice(leaves);
    level.resize(width, empty);
    let mut idx = index;
    let mut siblings = Vec::new();
    while level.len() > 1 {
        siblings.push(level[idx ^ 1]);
        let mut next = Vec::with_capacity(level.len() / 2);
        for pair in level.chunks_exact(2) {
            next.push(csmt_node_hash(&pair[0], &pair[1]));
        }
        level = next;
        idx /= 2;
    }
    siblings
}

fn fold_merkle(mut hash: Hash, mut index: u64, siblings: &[Hash]) -> Hash {
    for sib in siblings {
        hash = if index.is_multiple_of(2) {
            csmt_node_hash(&hash, sib)
        } else {
            csmt_node_hash(sib, &hash)
        };
        index /= 2;
    }
    hash
}

impl CsmtProof {
    /// Verify this inclusion proof against a trusted `canonical_snapshot_root`.
    #[must_use]
    pub fn verify(&self, canonical_snapshot_root: &Hash) -> bool {
        let leaf = csmt_leaf_hash(self.ns_id, &self.key, &self.value);
        let section_root = fold_merkle(leaf, self.record_index, &self.record_siblings);
        let ns_entry =
            csmt_ns_entry_hash(self.ns_id, self.codec_ver, self.record_count, &section_root);
        let root = fold_merkle(ns_entry, self.ns_index, &self.ns_siblings);
        root == *canonical_snapshot_root
    }

    /// Encode this proof to compact binary bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u16(self.ns_id);
        w.u16(self.codec_ver);
        w.u64(self.record_count);
        w.u64(self.record_index);
        w.bytes(&self.key);
        w.bytes(&self.value);
        w.count(self.record_siblings.len());
        for s in &self.record_siblings {
            w.fixed(s);
        }
        w.u64(self.ns_index);
        w.count(self.ns_siblings.len());
        for s in &self.ns_siblings {
            w.fixed(s);
        }
        w.0
    }

    /// Decode a binary `CSMT` proof.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let ns_id = r.u16()?;
        let codec_ver = r.u16()?;
        let record_count = r.u64()?;
        let record_index = r.u64()?;
        let key = r.bytes()?.to_vec();
        let value = r.bytes()?.to_vec();
        let n_rec = r.count_of(32)?;
        let mut record_siblings = Vec::with_capacity(n_rec);
        for _ in 0..n_rec {
            record_siblings.push(r.arr()?);
        }
        let ns_index = r.u64()?;
        let n_ns = r.count_of(32)?;
        let mut ns_siblings = Vec::with_capacity(n_ns);
        for _ in 0..n_ns {
            ns_siblings.push(r.arr()?);
        }
        r.done().then_some(Self {
            ns_id,
            codec_ver,
            record_count,
            record_index,
            key,
            value,
            record_siblings,
            ns_index,
            ns_siblings,
        })
    }
}

/// Difference found between two canonical snapshots when running `snapshot-diff`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Namespace ID where a mismatch occurred.
    pub ns_id: u16,
    /// Key bytes that differed (empty for totals mismatch).
    pub key: Vec<u8>,
    /// Description of the discrepancy.
    pub reason: String,
}

impl CanonSnapshot {
    /// Recompute the 2-level Keccak-256 `canonical_snapshot_root` across all declared sections.
    #[must_use]
    pub fn compute_csmt_root(&self) -> Hash {
        let ns_entries: Vec<Hash> = self.sections.values().map(Section::ns_entry_hash).collect();
        csmt_tree_root(&ns_entries)
    }

    /// Seal `header.canonical_snapshot_root` to match `sections`.
    pub fn seal_root(&mut self) {
        self.header.canonical_snapshot_root = self.compute_csmt_root();
    }

    /// Generate a compact `< 1 KB` `CSMT` inclusion proof for `(ns_id, key)`.
    #[must_use]
    pub fn prove(&self, ns_id: u16, key: &[u8]) -> Option<CsmtProof> {
        let (ns_index, section) = self
            .sections
            .values()
            .enumerate()
            .find(|(_, s)| s.ns_id == ns_id)?;
        let mut record_index = None;
        let mut value = None;
        let mut leaves = Vec::with_capacity(section.records.len());
        for (i, (k, v)) in section.records.iter().enumerate() {
            leaves.push(csmt_leaf_hash(ns_id, k, v));
            if k.as_slice() == key {
                record_index = Some(i);
                value = Some(v.clone());
            }
        }
        let record_index = record_index?;
        let value = value?;
        let record_siblings = csmt_siblings(&leaves, record_index);
        let ns_entries: Vec<Hash> = self.sections.values().map(Section::ns_entry_hash).collect();
        let ns_siblings = csmt_siblings(&ns_entries, ns_index);
        Some(CsmtProof {
            ns_id,
            codec_ver: section.codec_ver,
            record_count: section.records.len() as u64,
            record_index: record_index as u64,
            key: key.to_vec(),
            value,
            record_siblings,
            ns_index: ns_index as u64,
            ns_siblings,
        })
    }

    /// Encode this canonical snapshot into `DRPSNAP3` binary wire format.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        // Fixed 216-byte header.
        w.fixed(DRPSNAP3_MAGIC);
        w.u16(CANON_FORMAT_VERSION);
        w.u8(self.header.mode as u8);
        w.u8(self.header.flags);
        w.u32(self.header.schema_version);
        w.u32(self.header.rules_version);
        w.u32(self.header.fork_epoch);
        w.u64(self.header.height);
        w.u64(self.header.term);
        w.u64(self.header.view);
        w.u64(self.header.time_ms);
        w.fixed(&self.header.chain_id);
        w.fixed(&self.header.parent_chain_id);
        w.fixed(&self.header.block_hash);
        w.fixed(&self.header.live_state_root);
        w.fixed(&self.header.canonical_snapshot_root);
        w.u16(self.sections.len() as u16);
        w.fixed(&[0u8; 2]);

        // Finality proof envelope.
        w.bytes(&self.block_bytes);
        w.bytes(&self.bls_qc_bytes);
        w.bytes(&self.handoff_chain_bytes);

        // Conservation totals footer.
        w.u128(self.totals.total_mine_wei);
        w.u128(self.totals.total_bridged_usdc);
        w.u64(self.totals.art_active_count);
        w.u64(self.totals.custody_vault_count);

        // Tagged section directory + payloads.
        for sec in self.sections.values() {
            let mut body = Writer::default();
            for (k, v) in &sec.records {
                body.bytes(k);
                body.bytes(v);
            }
            let body_root = sec.merkle_root();
            let body_hash = keccak256(&body.0);
            w.u16(sec.ns_id);
            w.u16(sec.codec_ver);
            w.u64(sec.records.len() as u64);
            w.fixed(&body_root);
            w.fixed(&body_hash);
            w.bytes(&body.0);
        }
        w.0
    }

    /// Decode a `DRPSNAP3` container and verify every section hash and the `CSMT` root.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        if r.fixed(8)? != DRPSNAP3_MAGIC {
            return None;
        }
        if r.u16()? != CANON_FORMAT_VERSION {
            return None;
        }
        let mode = SnapshotMode::from_u8(r.u8()?)?;
        let flags = r.u8()?;
        let schema_version = r.u32()?;
        let rules_version = r.u32()?;
        let fork_epoch = r.u32()?;
        let height = r.u64()?;
        let term = r.u64()?;
        let view = r.u64()?;
        let time_ms = r.u64()?;
        let chain_id = r.arr()?;
        let parent_chain_id = r.arr()?;
        let block_hash = r.arr()?;
        let live_state_root = r.arr()?;
        let canonical_snapshot_root = r.arr()?;
        let section_count = r.u16()? as usize;
        if r.fixed(2)? != [0u8; 2] {
            return None;
        }

        let block_bytes = r.bytes()?.to_vec();
        let bls_qc_bytes = r.bytes()?.to_vec();
        let handoff_chain_bytes = r.bytes()?.to_vec();

        let totals = ConservationTotals {
            total_mine_wei: r.u128()?,
            total_bridged_usdc: r.u128()?,
            art_active_count: r.u64()?,
            custody_vault_count: r.u64()?,
        };

        let mut sections = BTreeMap::new();
        let mut prev_ns: Option<u16> = None;
        for _ in 0..section_count {
            let ns_id = r.u16()?;
            if prev_ns.is_some_and(|p| ns_id <= p) {
                return None;
            }
            prev_ns = Some(ns_id);
            let codec_ver = r.u16()?;
            let record_count = r.u64()? as usize;
            let expected_root: Hash = r.arr()?;
            let expected_body_hash: Hash = r.arr()?;
            let body = r.bytes()?;
            if keccak256(body) != expected_body_hash {
                return None;
            }
            let mut br = Reader::new(body);
            let mut records = BTreeMap::new();
            let mut prev_key: Option<Vec<u8>> = None;
            for _ in 0..record_count {
                let k = br.bytes()?.to_vec();
                if prev_key.as_ref().is_some_and(|pk| &k <= pk) {
                    return None;
                }
                let v = br.bytes()?.to_vec();
                prev_key = Some(k.clone());
                records.insert(k, v);
            }
            if !br.done() {
                return None;
            }
            let sec = Section {
                ns_id,
                codec_ver,
                records,
            };
            if sec.merkle_root() != expected_root {
                return None;
            }
            sections.insert(ns_id, sec);
        }
        if !r.done() {
            return None;
        }
        let snap = Self {
            header: Header {
                mode,
                flags,
                schema_version,
                rules_version,
                fork_epoch,
                height,
                term,
                view,
                time_ms,
                chain_id,
                parent_chain_id,
                block_hash,
                live_state_root,
                canonical_snapshot_root,
            },
            block_bytes,
            bls_qc_bytes,
            handoff_chain_bytes,
            totals,
            sections,
        };
        (snap.compute_csmt_root() == snap.header.canonical_snapshot_root).then_some(snap)
    }

    /// Compare all value/provenance namespaces (excluding ephemeral `0x0F00` and metadata `0x0A00`)
    /// between `expected` and `actual`. Returns an empty `Vec` iff there is exact `0`-unit diff.
    #[must_use]
    pub fn diff_balances(expected: &Self, actual: &Self) -> Vec<SnapshotDiff> {
        let mut diffs = Vec::new();
        if expected.totals != actual.totals {
            diffs.push(SnapshotDiff {
                ns_id: 0,
                key: Vec::new(),
                reason: format!(
                    "conservation totals mismatch: expected {:?}, actual {:?}",
                    expected.totals, actual.totals
                ),
            });
        }
        let checked_namespaces: &[u16] = &[
            ns::ACCOUNTS,
            ns::RULE_ACCOUNTS,
            ns::SUPPLY_GLOBALS,
            ns::KEY_RINGS,
            ns::PRODUCT_BALANCES,
            ns::BIZ_POOLS,
            ns::AMM_AND_MEME,
            ns::SPOT_LP,
            ns::STAKING_LOCKS,
            ns::CUSTODY_VAULTS,
            ns::CUSTODY_BENEFICIARIES,
            ns::ART_RELEASES,
            ns::ART_TOKENS,
            ns::ART_SCRIPTS,
            ns::ART_SCRIPT_CHUNKS,
            ns::ART_DEPENDENCIES,
            ns::LOSS_CLAIM_CONFIG,
            ns::LOSS_CLAIM_NULLIFIERS,
            ns::BRIDGE_CONFIG,
            ns::BRIDGED_BALANCES,
        ];
        for &ns_id in checked_namespaces {
            let a = expected.sections.get(&ns_id);
            let b = actual.sections.get(&ns_id);
            match (a, b) {
                (None, None) => {}
                (Some(sa), Some(sb)) => {
                    if sa.records == sb.records {
                        continue;
                    }
                    for (k, v) in &sa.records {
                        match sb.records.get(k) {
                            None => diffs.push(SnapshotDiff {
                                ns_id,
                                key: k.clone(),
                                reason: "missing in actual".into(),
                            }),
                            Some(bv) if bv != v => diffs.push(SnapshotDiff {
                                ns_id,
                                key: k.clone(),
                                reason: "value bytes differ".into(),
                            }),
                            _ => {}
                        }
                    }
                    for k in sb.records.keys() {
                        if !sa.records.contains_key(k) {
                            diffs.push(SnapshotDiff {
                                ns_id,
                                key: k.clone(),
                                reason: "unexpected extra key in actual".into(),
                            });
                        }
                    }
                }
                (Some(sa), None) if !sa.records.is_empty() => diffs.push(SnapshotDiff {
                    ns_id,
                    key: Vec::new(),
                    reason: format!("section missing in actual ({} records)", sa.records.len()),
                }),
                (None, Some(sb)) if !sb.records.is_empty() => diffs.push(SnapshotDiff {
                    ns_id,
                    key: Vec::new(),
                    reason: format!("extra section in actual ({} records)", sb.records.len()),
                }),
                _ => {}
            }
        }
        diffs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> CanonSnapshot {
        let mut accts = Section::new(ns::ACCOUNTS);
        for i in 0..64u32 {
            accts
                .records
                .insert(i.to_be_bytes().to_vec(), format!("bal:{i}").into_bytes());
        }
        let mut art_chunks = Section::new(ns::ART_SCRIPT_CHUNKS);
        art_chunks
            .records
            .insert(vec![0, 0, 0, 1, 0, 0, 0, 0], b"console.log('art v3')".to_vec());

        let mut sections = BTreeMap::new();
        sections.insert(ns::ACCOUNTS, accts);
        sections.insert(ns::ART_SCRIPT_CHUNKS, art_chunks);
        let mut snap = CanonSnapshot {
            header: Header {
                mode: SnapshotMode::LiveCheckpoint,
                flags: 0,
                schema_version: 1,
                rules_version: 1,
                fork_epoch: 0,
                height: 42,
                term: 0,
                view: 42,
                time_ms: 1_800_000_000_000,
                chain_id: [0xaa; 32],
                parent_chain_id: [0; 32],
                block_hash: [0xbb; 32],
                live_state_root: [0xcc; 32],
                canonical_snapshot_root: [0; 32],
            },
            block_bytes: vec![1, 2, 3],
            bls_qc_bytes: vec![4, 5, 6],
            handoff_chain_bytes: Vec::new(),
            totals: ConservationTotals {
                total_mine_wei: 1_000_000_000 * 10u128.pow(18),
                total_bridged_usdc: 0,
                art_active_count: 1,
                custody_vault_count: 3,
            },
            sections,
        };
        snap.seal_root();
        snap
    }

    #[test]
    fn drpsnap3_round_trips_and_csmt_proof_verifies_under_1kb() {
        let snap = sample_snapshot();
        let bytes = snap.encode();
        let decoded = CanonSnapshot::decode(&bytes).expect("DRPSNAP3 decodes");
        assert_eq!(decoded, snap);

        let key = 17u32.to_be_bytes();
        let proof = decoded.prove(ns::ACCOUNTS, &key).expect("proof exists");
        assert!(proof.verify(&decoded.header.canonical_snapshot_root));
        let encoded_proof = proof.encode();
        assert!(
            encoded_proof.len() < 1024,
            "CSMT proof must be < 1 KB, got {} bytes",
            encoded_proof.len()
        );
        assert_eq!(CsmtProof::decode(&encoded_proof), Some(proof.clone()));

        // Tampered proof fails.
        let mut bad = proof;
        bad.value[0] ^= 0xff;
        assert!(!bad.verify(&decoded.header.canonical_snapshot_root));

        // Exact zero diff against self.
        assert!(CanonSnapshot::diff_balances(&snap, &decoded).is_empty());
    }
}
