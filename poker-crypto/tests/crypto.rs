//! `mine-poker-crypto`'s qualification suite: canonical BLS12-381 G1/Fr codecs with subgroup
//! and infinity checks, PoP and DLEQ proofs bound to hand transcripts, the canonical deck, and
//! the real Bayer-Groth zero-knowledge permutation-plus-rerandomisation shuffle backend. Runs in
//! both debug and `--release` profiles with no `toy` feature.
use mine_poker_crypto::ctx::Hash;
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
fn group_codecs_roundtrip_and_reject_invalid_and_small_subgroup() {
    let g = group::generator();
    let bytes = group::point_encode(&g);
    assert_eq!(bytes.len(), group::POINT_BYTES);
    assert!(group::point_eq(&group::point_decode(&bytes).unwrap(), &g));
    assert!(group::point_decode(&bytes[..47]).is_err());
    assert!(group::point_decode(&[0u8; group::POINT_BYTES]).is_err());
    // Compressed point at infinity (0xc0 || 0x00*47) must be rejected.
    let mut inf = [0u8; group::POINT_BYTES];
    inf[0] = 0xc0;
    assert!(
        group::point_decode(&inf).is_err(),
        "compressed point at infinity must be rejected"
    );
    // Point (x = 0, y = 2) lies on BLS12-381 E(Fp): y^2 = x^3 + 4, has order 3, and is NOT in
    // the prime-order subgroup G1. Its compressed encoding (0x80 || 0x00*47) must be rejected.
    let mut order3_small_subgroup = [0u8; group::POINT_BYTES];
    order3_small_subgroup[0] = 0x80;
    assert!(
        group::point_decode(&order3_small_subgroup).is_err(),
        "on-curve order-3 cofactor point (0, 2) must fail subgroup check"
    );
    // Same x = 0 with the lexicographically larger y-coordinate (p - 2) is also order 3.
    let mut order3_neg = [0u8; group::POINT_BYTES];
    order3_neg[0] = 0xa0;
    assert!(
        group::point_decode(&order3_neg).is_err(),
        "on-curve order-3 cofactor point (0, -2) must fail subgroup check"
    );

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
fn commitment_generators_are_distinct_canonical_and_static() {
    let (h_blind_a, gens_a) = shuffle::commitment_generators();
    let (h_blind_b, gens_b) = shuffle::commitment_generators();
    // Same OnceLock static allocation across calls — zero Box::leak.
    assert!(std::ptr::eq(h_blind_a, h_blind_b));
    assert!(std::ptr::eq(gens_a, gens_b));

    let mut seen = std::collections::BTreeSet::new();
    let g_enc = group::point_encode(&group::generator());
    assert!(seen.insert(g_enc));

    let hb_enc = group::point_encode(h_blind_a);
    assert!(group::point_decode(&hb_enc).is_ok());
    assert!(seen.insert(hb_enc));

    for gen in gens_a {
        let enc = group::point_encode(gen);
        assert!(group::point_decode(&enc).is_ok());
        assert!(seen.insert(enc), "commitment generators must be distinct");
    }
    assert_eq!(seen.len(), 1 + 1 + deck::CARDS);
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
            r: pop1.r,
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

    let (t0, p0) = reveal::prove_token(&phase, 0, pos, &y0, &d[pos as usize].u, &x0).unwrap();
    let (t1, p1) = reveal::prove_token(&phase, 1, pos, &y1, &d[pos as usize].u, &x1).unwrap();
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
    // Proving with mismatched y != x·G fails closed, and a valid proof for x1 fails under y0.
    assert!(reveal::prove_token(&phase, 0, pos, &y0, &u, &x1).is_err());
    let (t_other, p_other) = reveal::prove_token(&phase, 0, pos, &y1, &u, &x1).unwrap();
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &u, &t_other, &p_other).is_err());
}

