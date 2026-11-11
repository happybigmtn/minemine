//! A sealed action: the action's JSON under a one-time key, and that key timelocked to a future
//! view. Whoever holds the view's seed can open it; nobody can before the seed exists.
use crate::types::{dec, round, Address, Seed, CONSENSUS_NAMESPACE};
use commonware_codec::Encode;
use commonware_consensus::simplex::scheme::bls12381_threshold::vrf;
use commonware_cryptography::bls12381::{
    primitives::variant::{MinSig, Variant},
    tle,
};
use mine_core::keccak256;
use rand_core::CryptoRng;

const TAG: usize = 8;

fn context(signer: &Address, table: u64, phase: u32) -> Vec<u8> {
    let mut out = signer.to_vec();
    out.extend_from_slice(&table.to_be_bytes());
    out.extend_from_slice(&phase.to_be_bytes());
    out
}

// The stream is bound to the signer, the table and the phase, so a ciphertext copied into
// another seat's transaction opens to noise instead of to the same bet.
fn stream(key: &[u8], context: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 32);
    let mut i = 0u32;
    while out.len() < len {
        out.extend_from_slice(&keccak256(&[key, context, &i.to_be_bytes()].concat()));
        i += 1;
    }
    out.truncate(len);
    out
}

fn tag(key: &[u8], context: &[u8], plain: &[u8]) -> [u8; TAG] {
    let hash = keccak256(&[b"tag".as_slice(), key, context, plain].concat());
    hash[..TAG].try_into().expect("a hash is longer than a tag")
}

/// Seal `action` (canonical JSON) so that only the seed of `view` opens it.
pub fn seal<R: CryptoRng>(
    rng: &mut R,
    identity: <MinSig as Variant>::Public,
    view: u64,
    signer: &Address,
    table: u64,
    phase: u32,
    action: &str,
) -> Vec<u8> {
    let mut key = [0u8; 32];
    rng.fill_bytes(&mut key);
    let locked = vrf::encrypt::<_, MinSig>(rng, identity, CONSENSUS_NAMESPACE, round(view), tle::Block::new(key))
        .expect("the group key is not the identity");
    let context = context(signer, table, phase);
    let plain = action.as_bytes();
    let mut out = locked.encode().to_vec();
    assert_eq!(out.len(), LOCKED);
    out.extend_from_slice(&tag(&key, &context, plain));
    out.extend(plain.iter().zip(stream(&key, &context, plain.len())).map(|(p, s)| p ^ s));
    out
}

/// The length of the timelocked key at the front of a sealed action: a G2 point and two 32-byte blocks.
pub const LOCKED: usize = 160;

/// Open a sealed action with its view's seed. None when it was sealed to another view, was not
/// sealed by `signer` for this table and phase, or is not text.
pub fn open(seed: &Seed, signer: &Address, table: u64, phase: u32, data: &[u8]) -> Option<String> {
    let n = LOCKED;
    if data.len() < n + TAG {
        return None;
    }
    let locked = dec::<tle::Ciphertext<MinSig>>(&data[..n])?;
    let key = seed.decrypt(&locked)?;
    let context = context(signer, table, phase);
    let body = &data[n + TAG..];
    let plain: Vec<u8> = body.iter().zip(stream(key.as_ref(), &context, body.len())).map(|(c, s)| c ^ s).collect();
    if tag(key.as_ref(), &context, &plain)[..] != data[n..n + TAG] {
        return None;
    }
    String::from_utf8(plain).ok()
}
