//! Client-side heads-up Hold'em cryptographic helpers (POKER-HEADSUP §7): key shares with PoP,
//! real Bayer-Groth 52-card shuffle proving and verification, DLEQ decryption tokens, and local
//! hole-card decoding. Every secret stays on the participant's device; hex JSON strings cross the
//! WASM boundary.
use mine_core::{hex, parse_hex, Json};
use mine_poker_crypto::{ctx, deck, group, key, reveal, shuffle};

fn hex32(text: &str, name: &str) -> Result<ctx::Hash, String> {
    parse_hex(text)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("{name} must be 32 bytes of 0x hex"))
}

fn hex_point(text: &str, name: &str) -> Result<group::G1, String> {
    let bytes = parse_hex(text).ok_or_else(|| format!("{name} must be 0x hex"))?;
    group::point_decode(&bytes)
}

fn hex_scalar(text: &str, name: &str) -> Result<group::Scalar, String> {
    let bytes = parse_hex(text).ok_or_else(|| format!("{name} must be 0x hex"))?;
    let s = group::scalar_decode(&bytes)?;
    if s == group::scalar_zero() {
        return Err(format!("{name} cannot be zero"));
    }
    Ok(s)
}

/// Derives a per-hand BLS12-381 key share `(secret, pub, pop)` from 32 bytes of device entropy,
/// bound to hand transcript `h0` and `seat`. Returns JSON `{"secret","pub","pop"}`.
///
/// # Errors
///
/// Returns an error if `seed_hex` or `h0_hex` is not 32 bytes of `0x`-prefixed hex.
pub fn key_share(seed_hex: &str, h0_hex: &str, seat: u8) -> Result<String, String> {
    let seed = hex32(seed_hex, "seed")?;
    let h0 = hex32(h0_hex, "h0")?;
    let (x, y) = key::share_from_seed(&seed, seat);
    let pop = key::prove_pop(&h0, seat, &x);
    Ok(Json::obj([
        ("secret", Json::from(hex(&group::scalar_encode(&x)))),
        ("pub", Json::from(hex(&group::point_encode(&y)))),
        ("pop", Json::from(hex(&key::pop_encode(&pop)))),
    ])
    .canonical())
}

/// Adds two canonical BLS12-381 G1 key shares `Y_0 + Y_1` into the 2-of-2 joint card key `Y`.
///
/// # Errors
///
/// Returns an error if either share is not a valid canonical prime-order G1 point or the sum is
/// the point at infinity.
pub fn joint_key(pub0_hex: &str, pub1_hex: &str) -> Result<String, String> {
    let y0 = hex_point(pub0_hex, "pub0")?;
    let y1 = hex_point(pub1_hex, "pub1")?;
    let y = group::add(&y0, &y1);
    if group::is_zero(&y) {
        return Err("joint key cannot be the point at infinity".into());
    }
    Ok(hex(&group::point_encode(&y)))
}

/// Computes the deterministic canonical initial 52-card deck for `h_key` and `joint` key, as hex.
///
/// # Errors
///
/// Returns an error if `h_key_hex` is not 32 bytes or `joint_hex` is not a valid G1 point.
pub fn initial_deck(h_key_hex: &str, joint_hex: &str) -> Result<String, String> {
    let h_key = hex32(h_key_hex, "h_key")?;
    let joint = hex_point(joint_hex, "joint")?;
    let d = deck::initial_deck(&h_key, &joint);
    Ok(hex(&deck::deck_encode(&d)))
}

/// Proves a real zero-knowledge Bayer-Groth 52-card shuffle from 32 bytes of device entropy
/// `seed_hex`, returning JSON `{"deck","proof"}` (both `0x`-prefixed hex).
///
/// # Errors
///
/// Returns an error if any hex input or deck encoding is invalid or proving fails.
pub fn prove_shuffle(
    h_k_hex: &str,
    deck_hex: &str,
    joint_hex: &str,
    seed_hex: &str,
) -> Result<String, String> {
    let h_k = hex32(h_k_hex, "h_k")?;
    let deck_bytes = parse_hex(deck_hex).ok_or_else(|| "deck must be 0x hex".to_string())?;
    let inn = deck::deck_decode(&deck_bytes)?;
    let joint = hex_point(joint_hex, "joint")?;
    let seed = hex32(seed_hex, "seed")?;

    let perm = shuffle::sample_perm(&ctx::keccak(&[&seed, b"perm"]));
    let masks = shuffle::sample_masks(&ctx::keccak(&[&seed, b"masks"]));
    let aux = ctx::keccak(&[&seed, b"aux"]);
    let (out, proof) = shuffle::prove_shuffle_with_seed(&h_k, &inn, &perm, &masks, &joint, &aux)?;

    Ok(Json::obj([
        ("deck", Json::from(hex(&deck::deck_encode(&out)))),
        ("proof", Json::from(hex(&proof))),
    ])
    .canonical())
}

/// Verifies a Bayer-Groth 52-card shuffle proof against `h_k`, input deck, output deck, and
/// `joint` key. Returns `Ok(())` when valid.
///
/// # Errors
///
/// Returns an error if any input encoding is invalid or verification fails.
pub fn verify_shuffle(
    h_k_hex: &str,
    inn_hex: &str,
    out_hex: &str,
    proof_hex: &str,
    joint_hex: &str,
) -> Result<(), String> {
    let h_k = hex32(h_k_hex, "h_k")?;
    let inn_bytes = parse_hex(inn_hex).ok_or_else(|| "inn must be 0x hex".to_string())?;
    let out_bytes = parse_hex(out_hex).ok_or_else(|| "out must be 0x hex".to_string())?;
    let proof_bytes = parse_hex(proof_hex).ok_or_else(|| "proof must be 0x hex".to_string())?;
    let inn = deck::deck_decode(&inn_bytes)?;
    let out = deck::deck_decode(&out_bytes)?;
    let joint = hex_point(joint_hex, "joint")?;
    shuffle::verify_shuffle(&h_k, &inn, &out, &proof_bytes, &joint)
}

