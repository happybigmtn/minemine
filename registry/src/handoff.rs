//! The chain of keys a client follows from the first block (GDD 10.4, "A handoff").
//!
//! A *term* is the span between two key ceremonies. Each term has one threshold group key and one
//! set of validators, named by their ed25519 identity keys. A [`Handoff`] carries a client from
//! one term to the next: the old term's threshold key signs the new key, the new set and the
//! height at which it takes over, and a quorum of the new set signs the same message, each with
//! its own identity key. A client that holds the first block's key reaches the current key by
//! checking every handoff in turn ([`KeyChain`]); nobody can replace a key from outside that
//! chain.

use crate::wire::{Reader, Writer};
use commonware_codec::{Copying, DecodeExt, Encode};
use commonware_cryptography::{
    bls12381::primitives::{
        group::Share,
        ops::{self, threshold},
        sharing::Sharing,
        variant::{MinSig, PartialSignature, Variant},
    },
    ed25519, Signer, Verifier,
};
use commonware_parallel::Sequential;
use commonware_utils::{Faults, N3f1};

/// An operator's name on chain: the 32 bytes of its ed25519 identity public key (GDD 10.3,
/// "registers its keys").
pub type OperatorId = [u8; 32];

/// The group public key of a term, in the `MinSig` variant the consensus scheme uses.
type GroupKey = <MinSig as Variant>::Public;
/// A threshold signature under a [`GroupKey`].
type GroupSignature = <MinSig as Variant>::Signature;

/// The namespace every handoff signature is made under, threshold and identity alike, so that a
/// handoff signature can never be taken for a consensus vote or a player's action.
pub const HANDOFF_NAMESPACE: &[u8] = b"DRAUPNIR_HANDOFF";

/// One step in the chain of keys (GDD 10.4, "A handoff").
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Handoff {
    /// The new term's number: the old term's number plus one.
    pub term: u64,
    /// The last block height of the old term. The new key signs from the next block.
    pub takeover_height: u64,
    /// The encoded `MinSig` group public key of the new term.
    pub new_key: Vec<u8>,
    /// The new set of validators, strictly ascending.
    pub new_set: Vec<OperatorId>,
    /// The threshold signature by the old term's group key over [`message`].
    pub old_signature: Vec<u8>,
    /// Identity signatures over the same message: the signer's index in `new_set` and its ed25519
    /// signature, strictly ascending by index.
    pub identity_signatures: Vec<(u32, Vec<u8>)>,
}

/// Why a handoff, or a signature towards one, is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffError {
    /// The handoff's term is not the old term plus one.
    WrongTerm {
        /// The term the handoff must name.
        expected: u64,
        /// The term it names.
        got: u64,
    },
    /// The takeover height is not above the previous term's takeover height.
    TakeoverNotAfter {
        /// The previous takeover height (0 for the first term).
        previous: u64,
        /// The handoff's takeover height.
        got: u64,
    },
    /// The new set is empty.
    EmptySet,
    /// The new set is not strictly ascending.
    SetNotAscending,
    /// The new key does not decode as a group public key.
    BadKey,
    /// The old key the handoff is checked against does not decode as a group public key.
    BadOldKey,
    /// The threshold signature is not the old key's signature over the message.
    BadThresholdSignature,
    /// An identity signature names an index outside the new set.
    IdentityOutOfRange {
        /// The index named.
        index: u32,
    },
    /// An identity signature's index repeats or is out of order.
    IdentityRepeated {
        /// The index named.
        index: u32,
    },
    /// An identity signature is not that validator's signature over the message.
    IdentityInvalid {
        /// The index named.
        index: u32,
    },
    /// Fewer identity signatures than the new set's quorum.
    TooFewIdentities {
        /// The quorum of the new set.
        need: u32,
        /// The signatures given.
        got: u32,
    },
    /// A partial signature given to [`recover`] does not decode.
    BadPartial,
    /// Fewer distinct partial signatures than the old key's threshold.
    TooFewPartials,
}

/// The canonical bytes both kinds of signature are made over: the chain, the new term's number,
/// the takeover height, the new key and the new set (GDD 10.4: "the old key signs the new key and
/// the block height at which it takes over"). The chain's id is in the message, so a handoff of
/// one chain proves nothing on another.
pub fn message(
    chain_id: &[u8; 32],
    term: u64,
    takeover_height: u64,
    new_key: &[u8],
    new_set: &[OperatorId],
) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(chain_id);
    w.u64(term);
    w.u64(takeover_height);
    w.bytes(new_key);
    w.count(new_set.len());
    for id in new_set {
        w.fixed(id);
    }
    w.0
}

