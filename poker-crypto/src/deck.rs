//! The canonical deck (POKER-HEADSUP §4.2): 52 card points `P_j = (j+1)·G1` and the ElGamal
//! ciphertexts the hand encrypts them under. Position order is the card order; a position's
//! owner is fixed by the spec's mapping (seat `i`'s holes are `{i, i+2}`).
use crate::ctx::Hash;
use crate::group;
use commonware_cryptography::bls12381::primitives::group::G1;

pub const CARDS: usize = 52;

/// A ciphertext `(U, V) = (r·G1, P_j + r·Y)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cipher {
    pub u: G1,
    pub v: G1,
}

/// `P_j = (j+1)·G1`, so a revealed card is a small discrete log the state maps back to `j`.
pub fn card_point(card: u8) -> G1 {
    assert!(card < CARDS as u8);
    let mut p = group::point_zero();
    for _ in 0..=card {
        p = group::add(&p, &group::generator());
    }
    p
}

/// Which card index a public decoded point is, or None when it is no card point.
pub fn card_index(p: &G1) -> Option<u8> {
    (0..CARDS as u8).find(|&j| group::point_eq(&card_point(j), p))
}

/// One ciphertext's canonical bytes: `U ‖ V`, 96 bytes.
pub const CIPHER_BYTES: usize = 2 * group::POINT_BYTES;
/// The whole deck's canonical bytes.
pub const DECK_BYTES: usize = CARDS * CIPHER_BYTES;

pub fn cipher_decode(bytes: &[u8]) -> Result<Cipher, String> {
    if bytes.len() != CIPHER_BYTES {
        return Err(format!(
            "a ciphertext is {CIPHER_BYTES} bytes, not {}",
            bytes.len()
        ));
    }
    Ok(Cipher {
        u: group::point_decode(&bytes[..group::POINT_BYTES])?,
        v: group::point_decode(&bytes[group::POINT_BYTES..])?,
    })
}

pub fn cipher_encode(c: &Cipher) -> [u8; CIPHER_BYTES] {
    let mut out = [0u8; CIPHER_BYTES];
    out[..group::POINT_BYTES].copy_from_slice(&group::point_encode(&c.u));
    out[group::POINT_BYTES..].copy_from_slice(&group::point_encode(&c.v));
    out
}

/// A deck's canonical bytes: exactly 52 ciphertexts.
pub fn deck_decode(bytes: &[u8]) -> Result<[Cipher; CARDS], String> {
    if bytes.len() != DECK_BYTES {
        return Err(format!("a deck is {DECK_BYTES} bytes, not {}", bytes.len()));
    }
    let mut out = Vec::with_capacity(CARDS);
    for i in 0..CARDS {
        out.push(cipher_decode(
            &bytes[i * CIPHER_BYTES..(i + 1) * CIPHER_BYTES],
        )?);
    }
    out.try_into().map_err(|_| "unreachable".to_string())
}

pub fn deck_encode(deck: &[Cipher; CARDS]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DECK_BYTES);
    for c in deck {
        out.extend_from_slice(&cipher_encode(c));
    }
    out
}

/// The deck the first shuffle starts from (§4.2): `C_j = (r_j·G1, P_j + r_j·Y)` with
/// `r_j = Fr::from_hash(h_key ‖ "init" ‖ j)`. Every validator builds the same one.
pub fn initial_deck(h_key: &Hash, joint: &G1) -> [Cipher; CARDS] {
    let mut out = [Cipher {
        u: group::point_zero(),
        v: group::point_zero(),
    }; CARDS];
    for (j, c) in out.iter_mut().enumerate() {
        let mut r = group::scalar_map(
            b"draupnir/poker/init-scalar/v1",
            &crate::ctx::keccak(&[h_key, b"init", &[j as u8]]),
        );
        // A zero r would put infinity at U, which no canonical encoding can carry back.
        let mut retry = 0u64;
        while r == group::scalar_zero() {
            retry += 1;
            r = group::scalar_map(
                b"draupnir/poker/init-scalar/v1",
                &crate::ctx::keccak(&[h_key, b"init", &[j as u8], &retry.to_be_bytes()]),
            );
        }
        c.u = group::mul(&group::generator(), &r);
        c.v = group::add(&card_point(j as u8), &group::mul(joint, &r));
    }
    out
}