/// Produces a decryption token and Chaum-Pedersen DLEQ proof for `pos` using local secret `x`.
/// Returns JSON `{"token","proof"}`.
///
/// # Errors
///
/// Returns an error if any input hex or position is invalid.
pub fn prove_token(
    h_k_hex: &str,
    seat: u8,
    pos: u8,
    pub_hex: &str,
    deck_hex: &str,
    secret_hex: &str,
) -> Result<String, String> {
    if pos as usize >= deck::CARDS {
        return Err(format!("position {pos} out of range 0..52"));
    }
    let h_k = hex32(h_k_hex, "h_k")?;
    let y = hex_point(pub_hex, "pub")?;
    let deck_bytes = parse_hex(deck_hex).ok_or_else(|| "deck must be 0x hex".to_string())?;
    let d = deck::deck_decode(&deck_bytes)?;
    let x = hex_scalar(secret_hex, "secret")?;
    let (tok, dleq) = reveal::prove_token(&h_k, seat, pos, &y, &d[pos as usize].u, &x)?;
    Ok(Json::obj([
        ("token", Json::from(hex(&group::point_encode(&tok)))),
        ("proof", Json::from(hex(&reveal::dleq_encode(&dleq)))),
    ])
    .canonical())
}

/// Locally decodes one card at `pos` given the opponent's posted token and this device's secret.
///
/// # Errors
///
/// Returns an error if inputs are malformed or the resulting point is not a valid card `0..52`.
pub fn decode_card(
    deck_hex: &str,
    pos: u8,
    other_token_hex: &str,
    secret_hex: &str,
) -> Result<u8, String> {
    if pos as usize >= deck::CARDS {
        return Err(format!("position {pos} out of range 0..52"));
    }
    let deck_bytes = parse_hex(deck_hex).ok_or_else(|| "deck must be 0x hex".to_string())?;
    let d = deck::deck_decode(&deck_bytes)?;
    let t_other = hex_point(other_token_hex, "other_token")?;
    let x = hex_scalar(secret_hex, "secret")?;
    let c = &d[pos as usize];
    let t_self = group::mul(&c.u, &x);
    let m = group::sub(&c.v, &group::add(&t_other, &t_self));
    deck::card_index(&m).ok_or_else(|| "decoded point is not a valid card".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_poker_crypto_roundtrip() {
        let h0 = hex(&[0x11; 32]);
        let h_key = hex(&[0x22; 32]);
        let s0 = Json::parse(&key_share(&hex(&[0x5e; 32]), &h0, 0).unwrap()).unwrap();
        let s1 = Json::parse(&key_share(&hex(&[0x5f; 32]), &h0, 1).unwrap()).unwrap();
        let pub0 = s0.get("pub").unwrap().as_str().unwrap();
        let pub1 = s1.get("pub").unwrap().as_str().unwrap();
        let sec0 = s0.get("secret").unwrap().as_str().unwrap();
        let sec1 = s1.get("secret").unwrap().as_str().unwrap();

        let joint = joint_key(pub0, pub1).unwrap();
        let deck0 = initial_deck(&h_key, &joint).unwrap();
        let sh0 = Json::parse(&prove_shuffle(&h_key, &deck0, &joint, &hex(&[0x31; 32])).unwrap())
            .unwrap();
        let deck1 = sh0.get("deck").unwrap().as_str().unwrap();
        let proof0 = sh0.get("proof").unwrap().as_str().unwrap();
        verify_shuffle(&h_key, &deck0, deck1, proof0, &joint).unwrap();

        let h_s1 = hex(&[0x33; 32]);
        let sh1 =
            Json::parse(&prove_shuffle(&h_s1, deck1, &joint, &hex(&[0x32; 32])).unwrap()).unwrap();
        let deck2 = sh1.get("deck").unwrap().as_str().unwrap();
        let proof1 = sh1.get("proof").unwrap().as_str().unwrap();
        verify_shuffle(&h_s1, deck1, deck2, proof1, &joint).unwrap();

        // Seat 1 posts token for seat 0's hole card at position 0; seat 0 decodes locally.
        let h_holes = hex(&[0x44; 32]);
        let tok1 = Json::parse(&prove_token(&h_holes, 1, 0, pub1, deck2, sec1).unwrap()).unwrap();
        let t1_hex = tok1.get("token").unwrap().as_str().unwrap();
        let card0 = decode_card(deck2, 0, t1_hex, sec0).unwrap();
        assert!(card0 < 52);

        // Zero secrets and mismatched (pub, secret) pairs fail closed.
        let zero_sec = hex(&[0u8; group::SCALAR_BYTES]);
        assert!(prove_token(&h_holes, 1, 0, pub1, deck2, &zero_sec).is_err());
        assert!(prove_token(&h_holes, 1, 0, pub0, deck2, sec1).is_err());
        assert!(decode_card(deck2, 0, t1_hex, &zero_sec).is_err());
    }
}