impl Handoff {
    /// The canonical bytes of a handoff, as stored in the registry.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.term);
        w.u64(self.takeover_height);
        w.bytes(&self.new_key);
        w.count(self.new_set.len());
        for id in &self.new_set {
            w.fixed(id);
        }
        w.bytes(&self.old_signature);
        w.count(self.identity_signatures.len());
        for (index, signature) in &self.identity_signatures {
            w.u32(*index);
            w.bytes(signature);
        }
        w.0
    }

    /// Reads a handoff. Refuses bytes that do not re-encode to themselves, so one handoff has one
    /// byte form.
    pub fn decode(bytes: &[u8]) -> Option<Handoff> {
        let mut r = Reader(bytes);
        let term = r.u64()?;
        let takeover_height = r.u64()?;
        let new_key = r.bytes()?;
        let n = r.count(32)?;
        let mut new_set = Vec::with_capacity(n);
        for _ in 0..n {
            new_set.push(r.arr()?);
        }
        let old_signature = r.bytes()?;
        let n = r.count(8)?;
        let mut identity_signatures = Vec::with_capacity(n);
        for _ in 0..n {
            identity_signatures.push((r.u32()?, r.bytes()?));
        }
        let handoff = Handoff {
            term,
            takeover_height,
            new_key,
            new_set,
            old_signature,
            identity_signatures,
        };
        (r.done() && handoff.encode() == bytes).then_some(handoff)
    }

    /// The message this handoff's signatures are made over, on the chain `chain_id`.
    pub fn message(&self, chain_id: &[u8; 32]) -> Vec<u8> {
        message(
            chain_id,
            self.term,
            self.takeover_height,
            &self.new_key,
            &self.new_set,
        )
    }
}

/// A validator of the new set signs the handoff message with its identity key.
pub fn sign_identity(key: &ed25519::PrivateKey, msg: &[u8]) -> Vec<u8> {
    key.sign(HANDOFF_NAMESPACE, msg).encode().to_vec()
}

/// A validator of the old set signs the handoff message with its share of the old key. The result
/// is an encoded partial signature; a threshold of them make the old key's signature
/// ([`recover`]).
pub fn sign_partial(share: &Share, msg: &[u8]) -> Vec<u8> {
    threshold::sign_message::<MinSig>(share, HANDOFF_NAMESPACE, msg)
        .encode()
        .to_vec()
}

/// Checks one partial signature against the old key's public polynomial. Returns the signer's
/// index in the old sharing, or `None` if the partial does not decode or does not verify.
pub fn verify_partial(sharing: &Sharing<MinSig>, partial: &[u8], msg: &[u8]) -> Option<u32> {
    let partial = read::<PartialSignature<MinSig>>(partial)?;
    threshold::verify_message::<MinSig>(sharing, HANDOFF_NAMESPACE, msg, &partial).ok()?;
    Some(partial.index.get())
}

/// Makes the old key's threshold signature from a quorum of partial signatures.
///
/// Recovery does not check the partials (the library says so). Check each with
/// [`verify_partial`] first, or check the result with [`verify`], which is what every client
/// does.
pub fn recover(sharing: &Sharing<MinSig>, partials: &[Vec<u8>]) -> Result<Vec<u8>, HandoffError> {
    let partials = partials
        .iter()
        .map(|bytes| read::<PartialSignature<MinSig>>(bytes))
        .collect::<Option<Vec<_>>>()
        .ok_or(HandoffError::BadPartial)?;
    let signature = threshold::recover::<MinSig, _>(sharing, &partials, &Sequential)
        .map_err(|_| HandoffError::TooFewPartials)?;
    Ok(signature.encode().to_vec())
}

/// Decodes a library value from a borrowed slice, refusing trailing bytes.
fn read<T: DecodeExt<()>>(bytes: &[u8]) -> Option<T> {
    T::decode(Copying(bytes)).ok()
}

/// The quorum of a set of `n`: `n - f` with `f = (n - 1) / 3`, the library's `N3f1`.
fn quorum(n: usize) -> u32 {
    N3f1::quorum(n)
}

/// Checks a handoff out of term `old_term`, whose group key is `old_key`, on the chain
/// `chain_id`.
///
/// This is [`verify_after`] for a caller that does not hold the previous takeover height: the
/// takeover height is only required to be above the first block. [`KeyChain::accept`] and the
/// registry check it against the previous term.
pub fn verify(
    handoff: &Handoff,
    chain_id: &[u8; 32],
    old_term: u64,
    old_key: &[u8],
) -> Result<(), HandoffError> {
    verify_after(handoff, chain_id, old_term, 0, old_key)
}

