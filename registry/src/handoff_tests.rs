//! Tests of the chain of handoffs (GDD 10.4), with real threshold and identity keys.

use crate::handoff::*;
use commonware_codec::{Copying, DecodeExt, Encode};
use commonware_cryptography::{
    bls12381::{
        dkg::feldman_desmedt::deal_anonymous,
        primitives::{
            group::Share,
            sharing::{Mode, Sharing},
            variant::{MinSig, PartialSignature},
        },
    },
    ed25519, Signer,
};
use commonware_utils::{N3f1, NZU32};
use proptest::prelude::*;
use rand::{rngs::StdRng, SeedableRng};

pub(crate) const CHAIN: [u8; 32] = [7; 32];

/// A threshold key dealt among `n`, and every share of it.
pub(crate) type Deal = (Sharing<MinSig>, Vec<Share>);

pub(crate) fn deal(seed: u64, n: u32) -> Deal {
    deal_anonymous::<MinSig, N3f1>(StdRng::seed_from_u64(seed), Mode::NonZeroCounter, NZU32!(n))
}

pub(crate) fn group_key(deal: &Deal) -> Vec<u8> {
    deal.0.public().encode().to_vec()
}

pub(crate) fn id_of(key: &ed25519::PrivateKey) -> OperatorId {
    key.public_key()
        .as_ref()
        .try_into()
        .expect("an ed25519 key is 32 bytes")
}

/// Identity keys from seeds, ascending by public key, as a set lists them.
pub(crate) fn identities(seeds: std::ops::Range<u64>) -> Vec<ed25519::PrivateKey> {
    let mut keys: Vec<_> = seeds.map(ed25519::PrivateKey::from_seed).collect();
    keys.sort_by_key(id_of);
    keys
}

fn quorum(n: usize) -> usize {
    n - (n - 1) / 3
}

/// A handoff signed as the design asks: by a quorum of the old key's shares, and by a quorum of
/// the new set's identity keys.
pub(crate) fn build(
    chain_id: &[u8; 32],
    term: u64,
    takeover_height: u64,
    old: &Deal,
    new_key: Vec<u8>,
    new_set: &[ed25519::PrivateKey],
) -> Handoff {
    let set: Vec<OperatorId> = new_set.iter().map(id_of).collect();
    let msg = message(chain_id, term, takeover_height, &new_key, &set);
    let partials: Vec<Vec<u8>> = old
        .1
        .iter()
        .take(old.0.required() as usize)
        .map(|share| sign_partial(share, &msg))
        .collect();
    for partial in &partials {
        assert!(verify_partial(&old.0, partial, &msg).is_some());
    }
    let identity_signatures = new_set
        .iter()
        .enumerate()
        .take(quorum(new_set.len()))
        .map(|(index, key)| (index as u32, sign_identity(key, &msg)))
        .collect();
    Handoff {
        term,
        takeover_height,
        new_key,
        new_set: set,
        old_signature: recover(&old.0, &partials).expect("a quorum recovers"),
        identity_signatures,
    }
}

/// Genesis with seven validators, and a valid handoff into term 1 among seven others.
struct Fixture {
    old: Deal,
    new_set: Vec<ed25519::PrivateKey>,
    handoff: Handoff,
}

fn fixture() -> Fixture {
    let old = deal(1, 7);
    let new_set = identities(10..17);
    let handoff = build(&CHAIN, 1, 100, &old, group_key(&deal(2, 7)), &new_set);
    Fixture {
        old,
        new_set,
        handoff,
    }
}

impl Fixture {
    fn verify(&self, handoff: &Handoff) -> Result<(), HandoffError> {
        verify(handoff, &CHAIN, 0, &group_key(&self.old))
    }

    /// Signs a changed handoff afresh, so that only the fault under test is wrong.
    fn resign(&self, change: impl FnOnce(&mut Handoff)) -> Handoff {
        let mut handoff = self.handoff.clone();
        change(&mut handoff);
        let msg = handoff.message(&CHAIN);
        let partials: Vec<Vec<u8>> = self
            .old
            .1
            .iter()
            .take(5)
            .map(|share| sign_partial(share, &msg))
            .collect();
        handoff.old_signature = recover(&self.old.0, &partials).unwrap();
        handoff
    }
}