#[test]
fn prove_token_binds_nonce_to_y_u_and_rejects_mismatched_key() {
    let h0 = h0();
    let phase = ctx::extend(&h0, "holes", &[]);
    let (x0, y0) = seat(0);
    let (x1, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let d = deck::initial_deck(&h0, &joint);
    let pos = 3u8;
    let u_a = d[pos as usize].u;
    let u_b = d[(pos + 1) as usize].u;
    assert!(!group::point_eq(&u_a, &u_b));

    // Same (ctx, seat, pos, x, y) with distinct ciphertext components u_a != u_b MUST derive
    // distinct DLEQ nonces k (proven by distinct R1 = k·G).
    let (t_a, p_a) = reveal::prove_token(&phase, 0, pos, &y0, &u_a, &x0).unwrap();
    let (t_b, p_b) = reveal::prove_token(&phase, 0, pos, &y0, &u_b, &x0).unwrap();
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &u_a, &t_a, &p_a).is_ok());
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &u_b, &t_b, &p_b).is_ok());
    assert!(
        !group::point_eq(&p_a.r1, &p_b.r1),
        "distinct u must produce distinct DLEQ nonces k (R1 = k·G)"
    );

    // Distinct valid (x, y) pairs on the same (ctx, seat, pos, u) also yield distinct nonces k.
    let (t_y1, p_y1) = reveal::prove_token(&phase, 0, pos, &y1, &u_a, &x1).unwrap();
    assert!(reveal::verify_dleq(&phase, 0, pos, &y1, &u_a, &t_y1, &p_y1).is_ok());
    assert!(
        !group::point_eq(&p_a.r1, &p_y1.r1),
        "distinct (x, y) must produce distinct DLEQ nonces k"
    );

    // Mismatched y != x·G, zero secret, or identity points fail closed.
    assert!(reveal::prove_token(&phase, 0, pos, &y0, &u_a, &x1).is_err());
    assert!(reveal::prove_token(&phase, 0, pos, &y1, &u_a, &x0).is_err());
    assert!(reveal::prove_token(&phase, 0, pos, &y0, &u_a, &group::scalar_zero()).is_err());
    assert!(reveal::prove_token(&phase, 0, pos, &group::point_zero(), &u_a, &x0).is_err());
    assert!(reveal::prove_token(&phase, 0, pos, &y0, &group::point_zero(), &x0).is_err());
}

#[test]
fn verify_pop_and_dleq_reject_identity_points() {
    let h0 = h0();
    let phase = ctx::extend(&h0, "holes", &[]);
    let (x0, y0) = seat(0);
    let (_, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let d = deck::initial_deck(&h0, &joint);
    let pos = 0u8;
    let u = d[pos as usize].u;
    let zero_p = group::point_zero();
    let zero_s = group::scalar_zero();

    // P2: direct Rust calls to verify_pop with identity points (including z = 0) must fail.
    let pop_valid = key::prove_pop(&h0, 0, &x0);
    assert!(key::verify_pop(&h0, 0, &y0, &pop_valid).is_ok());
    assert!(
        key::verify_pop(
            &h0,
            0,
            &zero_p,
            &key::Pop {
                r: zero_p,
                z: zero_s.clone(),
            }
        )
        .is_err(),
        "verify_pop must reject identity pub and r with z = 0"
    );
    assert!(key::verify_pop(&h0, 0, &zero_p, &pop_valid).is_err());
    assert!(key::verify_pop(
        &h0,
        0,
        &y0,
        &key::Pop {
            r: zero_p,
            z: pop_valid.z.clone(),
        }
    )
    .is_err());

    // P2: direct Rust calls to verify_dleq with identity points (including z = 0) must fail.
    let (tok_valid, dleq_valid) = reveal::prove_token(&phase, 0, pos, &y0, &u, &x0).unwrap();
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &u, &tok_valid, &dleq_valid).is_ok());
    assert!(
        reveal::verify_dleq(
            &phase,
            0,
            pos,
            &zero_p,
            &zero_p,
            &zero_p,
            &reveal::Dleq {
                r1: zero_p,
                r2: zero_p,
                z: zero_s,
            }
        )
        .is_err(),
        "verify_dleq must reject all-identity points with z = 0"
    );
    assert!(reveal::verify_dleq(&phase, 0, pos, &zero_p, &u, &tok_valid, &dleq_valid).is_err());
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &zero_p, &tok_valid, &dleq_valid).is_err());
    assert!(reveal::verify_dleq(&phase, 0, pos, &y0, &u, &zero_p, &dleq_valid).is_err());
    assert!(reveal::verify_dleq(
        &phase,
        0,
        pos,
        &y0,
        &u,
        &tok_valid,
        &reveal::Dleq {
            r1: zero_p,
            r2: dleq_valid.r2,
            z: dleq_valid.z.clone(),
        }
    )
    .is_err());
    assert!(reveal::verify_dleq(
        &phase,
        0,
        pos,
        &y0,
        &u,
        &tok_valid,
        &reveal::Dleq {
            r1: dleq_valid.r1,
            r2: zero_p,
            z: dleq_valid.z,
        }
    )
    .is_err());
}

