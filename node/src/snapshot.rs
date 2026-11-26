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
    types::{consensus_namespace_for, dec, Block, Digest, Scheme},
};
use commonware_codec::Encode;
use commonware_consensus::simplex::types::Finalization;
use commonware_cryptography::bls12381::primitives::variant::{MinSig, Variant};
use commonware_parallel::Sequential;
use mine_kernel::{CURRENT_SCHEMA_VERSION, MAX_SUPPORTED_RULES_VERSION};
use mine_registry::KeyChain;
use rand::{
    rngs::{StdRng, SysRng},
    SeedableRng,
};
use std::collections::BTreeMap;

/// Snapshot envelope magic (`DRPSNAP2` carries `schema_version: u32` and `rules_version: u32`
/// immediately after the 8-byte magic; `docs/build/UPGRADES.md`).
const MAGIC: &[u8; 8] = b"DRPSNAP2";

/// A deterministic migration hook transforming raw snapshot state bytes from `from_version` to
/// `from_version + 1`.
pub type MigrationHook = fn(&[u8]) -> Option<Vec<u8>>;

/// The production migration hook table, keyed by source `schema_version` (`N -> N + 1`).
/// Empty while `CURRENT_SCHEMA_VERSION == 1`.
pub const MIGRATIONS: &[(u32, MigrationHook)] = &[];

/// Keyed registry of step-by-step schema migration hooks (`N -> N + 1`).
#[derive(Clone, Debug, Default)]
pub struct MigrationTable {
    hooks: BTreeMap<u32, MigrationHook>,
}

impl MigrationTable {
    /// An empty migration table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a table from a slice of `(from_version, hook)` pairs.
    pub fn from_entries(entries: &[(u32, MigrationHook)]) -> Self {
        let mut table = Self::new();
        for &(from_version, hook) in entries {
            table.register(from_version, hook);
        }
        table
    }

    /// Register a migration hook that upgrades state bytes from `from_version` to
    /// `from_version + 1`.
    pub fn register(&mut self, from_version: u32, hook: MigrationHook) -> &mut Self {
        self.hooks.insert(from_version, hook);
        self
    }

    /// Look up the migration hook for `from_version -> from_version + 1`.
    pub fn get(&self, from_version: u32) -> Option<MigrationHook> {
        self.hooks.get(&from_version).copied()
    }
}