#[test]
fn a_chain_of_three_handoffs_is_followed_from_genesis() {
    // The set changes size on the way: 7 -> 7 -> 7 -> 10.
    let deals = [deal(1, 7), deal(2, 7), deal(3, 7), deal(4, 10)];
    let sets = [
        identities(0..7),
        identities(10..17),
        identities(12..19),
        identities(20..30),
    ];
    let ids = |i: usize| sets[i].iter().map(id_of).collect::<Vec<_>>();
    let mut chain = KeyChain::new(CHAIN, group_key(&deals[0]), ids(0));
    assert_eq!(chain.term(), 0);
    assert_eq!(chain.key(), &group_key(&deals[0])[..]);
    assert_eq!(chain.set(), &ids(0)[..]);

    for (term, takeover) in [(1usize, 100u64), (2, 250), (3, 251)] {
        let handoff = build(
            &CHAIN,
            term as u64,
            takeover,
            &deals[term - 1],
            group_key(&deals[term]),
            &sets[term],
        );
        assert_eq!(chain.accept(&handoff), Ok(()));
        assert_eq!(chain.term(), term as u64);
        assert_eq!(chain.key(), &group_key(&deals[term])[..]);
        assert_eq!(chain.set(), &ids(term)[..]);
    }
    assert_eq!(chain.set().len(), 10);
}

#[test]
fn key_at_follows_the_takeover_heights() {
    let deals = [deal(1, 7), deal(2, 7), deal(3, 7)];
    let set = identities(0..7);
    let ids: Vec<OperatorId> = set.iter().map(id_of).collect();
    let mut chain = KeyChain::new(CHAIN, group_key(&deals[0]), ids);
    let term = |chain: &KeyChain, height| chain.key_at(height).map(|(term, _)| term);

    // Before any handoff every height is the first term's.
    assert_eq!(term(&chain, 0), Some(0));
    assert_eq!(term(&chain, u64::MAX), Some(0));

    chain
        .accept(&build(
            &CHAIN,
            1,
            100,
            &deals[0],
            group_key(&deals[1]),
            &set,
        ))
        .unwrap();
    chain
        .accept(&build(
            &CHAIN,
            2,
            101,
            &deals[1],
            group_key(&deals[2]),
            &set,
        ))
        .unwrap();
    // Term t signs the heights in (takeover_t, takeover_t+1].
    assert_eq!(term(&chain, 0), Some(0));
    assert_eq!(term(&chain, 1), Some(0));
    assert_eq!(term(&chain, 100), Some(0));
    assert_eq!(term(&chain, 101), Some(1));
    assert_eq!(term(&chain, 102), Some(2));
    assert_eq!(term(&chain, u64::MAX), Some(2));
    assert_eq!(chain.key_at(100).unwrap().1, &group_key(&deals[0])[..]);
    assert_eq!(chain.key_at(101).unwrap().1, &group_key(&deals[1])[..]);
    assert_eq!(chain.key_at(102).unwrap().1, &group_key(&deals[2])[..]);
}

#[test]
fn a_valid_handoff_verifies() {
    let f = fixture();
    assert_eq!(f.verify(&f.handoff), Ok(()));
}

#[test]
fn refuses_a_wrong_term_number() {
    let f = fixture();
    let handoff = f.resign(|h| h.term = 2);
    assert_eq!(
        f.verify(&handoff),
        Err(HandoffError::WrongTerm {
            expected: 1,
            got: 2
        })
    );
    // The same handoff is not a handoff out of term 1 either: the key is not term 1's.
    assert_eq!(
        verify(&f.handoff, &CHAIN, 1, &group_key(&f.old)),
        Err(HandoffError::WrongTerm {
            expected: 2,
            got: 1
        })
    );
}

#[test]
fn refuses_a_takeover_height_not_above_the_previous_one() {
    let f = fixture();
    let handoff = f.resign(|h| h.takeover_height = 0);
    assert_eq!(
        f.verify(&handoff),
        Err(HandoffError::TakeoverNotAfter {
            previous: 0,
            got: 0
        })
    );

    // A key chain holds the previous takeover height and refuses one that is not above it.
    let mut chain = KeyChain::new(CHAIN, group_key(&f.old), vec![[1; 32]]);
    chain.accept(&f.handoff).unwrap();
    let second = deal(2, 7);
    let stale = build(&CHAIN, 2, 100, &second, group_key(&deal(3, 7)), &f.new_set);
    let before = chain.clone();
    assert_eq!(
        chain.accept(&stale),
        Err(HandoffError::TakeoverNotAfter {
            previous: 100,
            got: 100
        })
    );
    assert_eq!(chain, before, "a refused handoff changes nothing");
    let next = build(&CHAIN, 2, 101, &second, group_key(&deal(3, 7)), &f.new_set);
    assert_eq!(chain.accept(&next), Ok(()));
}

