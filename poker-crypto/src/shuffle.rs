//! The permutation-plus-rerandomisation shuffle proof (POKER-HEADSUP §4.2).
//!
//! The real proof backend is behind the spec's §3 qualification gates and is not landed: in a
//! build without the toy backend every proof is refused, so a release binary holds no symbol
//! that accepts one (`TOY == false`, `verify_shuffle` fails closed). The toy backend compiles
//! only under `toy` with debug assertions on a dev-derived profile — tests and dev builds,
//! never a release-derived profile even with the feature and debug assertions — where the
//! verifier checks the disclosed-witness relation: the proof
//! carries the permutation `π` and the rerandomisers `s_j` in the open, and
//! `out[j] = in[π(j)] + (s_j·G, s_j·Y)` is checked exactly. That is a real soundness check — a
//! malformed, duplicated or replayed deck fails — but it proves nothing about secrecy of the
//! permutation, and is so marked.
use crate::ctx::Hash;
use crate::deck::{self, Cipher, CARDS};
use crate::group;
use commonware_cryptography::bls12381::primitives::group::G1;

/// Whether the toy verifier is available: it needs the toy feature, debug assertions,
/// and a Cargo profile derived from dev. Release-derived profiles never enable it.
pub const TOY: bool = cfg!(all(feature = "toy", debug_assertions, poker_dev_profile));

/// A toy proof's canonical bytes: `h_k ‖ π(52 bytes) ‖ s_0..s_51`.
pub const TOY_PROOF_BYTES: usize = 32 + CARDS + CARDS * group::SCALAR_BYTES;

#[cfg(all(feature = "toy", debug_assertions, poker_dev_profile))]
struct ToyProof {
    h: Hash,
    perm: [u8; CARDS],
    masks: Vec<commonware_cryptography::bls12381::primitives::group::Scalar>,
}

#[cfg(all(feature = "toy", debug_assertions, poker_dev_profile))]
fn toy_parse(bytes: &[u8]) -> Result<ToyProof, String> {
    if bytes.len() != TOY_PROOF_BYTES {
        return Err(format!(
            "a shuffle proof is {TOY_PROOF_BYTES} bytes, not {}",
            bytes.len()
        ));
    }
    let mut h = [0u8; 32];
    h.copy_from_slice(&bytes[..32]);
    let mut perm = [0u8; CARDS];
    perm.copy_from_slice(&bytes[32..32 + CARDS]);
    let mut seen = [false; CARDS];
    for &p in &perm {
        if p as usize >= CARDS || seen[p as usize] {
            return Err("the shuffle's permutation is not a permutation".into());
        }
        seen[p as usize] = true;
    }
    let mut masks = Vec::with_capacity(CARDS);
    for i in 0..CARDS {
        masks.push(group::scalar_decode(
            &bytes
                [32 + CARDS + i * group::SCALAR_BYTES..32 + CARDS + (i + 1) * group::SCALAR_BYTES],
        )?);
    }
    Ok(ToyProof { h, perm, masks })
}

/// Verify that `out` is a permutation-and-rerandomisation of `inn` under the joint key `joint`
/// and the phase's bound `h_k`. Consensus-safe: fixed 52-item loops, canonical decodes only.
pub fn verify_shuffle(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    out: &[Cipher; CARDS],
    proof: &[u8],
    joint: &G1,
) -> Result<(), String> {
    verify_impl(h_k, inn, out, proof, joint)
}

#[cfg(all(feature = "toy", debug_assertions, poker_dev_profile))]
fn verify_impl(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    out: &[Cipher; CARDS],
    proof: &[u8],
    joint: &G1,
) -> Result<(), String> {
    let p = toy_parse(proof)?;
    if &p.h != h_k {
        return Err("the shuffle proof is bound to another transcript".into());
    }
    for (j, c) in out.iter().enumerate() {
        let src = &inn[p.perm[j] as usize];
        let s = &p.masks[j];
        let want_u = group::add(&src.u, &group::mul(&group::generator(), s));
        let want_v = group::add(&src.v, &group::mul(joint, s));
        if !group::point_eq(&c.u, &want_u) || !group::point_eq(&c.v, &want_v) {
            return Err("the shuffled deck is not a rerandomised permutation of its input".into());
        }
    }
    Ok(())
}