/// Checks a handoff out of term `old_term`, which itself took over after height `old_takeover`
/// (0 for the first term) and whose group key is `old_key`.
///
/// Refuses, in this order: a wrong term number; a takeover height not above the previous one; an
/// empty or unsorted set; a new or old key that does not decode; a threshold signature that is
/// not the old key's; an identity signature that is out of range, repeated or invalid; and fewer
/// identity signatures than the new set's quorum.
pub fn verify_after(
    handoff: &Handoff,
    chain_id: &[u8; 32],
    old_term: u64,
    old_takeover: u64,
    old_key: &[u8],
) -> Result<(), HandoffError> {
    let expected = old_term.saturating_add(1);
    if old_term == u64::MAX || handoff.term != expected {
        return Err(HandoffError::WrongTerm {
            expected,
            got: handoff.term,
        });
    }
    if handoff.takeover_height <= old_takeover {
        return Err(HandoffError::TakeoverNotAfter {
            previous: old_takeover,
            got: handoff.takeover_height,
        });
    }
    if handoff.new_set.is_empty() {
        return Err(HandoffError::EmptySet);
    }
    if !handoff.new_set.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(HandoffError::SetNotAscending);
    }
    // Decoding a group element checks that it is in the group and not the identity, which is the
    // check the library's verification asks its caller to have made.
    read::<GroupKey>(&handoff.new_key).ok_or(HandoffError::BadKey)?;
    let old_key = read::<GroupKey>(old_key).ok_or(HandoffError::BadOldKey)?;
    let msg = handoff.message(chain_id);
    let signature = read::<GroupSignature>(&handoff.old_signature)
        .ok_or(HandoffError::BadThresholdSignature)?;
    ops::verify_message::<MinSig>(&old_key, HANDOFF_NAMESPACE, &msg, &signature)
        .map_err(|_| HandoffError::BadThresholdSignature)?;

    let mut previous: Option<u32> = None;
    for (index, signature) in &handoff.identity_signatures {
        let index = *index;
        let Some(id) = handoff.new_set.get(index as usize) else {
            return Err(HandoffError::IdentityOutOfRange { index });
        };
        if previous.is_some_and(|p| index <= p) {
            return Err(HandoffError::IdentityRepeated { index });
        }
        previous = Some(index);
        let invalid = HandoffError::IdentityInvalid { index };
        let key = read::<ed25519::PublicKey>(id).ok_or(invalid)?;
        let signature = read::<ed25519::Signature>(signature).ok_or(invalid)?;
        if !key.verify(HANDOFF_NAMESPACE, &msg, &signature) {
            return Err(invalid);
        }
    }
    let need = quorum(handoff.new_set.len());
    let got = handoff.identity_signatures.len() as u32;
    if got < need {
        return Err(HandoffError::TooFewIdentities { need, got });
    }
    Ok(())
}

/// One term as a client holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Link {
    /// The last height of the term before this one; 0 for the first term.
    takeover: u64,
    key: Vec<u8>,
    set: Vec<OperatorId>,
}

/// What a client holds: the first block's key and set, and every handoff it has checked since
/// (GDD 10.4: "a client holds the current key, reached from the first block by a chain of
/// handoffs that anyone can check").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChain {
    chain_id: [u8; 32],
    links: Vec<Link>,
}

impl KeyChain {
    /// A client at the first block: the chain's id, and term 0's key and set.
    pub fn new(chain_id: [u8; 32], genesis_key: Vec<u8>, genesis_set: Vec<OperatorId>) -> Self {
        Self {
            chain_id,
            links: vec![Link {
                takeover: 0,
                key: genesis_key,
                set: genesis_set,
            }],
        }
    }

    fn last(&self) -> &Link {
        self.links.last().expect("a key chain has its first term")
    }

    /// Follows one handoff: checks it against the current term ([`verify_after`]) and, if it
    /// holds, makes its key and set the current ones. A refused handoff changes nothing.
    pub fn accept(&mut self, handoff: &Handoff) -> Result<(), HandoffError> {
        let last = self.last();
        verify_after(
            handoff,
            &self.chain_id,
            self.term(),
            last.takeover,
            &last.key,
        )?;
        self.links.push(Link {
            takeover: handoff.takeover_height,
            key: handoff.new_key.clone(),
            set: handoff.new_set.clone(),
        });
        Ok(())
    }

    /// The current term's number.
    pub fn term(&self) -> u64 {
        self.links.len() as u64 - 1
    }

    /// The current term's encoded group public key.
    pub fn key(&self) -> &[u8] {
        &self.last().key
    }

    /// The current term's set, ascending.
    pub fn set(&self) -> &[OperatorId] {
        &self.last().set
    }

    /// Which term's key signs the block at `height`, and that key. Term `t` signs the heights
    /// above its own takeover height up to and including the next term's; the first term also
    /// signs height 0. A height above the last takeover this client has followed is answered with
    /// the current term, which is all the client can know, so the answer is always `Some`.
    pub fn key_at(&self, height: u64) -> Option<(u64, &[u8])> {
        let term = self
            .links
            .iter()
            .rposition(|link| link.takeover < height)
            .unwrap_or(0);
        Some((term as u64, &self.links[term].key[..]))
    }
}