#[test]
fn refuses_an_empty_set() {
    let f = fixture();
    let handoff = f.resign(|h| {
        h.new_set.clear();
        h.identity_signatures.clear();
    });
    assert_eq!(f.verify(&handoff), Err(HandoffError::EmptySet));
}

#[test]
fn refuses_a_set_that_is_not_strictly_ascending() {
    let f = fixture();
    let swapped = f.resign(|h| h.new_set.swap(0, 1));
    assert_eq!(f.verify(&swapped), Err(HandoffError::SetNotAscending));
    let repeated = f.resign(|h| h.new_set[1] = h.new_set[0]);
    assert_eq!(f.verify(&repeated), Err(HandoffError::SetNotAscending));
}

#[test]
fn refuses_a_new_key_that_does_not_decode() {
    let f = fixture();
    for bad in [vec![], vec![0xff; 96], vec![1, 2, 3]] {
        let handoff = f.resign(|h| h.new_key = bad);
        assert_eq!(f.verify(&handoff), Err(HandoffError::BadKey));
    }
    // Trailing bytes after a good key are not a key.
    let handoff = f.resign(|h| h.new_key.push(0));
    assert_eq!(f.verify(&handoff), Err(HandoffError::BadKey));
}

#[test]
fn refuses_an_old_key_that_does_not_decode() {
    let f = fixture();
    assert_eq!(
        verify(&f.handoff, &CHAIN, 0, &[0xff; 96]),
        Err(HandoffError::BadOldKey)
    );
}

#[test]
fn refuses_a_bad_threshold_signature() {
    let f = fixture();
    let bad = Err(HandoffError::BadThresholdSignature);

    // Another key's signature.
    let other = deal(9, 7);
    let forged = build(
        &CHAIN,
        1,
        100,
        &other,
        f.handoff.new_key.clone(),
        &f.new_set,
    );
    assert_eq!(f.verify(&forged), bad);

    // A signature over another message: the height was changed after signing.
    let mut moved = f.handoff.clone();
    moved.takeover_height += 1;
    assert_eq!(f.verify(&moved), bad);

    // Bytes that are no signature at all.
    let mut garbage = f.handoff.clone();
    garbage.old_signature = vec![0; 48];
    assert_eq!(f.verify(&garbage), bad);
    garbage.old_signature.clear();
    assert_eq!(f.verify(&garbage), bad);

    // The right handoff against the wrong old key.
    assert_eq!(verify(&f.handoff, &CHAIN, 0, &group_key(&other)), bad);
}

#[test]
fn a_handoff_signed_by_fewer_than_a_quorum_of_old_shares_does_not_verify() {
    let f = fixture();
    let msg = f.handoff.message(&CHAIN);
    assert_eq!(f.old.0.required(), 5, "the quorum of seven");
    let partials: Vec<Vec<u8>> = f.old.1.iter().map(|s| sign_partial(s, &msg)).collect();

    // Four shares, or five copies of one share, recover nothing.
    assert_eq!(
        recover(&f.old.0, &partials[..4]),
        Err(HandoffError::TooFewPartials)
    );
    let copies = vec![partials[0].clone(); 5];
    assert_eq!(
        recover(&f.old.0, &copies),
        Err(HandoffError::TooFewPartials)
    );

    // And what four signers can produce is not the old key's signature: neither one partial,
    // nor a signature recovered under a sharing of their own.
    let mut handoff = f.handoff.clone();
    handoff.old_signature = PartialSignature::<MinSig>::decode(Copying(&partials[0]))
        .unwrap()
        .value
        .encode()
        .to_vec();
    assert_eq!(f.verify(&handoff), Err(HandoffError::BadThresholdSignature));

    // Any five do recover it, and it is the same signature whichever five.
    let first = recover(&f.old.0, &partials[..5]).unwrap();
    let last = recover(&f.old.0, &partials[2..]).unwrap();
    assert_eq!(first, last);
    assert_eq!(first, f.handoff.old_signature);
}

