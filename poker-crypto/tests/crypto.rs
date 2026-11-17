//! `mine-poker-crypto`'s set: canonical codecs take only canonical encodings, PoP and DLEQ
//! verify against every field they bind and reject what binds elsewhere, the deck's points are
//! canonical card encodings, and the toy shuffle backend verifies a correct proof while
//! refusing tampered decks, proofs and bound hashes. Everything runs against the public API;
//! the prover paths used here exist only under this crate's dev features.
use mine_poker_crypto::ctx::Hash;
#[cfg(all(feature = "toy", debug_assertions))]
use mine_poker_crypto::deck::Cipher;
use mine_poker_crypto::group::Scalar;
use mine_poker_crypto::{ctx, deck, group, key, reveal, shuffle};

fn h(b: u8) -> Hash {
    [b; 32]
}

/// The `h0` a test hand binds to.
fn h0() -> Hash {
    ctx::hand_ctx(&h(1), &h(2), 7, 9, &[h(3), h(4)])
}

fn seat(seat: u8) -> (Scalar, mine_poker_crypto::group::G1) {
    // Test secrets: each seat's own derivation seed, kept out of every public structure.
    key::share_from_seed(&h(0x60 + seat), seat)
}

#[test]
fn group_codecs_roundtrip_and_reject() {
    let g = group::generator();
    let bytes = group::point_encode(&g);
    assert_eq!(bytes.len(), group::POINT_BYTES);
    assert!(group::point_eq(&group::point_decode(&bytes).unwrap(), &g));
    assert!(group::point_decode(&bytes[..47]).is_err());
    assert!(group::point_decode(&[0u8; group::POINT_BYTES]).is_err());
    let mut bad = bytes;
    bad[0] = 0xff;
    assert!(group::point_decode(&bad).is_err());

    let s = group::scalar_map(b"t", b"scalar");
    let sb = group::scalar_encode(&s);
    assert_eq!(sb.len(), group::SCALAR_BYTES);
    assert!(group::point_decode(&[0u8; 0]).is_err());
    assert!(group::scalar_decode(&sb[..31]).is_err());
    assert!(group::scalar_decode(&[0xffu8; group::SCALAR_BYTES]).is_err());
    assert!(group::point_eq(
        &group::mul(&g, &s),
        &group::mul(&group::generator(), &s)
    ));
}

#[test]
fn ctx_binds_every_field() {
    let a = h0();
    assert_ne!(a, ctx::hand_ctx(&h(8), &h(2), 7, 9, &[h(3), h(4)]));
    assert_ne!(a, ctx::hand_ctx(&h(1), &h(8), 7, 9, &[h(3), h(4)]));
    assert_ne!(a, ctx::hand_ctx(&h(1), &h(2), 8, 9, &[h(3), h(4)]));
    assert_ne!(a, ctx::hand_ctx(&h(1), &h(2), 7, 10, &[h(3), h(4)]));
    assert_ne!(a, ctx::hand_ctx(&h(1), &h(2), 7, 9, &[h(4), h(3)]));
    let e = ctx::extend(&a, "key", &[ctx::call_hash(b"{}")]);
    assert_ne!(e, a);
    assert_ne!(e, ctx::extend(&a, "other", &[ctx::call_hash(b"{}")]));
    assert_ne!(e, ctx::extend(&a, "key", &[ctx::call_hash(b"{\"x\":1}")]));
}

#[test]
fn key_share_pop_verifies_and_rejects() {
    let h0 = h0();
    let (x0, y0) = seat(0);
    let (x1, y1) = seat(1);
    let pop0 = key::prove_pop(&h0, 0, &x0);
    let pop1 = key::prove_pop(&h0, 1, &x1);
    assert!(key::verify_pop(&h0, 0, &y0, &pop0).is_ok());
    assert!(key::verify_pop(&h0, 1, &y1, &pop1).is_ok());
    // The joint key is the shares' sum.
    let joint = group::add(&y0, &y1);
    assert!(group::point_eq(
        &joint,
        &group::add(
            &group::mul(&group::generator(), &x0),
            &group::mul(&group::generator(), &x1)
        )
    ));

    // Malicious set: another seat's proof, another hash, the wrong pub, a swapped pair.
    assert!(key::verify_pop(&h0, 1, &y0, &pop0).is_err());
    assert!(key::verify_pop(&h(9), 0, &y0, &pop0).is_err());
    assert!(key::verify_pop(&h0, 0, &y1, &pop0).is_err());
    assert!(key::verify_pop(&h0, 0, &y0, &pop1).is_err());
    assert!(key::verify_pop(
        &h0,
        0,
        &y0,
        &key::Pop {
            r: pop1.r.clone(),
            z: pop0.z.clone()
        }
    )
    .is_err());
    let enc = key::pop_encode(&pop0);
    assert_eq!(enc.len(), key::POP_BYTES);
    assert_eq!(key::pop_decode(&enc).unwrap(), pop0);
    assert!(key::pop_decode(&enc[..enc.len() - 1]).is_err());
    let mut bad = enc;
    bad[0] = 0xff;
    assert!(key::pop_decode(&bad).is_err());
}

