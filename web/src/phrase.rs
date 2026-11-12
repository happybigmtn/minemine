//! A secret phrase: twelve words that are a plain key, and so an owner of an account
//! (`docs/build/WALLET.md`, "Back up with a secret phrase").
//!
//! The words are BIP-39's English list and its encoding of 128 bits with a checksum of four.
//! The key is not BIP-39's: `seed = SHA-256(0x0F ‖ "DRAUPNIR_PHRASE" ‖ the 16 bytes)`, used as
//! an ed25519 private key (RFC 8032). The words' text is never hashed, so case and spacing
//! cannot change the key, and the phrase opens nothing in any other wallet. None of this is
//! consensus: the chain sees a plain key.
use commonware_cryptography::{Hasher, Sha256};
use commonware_utils::union_unique;

/// The namespace a phrase's key is hashed under.
pub const PHRASE_NAMESPACE: &[u8] = b"DRAUPNIR_PHRASE";

const LIST: &str = include_str!("bip39-english.txt");

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(Sha256::hash(&[bytes]).as_ref());
    out
}

fn list() -> Vec<&'static str> {
    LIST.lines().collect()
}

/// The twelve words for 16 bytes.
pub fn words(entropy: &[u8; 16]) -> String {
    let list = list();
    // 128 bits and the first four bits of their hash: 132 bits, eleven a word.
    let mut bits = u128::from_be_bytes(*entropy);
    let check = u16::from(sha256(entropy)[0] >> 4);
    let mut indexes = [0u16; 12];
    indexes[11] = ((bits & 0x7f) as u16) << 4 | check;
    bits >>= 7;
    for index in indexes[..11].iter_mut().rev() {
        *index = (bits & 0x7ff) as u16;
        bits >>= 11;
    }
    let words: Vec<&str> = indexes.iter().map(|i| list[*i as usize]).collect();
    words.join(" ")
}

/// The 16 bytes of twelve words, or why they are not a phrase. Case and the space between
/// words do not matter.
pub fn entropy(text: &str) -> Result<[u8; 16], &'static str> {
    let list = list();
    let given: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    if given.len() != 12 {
        return Err("a phrase is twelve words");
    }
    let mut bits: u128 = 0;
    let mut last = 0u16;
    for (at, word) in given.iter().enumerate() {
        let index = list
            .iter()
            .position(|w| w == word)
            .ok_or("a word is not in the list")? as u16;
        if at < 11 {
            bits = bits << 11 | u128::from(index);
        } else {
            bits = bits << 7 | u128::from(index >> 4);
            last = index & 0xf;
        }
    }
    let entropy = bits.to_be_bytes();
    if u16::from(sha256(&entropy)[0] >> 4) != last {
        return Err("the words do not check: one is wrong or out of place");
    }
    Ok(entropy)
}

/// The ed25519 private key of 16 bytes of a phrase.
pub fn seed(entropy: &[u8; 16]) -> [u8; 32] {
    sha256(&union_unique(PHRASE_NAMESPACE, entropy))
}

/// The ed25519 private key of twelve words.
pub fn key(text: &str) -> Result<[u8; 32], &'static str> {
    entropy(text).map(|e| seed(&e))
}