#[test]
fn recover_refuses_a_partial_that_does_not_decode() {
    let f = fixture();
    let msg = f.handoff.message(&CHAIN);
    let mut partials: Vec<Vec<u8>> = f.old.1.iter().map(|s| sign_partial(s, &msg)).collect();
    partials[0].truncate(10);
    assert_eq!(recover(&f.old.0, &partials), Err(HandoffError::BadPartial));
}

#[test]
fn verify_partial_names_the_signer_and_refuses_another_message() {
    let f = fixture();
    let msg = f.handoff.message(&CHAIN);
    for share in &f.old.1 {
        let partial = sign_partial(share, &msg);
        assert_eq!(
            verify_partial(&f.old.0, &partial, &msg),
            Some(share.index.get())
        );
        assert_eq!(verify_partial(&f.old.0, &partial, b"another message"), None);
        assert_eq!(verify_partial(&deal(9, 7).0, &partial, &msg), None);
        assert_eq!(verify_partial(&f.old.0, &partial[1..], &msg), None);
    }
}

#[test]
fn refuses_an_identity_signature_out_of_range() {
    let f = fixture();
    let mut handoff = f.handoff.clone();
    handoff.identity_signatures.last_mut().unwrap().0 = 7;
    assert_eq!(
        f.verify(&handoff),
        Err(HandoffError::IdentityOutOfRange { index: 7 })
    );
}

#[test]
fn refuses_a_repeated_identity_signature() {
    let f = fixture();
    // One validator's signature given twice does not count twice.
    let mut repeated = f.handoff.clone();
    repeated.identity_signatures[1] = repeated.identity_signatures[0].clone();
    assert_eq!(
        f.verify(&repeated),
        Err(HandoffError::IdentityRepeated { index: 0 })
    );
    // Nor may the signatures be out of order.
    let mut swapped = f.handoff.clone();
    swapped.identity_signatures.swap(0, 1);
    assert_eq!(
        f.verify(&swapped),
        Err(HandoffError::IdentityRepeated { index: 0 })
    );
}

#[test]
fn refuses_an_invalid_identity_signature() {
    let f = fixture();
    let msg = f.handoff.message(&CHAIN);
    let invalid = Err(HandoffError::IdentityInvalid { index: 2 });

    // Another validator's signature in this validator's name.
    let mut borrowed = f.handoff.clone();
    borrowed.identity_signatures[2].1 = sign_identity(&f.new_set[3], &msg);
    assert_eq!(f.verify(&borrowed), invalid);

    // A signature over another message.
    let mut other = f.handoff.clone();
    other.identity_signatures[2].1 = sign_identity(&f.new_set[2], b"another message");
    assert_eq!(f.verify(&other), invalid);

    // Bytes that are no signature.
    let mut garbage = f.handoff.clone();
    garbage.identity_signatures[2].1 = vec![1; 10];
    assert_eq!(f.verify(&garbage), invalid);
}

#[test]
fn refuses_fewer_identity_signatures_than_the_new_sets_quorum() {
    let f = fixture();
    let mut handoff = f.handoff.clone();
    assert_eq!(handoff.identity_signatures.len(), 5);
    handoff.identity_signatures.pop();
    assert_eq!(
        f.verify(&handoff),
        Err(HandoffError::TooFewIdentities { need: 5, got: 4 })
    );

    // The quorum is the new set's: ten validators need seven signatures.
    let ten = identities(20..30);
    let mut handoff = build(&CHAIN, 1, 100, &f.old, group_key(&deal(4, 10)), &ten);
    assert_eq!(handoff.identity_signatures.len(), 7);
    assert_eq!(f.verify(&handoff), Ok(()));
    handoff.identity_signatures.remove(0);
    assert_eq!(
        f.verify(&handoff),
        Err(HandoffError::TooFewIdentities { need: 7, got: 6 })
    );
}

