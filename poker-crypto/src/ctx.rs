//! Transcript binding (POKER-HEADSUP §4.4). `h0` commits the hand to the chain, its rules, the
//! table, the hand number and the roster; every accepted call in a phase extends `h_k`, so a
//! proof made for one hand, roster, phase or table verifies nowhere else.
use sha3::{Digest, Keccak256};

pub type Hash = [u8; 32];

/// The domain the whole hand's transcript hashes under.
pub const HAND_DOMAIN: &[u8] = b"draupnir/poker/hand/v1";

pub fn keccak(parts: &[&[u8]]) -> Hash {
    let mut h = Keccak256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// `h0 = keccak256("draupnir/poker/hand/v1" ‖ chain_id ‖ rules_hash ‖ table ‖ hand ‖ roster)`.
/// `table` and `hand` are big-endian u64; `roster` is the seats' account keys in seat order.
pub fn hand_ctx(
    chain_id: &Hash,
    rules_hash: &Hash,
    table: u64,
    hand: u64,
    roster: &[Hash],
) -> Hash {
    let table_b = table.to_be_bytes();
    let hand_b = hand.to_be_bytes();
    let mut parts: Vec<&[u8]> = vec![HAND_DOMAIN, chain_id, rules_hash, &table_b, &hand_b];
    parts.extend(roster.iter().map(|k| k.as_slice()));
    keccak(&parts)
}

/// The hash of one accepted call: the canonical JSON of the action as sent.
pub fn call_hash(canonical_call: &[u8]) -> Hash {
    keccak(&[canonical_call])
}

/// `h_{k+1} = keccak256(h_k ‖ phase_tag(k) ‖ keccak256(accepted calls of phase k))`. The phase's
/// calls extend the running hash in the order they were accepted.
pub fn extend(h: &Hash, phase_tag: &str, calls: &[Hash]) -> Hash {
    let mut body = Vec::with_capacity(calls.len() * 32);
    for c in calls {
        body.extend_from_slice(c);
    }
    let calls_hash = keccak(&[&body]);
    keccak(&[h.as_slice(), phase_tag.as_bytes(), &calls_hash])
}
