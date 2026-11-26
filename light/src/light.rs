//! A light client (GDD section 11, "Verify"; 10.4, "A handoff").
//!
//! It starts from what it trusts: the chain's genesis, from which it computes the chain's id,
//! the hash of the rules, and the first term's key and set. Everything a gateway then tells it
//! is checked against that:
//!
//! - a handoff, by the old term's key and a quorum of the new set, in order from the first;
//! - a block, by its finality certificate under the key of the block's term, or by being the
//!   parent of a block that was;
//! - a read, by its proof against the state root of a block it has verified;
//! - the chain's description, by recomputing the two hashes and comparing them with its own.
use commonware_consensus::simplex::types::Finalization;
use commonware_cryptography::bls12381::primitives::variant::{MinSig, Variant};
use commonware_parallel::Sequential;
use mine_core::{hex, keccak256, Hash, Json};
use mine_node::{
    describe,
    exec::Genesis,
    tree::Proof,
    types::{consensus_namespace_for, dec, Block, BlockHeader, Digest, Key, Scheme},
};
use mine_registry::{Handoff, HandoffError, KeyChain};
use rand::{
    rngs::{StdRng, SysRng},
    SeedableRng,
};
use std::collections::BTreeMap;

/// Why the light client refused something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LightError {
    /// The bytes are not a block.
    NotABlock,
    /// The bytes are not a certificate.
    NotACertificate,
    /// The certificate is for another block, view or term than the one it came with.
    CertificateForAnother,
    /// The client holds no key for the block's height: it lacks a handoff.
    NoKeyForHeight(u64),
    /// The block names another term than the one its height belongs to.
    WrongTerm,
    /// The certificate is not signed by the term's key.
    BadCertificate,
    /// The handoff does not follow from the keys the client holds.
    Handoff(HandoffError),
    /// The bytes are not a handoff.
    NotAHandoff,
    /// The client has verified no block at that height.
    NoRootAt(u64),
    /// The proof does not show what was claimed under the verified root.
    BadProof,
    /// The description's hashes are not the ones the client computed from genesis.
    OtherRules,
}

/// Everything a light client trusts, in a few hundred bytes: the chain's id, the two hashes of
/// its rules, and the first term's key and set. A genesis gives exactly these
/// ([`Light::anchor_of`]); a phone is built with the anchor and never sees the genesis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// The chain's id.
    pub chain_id: Hash,
    /// The hash of the rules, which a buy-in pins.
    pub rules_hash: Hash,
    /// The hash of the frozen rules.
    pub frozen_hash: Hash,
    /// The first term's group public key, encoded.
    pub key: Vec<u8>,
    /// The first term's validators, ascending.
    pub set: Vec<Key>,
}

/// The first byte of an anchor's bytes: its format.
const ANCHOR_V1: u8 = 1;

impl Anchor {
    /// The anchor's bytes: a version, the three hashes, the key with its length, the set with
    /// its count.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![ANCHOR_V1];
        out.extend_from_slice(&self.chain_id);
        out.extend_from_slice(&self.rules_hash);
        out.extend_from_slice(&self.frozen_hash);
        out.extend_from_slice(&(self.key.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.key);
        out.extend_from_slice(&(self.set.len() as u16).to_be_bytes());
        for key in &self.set {
            out.extend_from_slice(key);
        }
        out
    }

    /// An anchor from its bytes; none for bytes that do not encode back to themselves.
    pub fn decode(data: &[u8]) -> Option<Anchor> {
        let (version, mut rest) = data.split_first()?;
        if *version != ANCHOR_V1 {
            return None;
        }
        let mut take = |n: usize| -> Option<&[u8]> {
            let (head, tail) = rest.split_at_checked(n)?;
            rest = tail;
            Some(head)
        };
        let chain_id = take(32)?.try_into().ok()?;
        let rules_hash = take(32)?.try_into().ok()?;
        let frozen_hash = take(32)?.try_into().ok()?;
        let key_len = u16::from_be_bytes(take(2)?.try_into().ok()?) as usize;
        let key = take(key_len)?.to_vec();
        let count = u16::from_be_bytes(take(2)?.try_into().ok()?) as usize;
        let mut set = Vec::new();
        for _ in 0..count {
            set.push(take(32)?.try_into().ok()?);
        }
        let anchor = Anchor {
            chain_id,
            rules_hash,
            frozen_hash,
            key,
            set,
        };
        (rest.is_empty() && !anchor.set.is_empty()).then_some(anchor)
    }
}

/// What became of a block the client was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// The block is final: these heights were verified by it, oldest first.
    Final(Vec<u64>),
    /// The block came with no certificate and is kept until a descendant's arrives.
    Held,
}