#[test]
fn a_handoff_replayed_on_another_chain_fails() {
    let f = fixture();
    let other_chain = [8; 32];
    assert_eq!(
        verify(&f.handoff, &other_chain, 0, &group_key(&f.old)),
        Err(HandoffError::BadThresholdSignature)
    );
    let mut chain = KeyChain::new(other_chain, group_key(&f.old), vec![[1; 32]]);
    assert_eq!(
        chain.accept(&f.handoff),
        Err(HandoffError::BadThresholdSignature)
    );
    assert_eq!(chain.term(), 0);
}

#[test]
fn signatures_are_made_under_the_handoff_namespace() {
    // A signature over the same bytes under another namespace is not a handoff signature.
    let f = fixture();
    let msg = f.handoff.message(&CHAIN);
    let mut handoff = f.handoff.clone();
    handoff.identity_signatures[0].1 = f.new_set[0].sign(b"OTHER", &msg).encode().to_vec();
    assert_eq!(
        f.verify(&handoff),
        Err(HandoffError::IdentityInvalid { index: 0 })
    );
    assert_eq!(HANDOFF_NAMESPACE, b"DRAUPNIR_HANDOFF");
}

#[test]
fn the_message_binds_every_field() {
    let set = [[1u8; 32], [2u8; 32]];
    let base = message(&CHAIN, 1, 100, b"key", &set);
    assert_ne!(base, message(&[8; 32], 1, 100, b"key", &set));
    assert_ne!(base, message(&CHAIN, 2, 100, b"key", &set));
    assert_ne!(base, message(&CHAIN, 1, 101, b"key", &set));
    assert_ne!(base, message(&CHAIN, 1, 100, b"kez", &set));
    assert_ne!(base, message(&CHAIN, 1, 100, b"key", &set[..1]));
    // The key's length is in the message, so key bytes cannot be passed off as set bytes.
    let mut long = b"key".to_vec();
    long.extend_from_slice(&[0, 0, 0, 2]);
    assert_ne!(base, message(&CHAIN, 1, 100, &long, &set));
}

#[test]
fn a_handoff_has_one_byte_form() {
    let f = fixture();
    let bytes = f.handoff.encode();
    assert_eq!(Handoff::decode(&bytes), Some(f.handoff.clone()));
    // Truncated or extended bytes are refused.
    for cut in 0..bytes.len() {
        assert_eq!(Handoff::decode(&bytes[..cut]), None, "cut at {cut}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(Handoff::decode(&longer), None);
    // A count that the bytes cannot hold is refused without allocating for it.
    let mut forged = bytes;
    forged[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(Handoff::decode(&forged), None);
}

fn arb_handoff() -> impl Strategy<Value = Handoff> {
    (
        any::<u64>(),
        any::<u64>(),
        proptest::collection::vec(any::<u8>(), 0..120),
        proptest::collection::vec(any::<[u8; 32]>(), 0..12),
        proptest::collection::vec(any::<u8>(), 0..120),
        proptest::collection::vec(
            (any::<u32>(), proptest::collection::vec(any::<u8>(), 0..70)),
            0..12,
        ),
    )
        .prop_map(
            |(term, takeover_height, new_key, new_set, old_signature, identity_signatures)| {
                Handoff {
                    term,
                    takeover_height,
                    new_key,
                    new_set,
                    old_signature,
                    identity_signatures,
                }
            },
        )
}

proptest! {
    /// encode -> decode -> encode is the identity, for any handoff, valid or not.
    #[test]
    fn prop_handoff_encoding_round_trips(handoff in arb_handoff()) {
        let bytes = handoff.encode();
        let decoded = Handoff::decode(&bytes);
        prop_assert_eq!(decoded.as_ref(), Some(&handoff));
        prop_assert_eq!(decoded.unwrap().encode(), bytes);
    }

    /// Arbitrary bytes either do not decode or decode to a handoff with exactly those bytes.
    #[test]
    fn prop_decode_accepts_only_canonical_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        if let Some(handoff) = Handoff::decode(&bytes) {
            prop_assert_eq!(handoff.encode(), bytes);
        }
    }

    /// An arbitrary handoff never verifies against a real key.
    #[test]
    fn prop_a_forged_handoff_never_verifies(mut handoff in arb_handoff()) {
        handoff.term = 1;
        let old = deal(1, 7);
        prop_assert!(verify(&handoff, &CHAIN, 0, &group_key(&old)).is_err());
    }
}
