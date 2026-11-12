//! A snapshot: the chain's whole state after one finalized block, with that block and its
//! finality certificate.
//!
//! A validator writes one to its disk every so many blocks and starts again from the newest. A
//! validator that is far behind, or new, is sent one by a peer (`sync.rs`). Either way it is
//! believed only after [`Snapshot::verify`], which trusts the genesis and nothing else, as the
//! light client does (GDD 10.4):
//!
//! 1. the handoffs stored in the snapshot's own registry are followed in order from the genesis
//!    key, each signed by the key before it and by a quorum of the set it names, to the key of
//!    the block's term;
//! 2. the certificate is a finalization of exactly this block, in its view and term, under that
//!    key;
//! 3. the state's root, built from every leaf of the state as it was read, is the root the
//!    block carries; and the registry in it names this chain's id, which is the hash of the
//!    genesis with its rules and parameters.
//!
//! So a snapshot that passes is the state a quorum of the term's validators finalized, for
//! everything the root commits to: every balance, hold, table, lobby, the registry, the open
//! ceremony, the seeds and the head. The one thing a snapshot holds that the root does not
//! commit to is the list of what each running heat's engine was fed (`mine_table::snapshot`);
//! the root commits to the engine's state after it. A wrong list that still reaches that state
//! cannot make the node accept a balance or a result the validators did not sign: the node would
//! compute another root at some later block, refuse it, and stop following until it syncs again.
use crate::{
    exec::Chain,
    types::{dec, Block, Digest, Scheme, CONSENSUS_NAMESPACE},
};
use commonware_codec::Encode;
use commonware_consensus::simplex::types::Finalization;
use commonware_cryptography::bls12381::primitives::variant::{MinSig, Variant};
use commonware_parallel::Sequential;
use mine_core::{keccak256, Hash};
use mine_registry::KeyChain;
use rand::{rngs::StdRng, SeedableRng};

const MAGIC: &[u8; 8] = b"DRPSNAP1";

/// Why a snapshot was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    /// The bytes are not a snapshot.
    Malformed,
    /// The state in it does not decode, or names a game this binary does not have.
    BadState,
    /// A handoff in its registry does not follow from the genesis key.
    BadHandoff,
    /// The certificate is not a finalization of the snapshot's block.
    CertificateForAnother,
    /// The certificate is not signed by the key the handoffs give the block's height.
    BadCertificate,
    /// The state is not the one the block's root commits to.
    WrongRoot,
    /// The state's head is not the block.
    WrongHead,
    /// The state is another chain's: its registry names another chain id.
    OtherChain,
}

/// A state, the block it follows and the proof that the block is final.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The block the state is the state after.
    pub block: Block,
    /// The block's finalization, encoded.
    pub certificate: Vec<u8>,
    /// The state, as `Chain::state_bytes` writes it.
    pub state: Vec<u8>,
}

/// A snapshot that was verified.
pub struct Verified {
    /// The state.
    pub chain: Chain,
    /// The block.
    pub block: Block,
    /// Its digest.
    pub digest: Digest,
    /// Its finalization.
    pub finalization: Finalization<Scheme, Digest>,
    /// The finalization's bytes.
    pub certificate: Vec<u8>,
}

impl Snapshot {
    /// The snapshot of `chain`, the state after `block`, which `certificate` finalizes.
    pub fn take(chain: &Chain, block: &Block, certificate: &[u8]) -> Snapshot {
        Snapshot {
            block: block.clone(),
            certificate: certificate.to_vec(),
            state: chain.state_bytes(),
        }
    }

    /// The snapshot's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let block = self.block.encode();
        let mut out = MAGIC.to_vec();
        for part in [&block, &self.certificate, &self.state] {
            out.extend_from_slice(&(part.len() as u64).to_be_bytes());
            out.extend_from_slice(part);
        }
        out
    }

    /// A snapshot from its bytes. Shape only: see [`Snapshot::verify`].
    pub fn decode(bytes: &[u8]) -> Option<Snapshot> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let mut part = || {
            let (len, tail) = rest.split_first_chunk::<8>()?;
            let len = usize::try_from(u64::from_be_bytes(*len)).ok()?;
            if tail.len() < len {
                return None;
            }
            let (head, tail) = tail.split_at(len);
            rest = tail;
            Some(head)
        };
        let (block, certificate, state) = (part()?, part()?, part()?);
        let snapshot = Snapshot {
            block: Block::decode(block)?,
            certificate: certificate.to_vec(),
            state: state.to_vec(),
        };
        rest.is_empty().then_some(snapshot)
    }

    /// The hash a peer names a snapshot's bytes by while they are sent in parts.
    pub fn hash(bytes: &[u8]) -> Hash {
        keccak256(bytes)
    }

    /// Check the snapshot against `genesis`, the state before the first block, which is all
    /// that is trusted. The module's header says what passing means.
    pub fn verify(self, genesis: &Chain) -> Result<Verified, SnapshotError> {
        let chain = genesis
            .restore(&self.state)
            .ok_or(SnapshotError::BadState)?;
        // The registry carries the chain's id, and the root commits to the registry. The id is
        // the hash of the genesis, the rules and the parameters among it, so a state that
        // passes is a state of this chain under these rules. (A consensus certificate does not
        // name the chain: two chains with one key would otherwise share snapshots.)
        if chain.registry.chain_id != genesis.config.chain_id {
            return Err(SnapshotError::OtherChain);
        }
        let block = self.block;
        let head = chain.head;
        if (head.height, head.term, head.view, head.time_ms)
            != (block.height, block.term, block.view, block.timestamp)
        {
            return Err(SnapshotError::WrongHead);
        }

        // The key of the block's term, from the genesis key by the handoffs. The handoffs are
        // read from the state being checked, which is not yet believed: each proves itself.
        let first = genesis
            .registry
            .terms
            .first()
            .ok_or(SnapshotError::BadState)?;
        let mut keys = KeyChain::new(
            genesis.config.chain_id,
            first.key.clone(),
            first.set.clone(),
        );
        for term in chain.registry.terms.iter().skip(1) {
            if term.start_height > block.height {
                break;
            }
            let handoff = term.handoff.as_ref().ok_or(SnapshotError::BadHandoff)?;
            keys.accept(handoff)
                .map_err(|_| SnapshotError::BadHandoff)?;
        }
        let (term, key) = keys.key_at(block.height).ok_or(SnapshotError::BadHandoff)?;
        if term != block.term {
            return Err(SnapshotError::BadHandoff);
        }
        let identity = dec::<<MinSig as Variant>::Public>(key).ok_or(SnapshotError::BadHandoff)?;

        let digest = block.digest();
        let finalization = dec::<Finalization<Scheme, Digest>>(&self.certificate)
            .ok_or(SnapshotError::Malformed)?;
        let round = finalization.proposal.round;
        if finalization.proposal.payload != digest
            || round.epoch().get() != block.term
            || round.view().get() != block.view
        {
            return Err(SnapshotError::CertificateForAnother);
        }
        let verifier = Scheme::certificate_verifier(CONSENSUS_NAMESPACE, identity);
        if !finalization.verify(&mut StdRng::seed_from_u64(1), &verifier, &Sequential) {
            return Err(SnapshotError::BadCertificate);
        }

        if chain.root() != block.state_root {
            return Err(SnapshotError::WrongRoot);
        }
        Ok(Verified {
            chain,
            digest,
            certificate: finalization.encode().to_vec(),
            finalization,
            block,
        })
    }
}