/// The light client's state.
pub struct Light {
    chain_id: Hash,
    rules_hash: Hash,
    frozen_hash: Hash,
    keys: KeyChain,
    verifiers: BTreeMap<u64, Scheme>,
    /// State roots of verified blocks, by height.
    roots: BTreeMap<u64, Hash>,
    /// Events roots of verified blocks, by height (`BlockHeader.events_root`).
    events_roots: BTreeMap<u64, Hash>,
    /// Outbox roots of verified blocks, by height (`BlockHeader.outbox_root`).
    outbox_roots: BTreeMap<u64, Hash>,
    /// Digests of verified blocks, by height.
    digests: BTreeMap<u64, Digest>,
    /// Times of verified blocks, by height: a figure worked out at a proven height takes its
    /// clock from here, never from a gateway's word or the device's clock.
    times: BTreeMap<u64, u64>,
    held: BTreeMap<Digest, BlockHeader>,
    rng: StdRng,
    /// Certificates checked.
    pub certificates: u64,
}

impl Light {
    /// A client that trusts `genesis` and nothing else.
    pub fn new(genesis: &Genesis) -> Result<Light, String> {
        let chain = genesis.build()?;
        let first = chain.registry.term();
        Ok(Light {
            chain_id: chain.config.chain_id,
            rules_hash: chain.config.rules_hash,
            frozen_hash: chain.config.frozen_hash,
            keys: KeyChain::new(chain.config.chain_id, first.key.clone(), first.set.clone()),
            verifiers: BTreeMap::new(),
            roots: BTreeMap::new(),
            events_roots: BTreeMap::new(),
            outbox_roots: BTreeMap::new(),
            digests: BTreeMap::new(),
            times: BTreeMap::new(),
            held: BTreeMap::new(),
            rng: StdRng::try_from_rng(&mut SysRng)
                .map_err(|e| format!("OS CSPRNG unavailable: {e}"))?,
            certificates: 0,
        })
    }

    /// A client that trusts an anchor: what a phone carries in place of the whole genesis.
    pub fn from_anchor(anchor: &Anchor) -> Light {
        Light {
            chain_id: anchor.chain_id,
            rules_hash: anchor.rules_hash,
            frozen_hash: anchor.frozen_hash,
            keys: KeyChain::new(anchor.chain_id, anchor.key.clone(), anchor.set.clone()),
            verifiers: BTreeMap::new(),
            roots: BTreeMap::new(),
            events_roots: BTreeMap::new(),
            outbox_roots: BTreeMap::new(),
            digests: BTreeMap::new(),
            times: BTreeMap::new(),
            held: BTreeMap::new(),
            rng: StdRng::try_from_rng(&mut SysRng).expect("OS CSPRNG is available"),
            certificates: 0,
        }
    }

    /// What this client trusted at its start, for another device to start from.
    pub fn anchor_of(genesis: &Genesis) -> Result<Anchor, String> {
        let chain = genesis.build()?;
        let first = chain.registry.term();
        Ok(Anchor {
            chain_id: chain.config.chain_id,
            rules_hash: chain.config.rules_hash,
            frozen_hash: chain.config.frozen_hash,
            key: first.key.clone(),
            set: first.set.clone(),
        })
    }

    /// The hash of the frozen rules.
    pub fn frozen_hash(&self) -> Hash {
        self.frozen_hash
    }

    /// The chain's id.
    pub fn chain_id(&self) -> Hash {
        self.chain_id
    }

    /// The hash of the rules, which a buy-in pins.
    pub fn rules_hash(&self) -> Hash {
        self.rules_hash
    }

    /// The term whose key the client holds last.
    pub fn term(&self) -> u64 {
        self.keys.term()
    }

    /// The validators of the last term the client holds.
    pub fn set(&self) -> &[Key] {
        self.keys.set()
    }

    /// The highest height verified.
    pub fn height(&self) -> Option<u64> {
        self.roots.keys().next_back().copied()
    }

    /// The verified state root at a height.
    pub fn root_at(&self, height: u64) -> Option<Hash> {
        self.roots.get(&height).copied()
    }

    /// The verified events root at a height.
    pub fn events_root_at(&self, height: u64) -> Option<Hash> {
        self.events_roots.get(&height).copied()
    }

    /// The verified outbox root at a height.
    pub fn outbox_root_at(&self, height: u64) -> Option<Hash> {
        self.outbox_roots.get(&height).copied()
    }

    /// The time of the verified block at a height.
    pub fn time_at(&self, height: u64) -> Option<u64> {
        self.times.get(&height).copied()
    }

    /// Take the next handoff. It must be signed by the key of the last term the client holds
    /// and by a quorum of the set it names.
    pub fn handoff(&mut self, bytes: &[u8]) -> Result<u64, LightError> {
        let handoff = Handoff::decode(bytes).ok_or(LightError::NotAHandoff)?;
        if handoff.term <= self.keys.term() {
            return Ok(self.keys.term());
        }
        self.keys.accept(&handoff).map_err(LightError::Handoff)?;
        Ok(self.keys.term())
    }

    fn verifier(&mut self, height: u64) -> Result<(u64, &Scheme), LightError> {
        let (term, key) = self
            .keys
            .key_at(height)
            .ok_or(LightError::NoKeyForHeight(height))?;
        if let std::collections::btree_map::Entry::Vacant(slot) = self.verifiers.entry(term) {
            let identity = dec::<<MinSig as Variant>::Public>(key)
                .ok_or(LightError::NoKeyForHeight(height))?;
            let ns = consensus_namespace_for(&self.chain_id);
            slot.insert(Scheme::certificate_verifier(&ns, identity));
        }
        Ok((term, &self.verifiers[&term]))
    }

