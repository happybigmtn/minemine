//! The key ceremony's public half: the round's description, the dealers' logs and what anyone
//! computes from them (GDD 10.4).
//!
//! The library gives a two-round key generation among dealers and players
//! (`bls12381::dkg::feldman_desmedt`). It gives no way to run one on a chain that is already
//! finalizing blocks. What is written here and in [`crate::exec`] is that way:
//!
//! - the registry says a ceremony is due and among whom; the chain opens it in a block, so every
//!   node agrees on the round, the dealers and the players;
//! - dealings and acknowledgements travel between validators over the encrypted peer-to-peer
//!   network, never through a block;
//! - each dealer's signed log goes into a block as a transaction, so the whole public record of
//!   the ceremony is finalized;
//! - when every dealer's log is in, or the deadline height passes, every node computes the
//!   ceremony's public output from the finalized logs and nothing else.
use crate::types::{dec, Key};
use bytes::Bytes;
use commonware_codec::{Decode, Encode};
use commonware_cryptography::{
    bls12381::{
        dkg::feldman_desmedt::{
            observe, DealerLogSummary, Info, Logs, Output, Reveal, SignedDealerLog,
        },
        primitives::{
            sharing::{Mode, ModeVersion, Sharing},
            variant::MinSig,
        },
    },
    ed25519,
};
use commonware_parallel::Sequential;
use commonware_utils::{ordered::Set, N3f1, TryCollect, NZU32};
use mine_core::Hash;
use rand::{
    rngs::{StdRng, SysRng},
    SeedableRng,
};
use std::collections::BTreeMap;

/// A validator's identity key.
pub type Pk = ed25519::PublicKey;
/// A ceremony round's description.
pub type DkgInfo = Info<MinSig, Pk>;
/// A ceremony's public output.
pub type DkgOutput = Output<MinSig, Pk>;
/// A dealer's signed log.
pub type DkgLog = SignedDealerLog<MinSig, Pk>;

/// The most validators a ceremony is read for: the Open stage's 31 and room to spare.
pub const MAX_PLAYERS: u32 = 64;

/// A set of identity keys from their bytes.
pub fn set_of(keys: &[Key]) -> Option<Set<Pk>> {
    let keys: Option<Vec<Pk>> = keys.iter().map(|k| dec::<Pk>(k)).collect();
    keys?.into_iter().try_collect().ok()
}

/// The description of a ceremony round. A rekey has no previous output and is dealt by the new
/// set; a reshare carries the current term's output and is dealt by the set that holds it.
pub fn info(
    chain_id: &Hash,
    round: u64,
    previous: Option<DkgOutput>,
    dealers: &[Key],
    players: &[Key],
) -> Option<DkgInfo> {
    let mut namespace = b"DRAUPNIR_DKG".to_vec();
    namespace.extend_from_slice(chain_id);
    Info::new::<N3f1>(
        &namespace,
        round,
        previous,
        Mode::NonZeroCounter,
        Reveal::V1,
        set_of(dealers)?,
        set_of(players)?,
    )
    .ok()
}

/// A ceremony's output from its bytes.
pub fn decode_output(bytes: &[u8]) -> Option<DkgOutput> {
    DkgOutput::decode_cfg(
        Bytes::copy_from_slice(bytes),
        &(NZU32!(MAX_PLAYERS), ModeVersion::v0()),
    )
    .ok()
}

/// A dealer's signed log from its bytes.
pub fn decode_log(bytes: &[u8]) -> Option<DkgLog> {
    DkgLog::decode_cfg(Bytes::copy_from_slice(bytes), &NZU32!(MAX_PLAYERS)).ok()
}

/// The group key of an output, encoded: what a term is known by.
pub fn group_key(sharing: &Sharing<MinSig>) -> Vec<u8> {
    sharing.public().encode().to_vec()
}

/// What anyone computes from a ceremony's finalized logs.
pub struct Observed {
    /// The output, if the logs give one.
    pub output: Option<DkgOutput>,
    /// For each player whose dealing a dealer published, how many dealers did.
    pub reveals: Vec<(Key, u32)>,
}

/// Compute a ceremony's public result from the logs that were finalized, by dealer. A log that
/// does not check against the round is passed over. The result depends on the logs alone.
pub fn conclude(info: &DkgInfo, logs: &BTreeMap<Key, Vec<u8>>) -> Observed {
    let mut all = Logs::<MinSig, Pk, N3f1>::new(info.clone());
    let mut reveals: BTreeMap<Key, u32> = BTreeMap::new();
    for bytes in logs.values() {
        let Some((dealer, log)) = decode_log(bytes).and_then(|signed| signed.check(info)) else {
            continue;
        };
        if let DealerLogSummary::Ok { reveals: who, .. } = log.summary() {
            for player in who.iter() {
                *reveals.entry(crate::types::key_of(player)).or_default() += 1;
            }
        }
        all.record(dealer, log);
    }
    // Blinding scalars for batch signature verification MUST come from an unpredictable OS CSPRNG
    // (D-504: fixed seeds allow crafted cancelling forgery vectors under known weights).
    let mut rng = StdRng::try_from_rng(&mut SysRng).expect("OS CSPRNG is available");
    let output = observe::<MinSig, Pk, N3f1>(&mut rng, all, &Sequential).ok();
    Observed {
        output,
        reveals: reveals.into_iter().collect(),
    }
}