#[test]
fn real_bg12_shuffle_verifies_preserves_deck_and_rejects_forgeries() {
    let h0 = h0();
    let (x0, y0) = seat(0);
    let (x1, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let inn = deck::initial_deck(&h0, &joint);
    let hk = ctx::extend(&h0, "key", &[]);

    let perm0 = shuffle::sample_perm(&ctx::keccak(&[&hk, b"s0-perm"]));
    let masks0 = shuffle::sample_masks(&ctx::keccak(&[&hk, b"s0-masks"]));
    assert_eq!(masks0.len(), deck::CARDS);

    let (out, proof) = shuffle::prove_shuffle(&hk, &inn, &perm0, &masks0, &joint).unwrap();
    assert_eq!(proof.len(), shuffle::PROOF_BYTES);
    assert!(shuffle::verify_shuffle(&hk, &inn, &out, &proof, &joint).is_ok());

    // The masks rerandomise: the output is not the bare permutation.
    let permuted: [Cipher; deck::CARDS] = std::array::from_fn(|j| inn[perm0[j] as usize]);
    assert_ne!(deck::deck_encode(&out), deck::deck_encode(&permuted));

    // Zero-knowledge witness hygiene: neither the permutation bytes nor any mask scalar appears
    // in the proof bytes.
    assert!(
        !proof.windows(deck::CARDS).any(|w| w == perm0.as_slice()),
        "permutation bytes must never appear in the proof"
    );
    for m in &masks0 {
        let mb = group::scalar_encode(m);
        assert!(
            !proof.windows(group::SCALAR_BYTES).any(|w| w == mb),
            "mask scalar must never appear in the proof"
        );
    }

    // Randomized proving with different aux_seeds yields distinct proofs that both verify.
    let (out_a, proof_a) =
        shuffle::prove_shuffle_with_seed(&hk, &inn, &perm0, &masks0, &joint, &h(0x11)).unwrap();
    let (out_b, proof_b) =
        shuffle::prove_shuffle_with_seed(&hk, &inn, &perm0, &masks0, &joint, &h(0x22)).unwrap();
    assert_eq!(deck::deck_encode(&out_a), deck::deck_encode(&out_b));
    assert_ne!(proof_a, proof_b);
    assert!(shuffle::verify_shuffle(&hk, &inn, &out_a, &proof_a, &joint).is_ok());
    assert!(shuffle::verify_shuffle(&hk, &inn, &out_b, &proof_b, &joint).is_ok());

    // A second shuffle by seat 1 on top verifies under the next phase's hash and preserves all
    // 52 distinct cards under 2-of-2 decryption.
    let hk2 = ctx::extend(&hk, "shuffle0", &[]);
    let perm1 = shuffle::sample_perm(&ctx::keccak(&[&hk2, b"s1-perm"]));
    let masks1 = shuffle::sample_masks(&ctx::keccak(&[&hk2, b"s1-masks"]));
    let (out2, proof2) = shuffle::prove_shuffle(&hk2, &out, &perm1, &masks1, &joint).unwrap();
    assert!(shuffle::verify_shuffle(&hk2, &out, &out2, &proof2, &joint).is_ok());

    let mut decoded_cards = std::collections::BTreeSet::new();
    for (pos, c) in out2.iter().enumerate() {
        let t0 = group::mul(&c.u, &x0);
        let t1 = group::mul(&c.u, &x1);
        let m = group::sub(&c.v, &group::add(&t0, &t1));
        let card = deck::card_index(&m).expect("shuffled ciphertext decodes to a valid card");
        let expected = perm0[perm1[pos] as usize];
        assert_eq!(card, expected);
        assert!(decoded_cards.insert(card));
    }
    assert_eq!(decoded_cards.len(), deck::CARDS);

    // Prover rejects non-permutations (duplicate or out-of-range indices) and wrong mask counts.
    let mut dup_perm = perm0;
    dup_perm[0] = dup_perm[1];
    assert!(shuffle::prove_shuffle(&hk, &inn, &dup_perm, &masks0, &joint).is_err());
    let mut oob_perm = perm0;
    oob_perm[0] = 52;
    assert!(shuffle::prove_shuffle(&hk, &inn, &oob_perm, &masks0, &joint).is_err());
    assert!(shuffle::prove_shuffle(&hk, &inn, &perm0, &masks0[..51], &joint).is_err());

    // Malicious verifier rejection suite.
    let mut tampered_u = out;
    tampered_u[0].u = group::generator();
    let mut tampered_v = out;
    tampered_v[51].v = group::add(&tampered_v[51].v, &group::generator());
    let mut duplicate_card = out;
    duplicate_card[1] = duplicate_card[0];
    let mut swapped_pair = out;
    swapped_pair.swap(0, 1);

    let mut bad_version = proof.clone();
    bad_version[0] ^= 1;
    let mut bad_c_a = proof.clone();
    bad_c_a[10] ^= 1;
    let mut bad_c_b = proof.clone();
    bad_c_b[1 + group::POINT_BYTES + 10] ^= 1;
    let mut bad_product_scalar = proof.clone();
    bad_product_scalar[1 + shuffle::PROOF_POINTS * group::POINT_BYTES + 5] ^= 1;
    let mut bad_linear_scalar = proof.clone();
    *bad_linear_scalar.last_mut().unwrap() ^= 1;

    // Disclosed-witness toy format proof must always be rejected.
    let mut toy_proof = hk.to_vec();
    toy_proof.extend_from_slice(&perm0);
    for m in &masks0 {
        toy_proof.extend_from_slice(&group::scalar_encode(m));
    }
    assert_eq!(toy_proof.len(), shuffle::TOY_PROOF_BYTES);

    let rejections = [
        shuffle::verify_shuffle(&h(9), &inn, &out, &proof, &joint),
        shuffle::verify_shuffle(&hk2, &inn, &out, &proof, &joint),
        shuffle::verify_shuffle(&hk, &out, &inn, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &tampered_u, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &tampered_v, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &duplicate_card, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &swapped_pair, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &inn, &proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &bad_version, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &bad_c_a, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &bad_c_b, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &bad_product_scalar, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &bad_linear_scalar, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &proof[..proof.len() - 1], &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &toy_proof, &joint),
        shuffle::verify_shuffle(&hk, &inn, &out, &proof, &y0),
        shuffle::verify_shuffle(&hk, &inn, &out, &proof, &group::point_zero()),
    ];
    assert!(rejections.iter().all(|r| r.is_err()), "{rejections:?}");
}

#[test]
fn consecutive_hands_verify_without_leak_or_state_drift() {
    let (_, y0) = seat(0);
    let (_, y1) = seat(1);
    let joint = group::add(&y0, &y1);
    let (ck_ptr, _) = shuffle::commitment_generators();

    for hand in 0u64..8 {
        let hand_h0 = ctx::hand_ctx(&h(1), &h(2), 7, hand, &[h(3), h(4)]);
        let inn = deck::initial_deck(&hand_h0, &joint);
        let hk = ctx::extend(&hand_h0, "key", &[]);
        let perm = shuffle::sample_perm(&ctx::keccak(&[&hk, b"p"]));
        let masks = shuffle::sample_masks(&ctx::keccak(&[&hk, b"m"]));
        let (out, proof) = shuffle::prove_shuffle(&hk, &inn, &perm, &masks, &joint).unwrap();
        assert!(shuffle::verify_shuffle(&hk, &inn, &out, &proof, &joint).is_ok());
        assert!(std::ptr::eq(ck_ptr, shuffle::commitment_generators().0));
    }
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
    let hk_b = ctx::extend(&b, "key", &[]);

    let (t, p) = reveal::prove_token(&hk, 0, 0, &y, &d[0].u, &x).unwrap();
    assert!(reveal::verify_dleq(&hk_b, 0, 0, &y, &d[0].u, &t, &p).is_err());

    let perm = shuffle::sample_perm(&ctx::keccak(&[&hk, b"p"]));
    let masks = shuffle::sample_masks(&ctx::keccak(&[&hk, b"m"]));
    let (out, sp) = shuffle::prove_shuffle(&hk, &d, &perm, &masks, &joint).unwrap();
    assert!(shuffle::verify_shuffle(&hk, &d, &out, &sp, &joint).is_ok());
    assert!(shuffle::verify_shuffle(&hk_b, &d, &out, &sp, &joint).is_err());
}

/// The release-absence test of POKER-HEADSUP §4.2 and the PS09 build matrix: compiled wherever
/// the toy flag is absent. In a release-profile test run (even with `--features toy` and
/// `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true`), `TOY` must be false, toy proofs must fail,
/// and real Bayer-Groth proofs must still verify.
#[cfg(not(all(feature = "toy", debug_assertions, poker_dev_profile)))]
#[test]
fn the_toy_backend_is_absent() {
    const {
        assert!(!shuffle::TOY);
    }
    let a = h0();
    let (_, y) = seat(0);
    let d = deck::initial_deck(&a, &y);
    let hk = ctx::extend(&a, "key", &[]);

    // Disclosed-witness toy proofs never verify in release builds.
    let zero_toy = vec![0u8; shuffle::TOY_PROOF_BYTES];
    assert!(shuffle::verify_shuffle(&hk, &d, &d, &zero_toy, &y).is_err());

    // Real Bayer-Groth proofs verify cleanly in release builds with no toy feature.
    let perm = shuffle::sample_perm(&ctx::keccak(&[&hk, b"release-perm"]));
    let masks = shuffle::sample_masks(&ctx::keccak(&[&hk, b"release-masks"]));
    let (out, real_proof) = shuffle::prove_shuffle(&hk, &d, &perm, &masks, &y).unwrap();
    assert!(shuffle::verify_shuffle(&hk, &d, &out, &real_proof, &y).is_ok());
}