/// Why a snapshot was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    /// The bytes are not a snapshot.
    Malformed,
    /// The snapshot's schema version is newer than this binary supports.
    NewerSchema {
        /// The schema version declared in the snapshot header.
        found: u32,
        /// The highest schema version supported by this binary.
        supported: u32,
    },
    /// No migration hook exists to advance the snapshot's schema to this binary's schema.
    MissingMigration {
        /// The schema version being migrated from.
        from: u32,
        /// The next schema version required.
        to: u32,
    },
    /// The snapshot's active rules version is newer than this binary supports.
    UnsupportedRulesVersion {
        /// The rules version declared by the snapshot/state.
        found: u32,
        /// The highest rules version supported by this binary.
        max_supported: u32,
    },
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
    /// The state schema version encoded in `state`.
    pub schema_version: u32,
    /// The active kernel rules version at `block.height`.
    pub rules_version: u32,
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
            schema_version: chain.kernel.schema_version,
            rules_version: chain.kernel.rules_version,
            block: block.clone(),
            certificate: certificate.to_vec(),
            state: chain.state_bytes(),
        }
    }

    /// The snapshot's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let block = self.block.encode();
        let mut out = Vec::with_capacity(
            MAGIC.len() + 8 + 24 + block.len() + self.certificate.len() + self.state.len(),
        );
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.schema_version.to_be_bytes());
        out.extend_from_slice(&self.rules_version.to_be_bytes());
        for part in [&block, &self.certificate, &self.state] {
            out.extend_from_slice(&(part.len() as u64).to_be_bytes());
            out.extend_from_slice(part);
        }
        out
    }

    /// A snapshot from its bytes. Shape only: see [`Snapshot::verify`].
    pub fn decode(bytes: &[u8]) -> Option<Snapshot> {
        let rest = bytes.strip_prefix(MAGIC)?;
        let (schema_bytes, rest) = rest.split_first_chunk::<4>()?;
        let (rules_bytes, mut rest) = rest.split_first_chunk::<4>()?;
        let schema_version = u32::from_be_bytes(*schema_bytes);
        let rules_version = u32::from_be_bytes(*rules_bytes);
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
            schema_version,
            rules_version,
            block: Block::decode(block)?,
            certificate: certificate.to_vec(),
            state: state.to_vec(),
        };
        rest.is_empty().then_some(snapshot)
    }

    /// Check the snapshot against `genesis`, the state before the first block, which is all
    /// that is trusted. The module's header says what passing means.
    pub fn verify(self, genesis: &Chain) -> Result<Verified, SnapshotError> {
        let migrations = MigrationTable::from_entries(MIGRATIONS);
        let (verified, ()) = self.verify_with(
            genesis,
            CURRENT_SCHEMA_VERSION,
            MAX_SUPPORTED_RULES_VERSION,
            &migrations,
            |bytes| genesis.restore(bytes).map(|chain| (chain, ())),
        )?;
        Ok(verified)
    }

    /// Verify and optionally migrate a snapshot from schema `self.schema_version` up to
    /// `supported_schema` using `migrations`, then decode the resulting bytes with `decode_state`.
    ///
    /// Refuses snapshots from any schema newer than `supported_schema` with
    /// [`SnapshotError::NewerSchema`], refuses snapshots from any rules version newer than
    /// `max_supported_rules` with [`SnapshotError::UnsupportedRulesVersion`], and fails with
    /// [`SnapshotError::MissingMigration`] if any step `v -> v + 1` is missing from `migrations`.
    pub fn verify_with<T>(
        self,
        genesis: &Chain,
        supported_schema: u32,
        max_supported_rules: u32,
        migrations: &MigrationTable,
        decode_state: impl FnOnce(&[u8]) -> Option<(Chain, T)>,
    ) -> Result<(Verified, T), SnapshotError> {
        if self.schema_version == 0 || self.rules_version == 0 {
            return Err(SnapshotError::Malformed);
        }
        if self.schema_version > supported_schema {
            return Err(SnapshotError::NewerSchema {
                found: self.schema_version,
                supported: supported_schema,
            });
        }
        if self.rules_version > max_supported_rules {
            return Err(SnapshotError::UnsupportedRulesVersion {
                found: self.rules_version,
                max_supported: max_supported_rules,
            });
        }
        let mut state_bytes = self.state;
        let mut version = self.schema_version;
        while version < supported_schema {
            let hook = migrations
                .get(version)
                .ok_or(SnapshotError::MissingMigration {
                    from: version,
                    to: version + 1,
                })?;
            state_bytes = hook(&state_bytes).ok_or(SnapshotError::BadState)?;
            version += 1;
        }
        let (chain, extra) = decode_state(&state_bytes).ok_or(SnapshotError::BadState)?;
        if chain.kernel.schema_version != self.schema_version
            || chain.kernel.rules_version != self.rules_version
        {
            return Err(SnapshotError::BadState);
        }
        // The registry carries the chain's id, and the root commits to the registry. The id is
        // the hash of what the genesis fixes (`Genesis::chain_id`), so a state that passes is a
        // state of this chain; the rules it runs under are its `rules_version`. (A consensus certificate does not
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
        let ns = consensus_namespace_for(&genesis.config.chain_id);
        let verifier = Scheme::certificate_verifier(&ns, identity);
        let mut rng = StdRng::try_from_rng(&mut SysRng).expect("OS CSPRNG is available");
        if !finalization.verify(&mut rng, &verifier, &Sequential) {
            return Err(SnapshotError::BadCertificate);
        }

        if chain.root() != block.state_root {
            return Err(SnapshotError::WrongRoot);
        }
        Ok((
            Verified {
                chain,
                digest,
                certificate: finalization.encode().to_vec(),
                finalization,
                block,
            },
            extra,
        ))
    }
}