    /// Take a compact 300-byte [`BlockHeader`] v1 with its finality certificate (if present).
    pub fn header(
        &mut self,
        header: &[u8],
        certificate: Option<&[u8]>,
    ) -> Result<Seen, LightError> {
        let header = BlockHeader::decode(header).ok_or(LightError::NotABlock)?;
        self.accept_header(header, certificate)
    }

    /// Take a block as a gateway streamed it, with its certificate if it has one.
    pub fn block(&mut self, block: &[u8], certificate: Option<&[u8]>) -> Result<Seen, LightError> {
        let block = Block::decode(block).ok_or(LightError::NotABlock)?;
        self.accept_header(block.header(), certificate)
    }

    fn accept_header(
        &mut self,
        header: BlockHeader,
        certificate: Option<&[u8]>,
    ) -> Result<Seen, LightError> {
        if header.chain_id != self.chain_id {
            return Err(LightError::CertificateForAnother);
        }
        let digest = header.digest();
        let Some(certificate) = certificate else {
            if self.held.len() < 256 {
                self.held.insert(digest, header);
            }
            return Ok(Seen::Held);
        };
        let finalization =
            dec::<Finalization<Scheme, Digest>>(certificate).ok_or(LightError::NotACertificate)?;
        let round = finalization.proposal.round;
        if finalization.proposal.payload != digest
            || round.epoch().get() != header.term
            || round.view().get() != header.view
        {
            return Err(LightError::CertificateForAnother);
        }
        // The key is the one the chain of handoffs gives the block's height, whatever term the
        // block claims: a block of an old term's key above that term's last height is refused.
        let (term, verifier) = self.verifier(header.height)?;
        if term != header.term {
            return Err(LightError::WrongTerm);
        }
        let verifier = verifier.clone();
        if !finalization.verify(&mut self.rng, &verifier, &Sequential) {
            return Err(LightError::BadCertificate);
        }
        self.certificates += 1;
        // The header is final, and so is every held header it descends from.
        let mut heights = vec![header.height];
        self.roots.insert(header.height, header.state_root);
        self.events_roots.insert(header.height, header.events_root);
        self.outbox_roots.insert(header.height, header.outbox_root);
        self.digests.insert(header.height, digest);
        self.times.insert(header.height, header.timestamp);
        let mut parent = header.parent;
        while let Some(ancestor) = self.held.remove(&parent) {
            heights.push(ancestor.height);
            self.roots.insert(ancestor.height, ancestor.state_root);
            self.events_roots
                .insert(ancestor.height, ancestor.events_root);
            self.outbox_roots
                .insert(ancestor.height, ancestor.outbox_root);
            self.digests.insert(ancestor.height, parent);
            self.times.insert(ancestor.height, ancestor.timestamp);
            parent = ancestor.parent;
        }
        let newest = header.height;
        self.held.retain(|_, b| b.height > newest);
        while self.roots.len() > 4_096 {
            self.roots.pop_first();
            self.events_roots.pop_first();
            self.outbox_roots.pop_first();
            self.digests.pop_first();
            self.times.pop_first();
        }
        heights.reverse();
        Ok(Seen::Final(heights))
    }

    /// Check a read: under the verified root at `height`, the leaf `key` holds `leaf`, or is
    /// absent if `leaf` is none.
    pub fn read(
        &self,
        height: u64,
        key: &[u8],
        leaf: Option<&[u8]>,
        proof: &[u8],
    ) -> Result<(), LightError> {
        let root = self
            .roots
            .get(&height)
            .ok_or(LightError::NoRootAt(height))?;
        let proof = Proof::decode(proof).ok_or(LightError::BadProof)?;
        proof
            .verify(root, key, leaf)
            .map_err(|_| LightError::BadProof)
    }

    /// Check a gateway's description of the chain: it is of this chain, and its rules hash to
    /// what the client computed from genesis. Returns the rules.
    pub fn description<'a>(&self, description: &'a Json) -> Result<&'a Json, LightError> {
        let field = |name: &str| {
            description
                .get(name)
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string()
        };
        let rules = description.get("rules").ok_or(LightError::OtherRules)?;
        let frozen = rules
            .get("params")
            .and_then(|p| p.get("frozen"))
            .ok_or(LightError::OtherRules)?;
        let same = field("chainId") == hex(&self.chain_id)
            && field("rulesHash") == hex(&self.rules_hash)
            && field("frozenHash") == hex(&self.frozen_hash)
            && keccak256(rules.canonical().as_bytes()) == self.rules_hash
            && keccak256(frozen.canonical().as_bytes()) == self.frozen_hash;
        same.then_some(rules).ok_or(LightError::OtherRules)
    }
}

/// The hash of the frozen rules of a genesis, for a client that wants only that.
pub fn frozen_hash_of(genesis: &Genesis) -> Hash {
    describe::frozen_hash(&genesis.params)
}