#[test]
fn deck_is_canonical_and_indexed() {
    let h0 = h0();
    let (x0, y0) = seat(0);
    let (x1, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let d = deck::initial_deck(&h0, &joint);
    assert_eq!(d.len(), deck::CARDS);
    let mut seen = std::collections::BTreeSet::new();
    for (j, c) in d.iter().enumerate() {
        // V - T_0 - T_1 decodes to this position's card point.
        let t0 = group::mul(&c.u, &x0);
        let t1 = group::mul(&c.u, &x1);
        let m = group::sub(&c.v, &group::add(&t0, &t1));
        assert_eq!(deck::card_index(&m), Some(j as u8));
        // Each ciphertext's U differs; every point is canonical.
        assert!(seen.insert(group::point_encode(&c.u)));
        assert!(group::point_decode(&group::point_encode(&c.v)).is_ok());
    }
    let enc = deck::deck_encode(&d);
    assert_eq!(enc.len(), deck::DECK_BYTES);
    assert!(deck::deck_decode(&enc).is_ok());
    assert!(deck::deck_decode(&enc[..enc.len() - 48]).is_err());
    let mut bad = enc.clone();
    bad[0] = 0xff;
    assert!(deck::deck_decode(&bad).is_err());
    // A different joint key makes a different deck — a replayed deck binds nowhere else.
    let other = deck::initial_deck(&h0, &y0);
    assert_ne!(deck::deck_encode(&other), enc);
}

#[test]
fn dleq_tokens_verify_and_reject() {
    let h0 = h0();
    let phase = ctx::extend(&h0, "holes", &[]);
    let (x0, y0) = seat(0);
    let (x1, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let d = deck::initial_deck(&h0, &joint);
    let pos = 3u8;

    let (t0, p0) = reveal::prove_token(&phase, 0, pos, &y0, &d[pos as usize].u, &x0);
    let (t1, p1) = reveal::prove_token(&phase, 1, pos, &y1, &d[pos as usize].u, &x1);
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &d[pos as usize].u, &t0, &p0).is_ok());
    assert!(reveal::verify_dleq(&phase, 1, pos, &y1, &d[pos as usize].u, &t1, &p1).is_ok());
    // The two tokens decode the position's card publicly.
    let m = group::sub(&d[pos as usize].v, &group::add(&t0, &t1));
    assert_eq!(deck::card_index(&m), Some(pos));

    // Malicious set: each bound field moved, the other seat's proof, another position's token.
    let u = d[pos as usize].u;
    let rejections = [
        reveal::verify_dleq(&h(9), 0, pos, &y0, &u, &t0, &p0),
        reveal::verify_dleq(&phase, 1, pos, &y0, &u, &t0, &p0),
        reveal::verify_dleq(&phase, 0, pos + 1, &y0, &u, &t0, &p0),
        reveal::verify_dleq(&phase, 0, pos, &y1, &u, &t0, &p0),
        reveal::verify_dleq(&phase, 0, pos, &y0, &d[4].u, &t0, &p0),
        reveal::verify_dleq(&phase, 0, pos, &y0, &u, &t1, &p0),
        reveal::verify_dleq(&phase, 0, pos, &y0, &u, &t0, &p1),
        reveal::verify_dleq(&phase, 0, pos, &y0, &u, &t1, &p1),
    ];
    assert!(rejections.iter().all(|r| r.is_err()), "{rejections:?}");

    let enc = reveal::dleq_encode(&p0);
    assert_eq!(enc.len(), reveal::DLEQ_BYTES);
    assert_eq!(reveal::dleq_decode(&enc).unwrap(), p0);
    assert!(reveal::dleq_decode(&enc[..enc.len() - 1]).is_err());
    let mut bad = enc;
    bad[0] = 0xff;
    assert!(reveal::dleq_decode(&bad).is_err());
    // A token made for the wrong x verifies nowhere.
    let (t_bad, p_bad) = reveal::prove_token(&phase, 0, pos, &y0, &u, &x1);
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &u, &t_bad, &p_bad).is_err());
}