#[cfg(not(all(feature = "toy", debug_assertions, poker_dev_profile)))]
fn verify_impl(
    _h_k: &Hash,
    _inn: &[Cipher; CARDS],
    _out: &[Cipher; CARDS],
    _proof: &[u8],
    _joint: &G1,
) -> Result<(), String> {
    Err("the shuffle proof backend is not qualified: no proof verifies".into())
}

/// Prove a shuffle with the toy backend: `out[j] = in[perm[j]] + (s_j·G, s_j·Y)`, proof = the
/// disclosed `(h_k, π, s)`. Under `prover` without `toy` it fails closed — the backend is the
/// gate, not the caller.
#[cfg(feature = "prover")]
pub fn prove_shuffle(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    perm: &[u8; CARDS],
    masks: &[commonware_cryptography::bls12381::primitives::group::Scalar],
    joint: &G1,
) -> Result<([Cipher; CARDS], Vec<u8>), String> {
    prove_impl(h_k, inn, perm, masks, joint)
}

#[cfg(all(
    feature = "prover",
    feature = "toy",
    debug_assertions,
    poker_dev_profile
))]
fn prove_impl(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    perm: &[u8; CARDS],
    masks: &[commonware_cryptography::bls12381::primitives::group::Scalar],
    joint: &G1,
) -> Result<([Cipher; CARDS], Vec<u8>), String> {
    if masks.len() != CARDS {
        return Err("the toy prover needs one mask per position".into());
    }
    let mut out = [Cipher {
        u: group::point_zero(),
        v: group::point_zero(),
    }; CARDS];
    for (j, c) in out.iter_mut().enumerate() {
        let src = &inn[perm[j] as usize];
        let s = &masks[j];
        c.u = group::add(&src.u, &group::mul(&group::generator(), s));
        c.v = group::add(&src.v, &group::mul(joint, s));
    }
    let mut proof = h_k.to_vec();
    proof.extend_from_slice(perm);
    for s in masks {
        proof.extend_from_slice(&group::scalar_encode(s));
    }
    Ok((out, proof))
}

#[cfg(all(
    feature = "prover",
    not(all(feature = "toy", debug_assertions, poker_dev_profile))
))]
fn prove_impl(
    _h_k: &Hash,
    _inn: &[Cipher; CARDS],
    _perm: &[u8; CARDS],
    _masks: &[commonware_cryptography::bls12381::primitives::group::Scalar],
    _joint: &G1,
) -> Result<([Cipher; CARDS], Vec<u8>), String> {
    Err("the shuffle proof backend is not qualified: nothing proves".into())
}

/// Masks for a toy shuffle, derived deterministically from the deck and context. A test's
/// shuffle is reproducible.
#[cfg(all(
    feature = "prover",
    feature = "toy",
    debug_assertions,
    poker_dev_profile
))]
pub fn toy_masks(
    h_k: &Hash,
    seat: u8,
) -> Vec<commonware_cryptography::bls12381::primitives::group::Scalar> {
    (0..CARDS as u8)
        .map(|j| {
            group::scalar_map(
                b"draupnir/poker/toy-mask/v1",
                &crate::ctx::keccak(&[h_k, b"mask", &[seat], &[j]]),
            )
        })
        .collect()
}

/// A toy permutation, derived deterministically: `perm[j] = (j + offset) mod 52` with the offset
/// from the context hash — reproducible and, being a cyclic rotation, a real permutation.
#[cfg(all(
    feature = "prover",
    feature = "toy",
    debug_assertions,
    poker_dev_profile
))]
pub fn toy_perm(h_k: &Hash, seat: u8) -> [u8; CARDS] {
    let off = (crate::ctx::keccak(&[h_k, b"perm", &[seat]])[0] as usize) % CARDS;
    let mut perm = [0u8; CARDS];
    for (j, p) in perm.iter_mut().enumerate() {
        *p = ((j + off) % CARDS) as u8;
    }
    perm
}

pub use deck::deck_decode;
