//! Client-side heads-up Hold'em BLS12-381 prover and verifier exported to JavaScript/WASM
//! (`crate::poker`; POKER-HEADSUP §7).
use super::js;
use crate::poker;
use wasm_bindgen::prelude::*;

/// Derives a per-hand BLS12-381 key share `{"secret","pub","pop"}` from 32-byte device entropy.
#[wasm_bindgen(js_name = pokerKeyShare)]
pub fn poker_key_share(seed_hex: &str, h0_hex: &str, seat: u8) -> Result<String, JsError> {
    js(poker::key_share(seed_hex, h0_hex, seat))
}

/// Adds two canonical BLS12-381 G1 shares `Y_0 + Y_1` into the 2-of-2 joint card key `Y`.
#[wasm_bindgen(js_name = pokerJointKey)]
pub fn poker_joint_key(pub0_hex: &str, pub1_hex: &str) -> Result<String, JsError> {
    js(poker::joint_key(pub0_hex, pub1_hex))
}

/// Builds the canonical initial 52-card ElGamal deck for `h_key` and `joint` key, as `0x` hex.
#[wasm_bindgen(js_name = pokerInitialDeck)]
pub fn poker_initial_deck(h_key_hex: &str, joint_hex: &str) -> Result<String, JsError> {
    js(poker::initial_deck(h_key_hex, joint_hex))
}

/// Proves a real zero-knowledge Bayer-Groth 52-card shuffle, returning `{"deck","proof"}` JSON.
#[wasm_bindgen(js_name = pokerProveShuffle)]
pub fn poker_prove_shuffle(
    h_k_hex: &str,
    deck_hex: &str,
    joint_hex: &str,
    seed_hex: &str,
) -> Result<String, JsError> {
    js(poker::prove_shuffle(h_k_hex, deck_hex, joint_hex, seed_hex))
}

/// Verifies a real Bayer-Groth 52-card shuffle proof; returns `"ok"` or throws on failure.
#[wasm_bindgen(js_name = pokerVerifyShuffle)]
pub fn poker_verify_shuffle(
    h_k_hex: &str,
    inn_hex: &str,
    out_hex: &str,
    proof_hex: &str,
    joint_hex: &str,
) -> Result<String, JsError> {
    poker::verify_shuffle(h_k_hex, inn_hex, out_hex, proof_hex, joint_hex)
        .map(|()| "ok".to_string())
        .map_err(|e| JsError::new(&e))
}

/// Produces a decryption token and DLEQ proof `{"token","proof"}` for `pos` using local secret.
#[wasm_bindgen(js_name = pokerProveToken)]
pub fn poker_prove_token(
    h_k_hex: &str,
    seat: u8,
    pos: u8,
    pub_hex: &str,
    deck_hex: &str,
    secret_hex: &str,
) -> Result<String, JsError> {
    js(poker::prove_token(
        h_k_hex, seat, pos, pub_hex, deck_hex, secret_hex,
    ))
}

/// Locally decodes one card `0..52` at `pos` from opponent's token and local secret.
#[wasm_bindgen(js_name = pokerDecodeCard)]
pub fn poker_decode_card(
    deck_hex: &str,
    pos: u8,
    other_token_hex: &str,
    secret_hex: &str,
) -> Result<u8, JsError> {
    poker::decode_card(deck_hex, pos, other_token_hex, secret_hex).map_err(|e| JsError::new(&e))
}