#[cfg(all(feature = "toy", debug_assertions))]
#[test]
fn toy_shuffle_verifies_and_rejects() {
    let h0 = h0();
    let (x0, y0) = seat(0);
    let (_x1, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let inn = deck::initial_deck(&h0, &joint);
    let hk = ctx::extend(&h0, "key", &[]);

    let perm = shuffle::toy_perm(&hk, 0);
    let mut seen = [false; deck::CARDS];
    for &p in &perm {
        assert!((p as usize) < deck::CARDS);
        assert!(!seen[p as usize]);
        seen[p as usize] = true;
    }
    let masks = shuffle::toy_masks(&hk, 0);
    assert_eq!(masks.len(), deck::CARDS);
    let (out, proof) = shuffle::prove_shuffle(&hk, &inn, &perm, &masks, &joint).unwrap();
    assert!(shuffle::verify_shuffle(&hk, &inn, &out, &proof, &joint).is_ok());
    assert_eq!(proof.len(), shuffle::TOY_PROOF_BYTES);
    // The masks rerandomise: the output is not the bare permutation.
    let permuted: [Cipher; deck::CARDS] = std::array::from_fn(|j| inn[perm[j] as usize]);
    assert_ne!(deck::deck_encode(&out), deck::deck_encode(&permuted));

    // A second shuffle on top verifies under the next phase's hash.
    let hk2 = ctx::extend(&hk, "shuffle0", &[]);
    let (out2, proof2) = shuffle::prove_shuffle(
        &hk2,
        &out,
        &shuffle::toy_perm(&hk2, 1),
        &shuffle::toy_masks(&hk2, 1),
        &joint,
    )
    .unwrap();
    assert!(shuffle::verify_shuffle(&hk2, &out, &out2, &proof2, &joint).is_ok());

    // Malicious set.
    let mut tampered = out;
    tampered[0] = Cipher {
        u: group::generator(),
        v: out[0].v,
    };
    let mut bad_proof = proof.clone();
    *bad_proof.last_mut().unwrap() ^= 1;
    let mut no_perm = proof.clone();
    for b in &mut no_perm[32..32 + deck::CARDS] {
        *b = 0;
    }
    let rejections = [
        shuffle::verify_shuffle(&h(9), &inn, &out, &proof, &joint),
        shuffle::verify_shuffle(&hk2, &inn, &out, &proof, &joint),
        shuffle::verify_shuffle(&hk, &out, &inn, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &tampered, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &inn, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &bad_proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &no_perm, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &proof[..proof.len() - 1], &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &proof, &y0),
    ];
    assert!(rejections.iter().all(|r| r.is_err()), "{rejections:?}");
    // The toy marker is the release-absence anchor: true only where toy is compiled in.
    assert!(shuffle::TOY);
}

#[test]
fn a_proof_bound_to_one_hand_verifies_on_no_other() {
    // Two hands with the same roster differ in h0; every proof made under one fails on the other.
    let a = h0();
    let b = ctx::hand_ctx(&h(1), &h(2), 7, 10, &[h(3), h(4)]);
    let (x, y) = seat(0);
    let pop = key::prove_pop(&a, 0, &x);
    assert!(key::verify_pop(&b, 0, &y, &pop).is_err());
    let joint = y;
    let d = deck::initial_deck(&a, &joint);
    let hk = ctx::extend(&a, "key", &[]);
    let (t, p) = reveal::prove_token(&hk, 0, 0, &y, &d[0].u, &x);
    let hk_b = ctx::extend(&b, "key", &[]);
    assert!(reveal::verify_dleq(&hk_b, 0, 0, &y, &d[0].u, &t, &p).is_err());
}

/// The release-absence test of POKER-HEADSUP §4.2 and the F6 build matrix: compiled wherever
/// the toy backend is absent — no `toy` feature, or a release profile where debug assertions
/// are off even with it. The crate's dev-dependency turns `toy` on for these tests, so this
/// body runs under `cargo test --release` and in every non-test build.
#[cfg(not(all(feature = "toy", debug_assertions)))]
#[test]
fn the_toy_backend_is_absent() {
    assert!(!shuffle::TOY);
    // And verification fails closed: no proof bytes verify, however well-formed.
    let a = h0();
    let (_, y) = seat(0);
    let d = deck::initial_deck(&a, &y);
    let hk = ctx::extend(&a, "key", &[]);
    let proof = vec![0u8; shuffle::TOY_PROOF_BYTES];
    assert!(shuffle::verify_shuffle(&hk, &d, &d, &proof, &y).is_err());
}
