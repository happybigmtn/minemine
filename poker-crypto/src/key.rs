//! A seat's per-hand key share `Y_i = x_i·G1` and its proof of possession: a Schnorr proof of
//! knowledge of `x_i` under the bound transcript hash (POKER-HEADSUP §4.2). `x_i` never leaves
//! the seat's device — nothing in this crate holds it outside the `prover` feature.
use crate::ctx::Hash;
use crate::group;
use commonware_cryptography::bls12381::primitives::group::{Scalar, G1};

const DST_POP: &[u8] = b"draupnir/poker/pop/v1";

/// A proof of possession: `z = k + c·x_i` for `c` bound to the transcript, `Y_i` and `R = k·G`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pop {
    /// `R = k·G`.
    pub r: G1,
    /// `z = k + c·x_i`.
    pub z: Scalar,
}

/// The proof's canonical bytes: `R ‖ z`, 80 bytes.
pub const POP_BYTES: usize = group::POINT_BYTES + group::SCALAR_BYTES;

fn challenge(ctx: &Hash, seat: u8, y: &G1, r: &G1) -> Scalar {
    group::scalar_map(
        DST_POP,
        &crate::ctx::keccak(&[
            ctx,
            &[seat],
            &group::point_encode(y),
            &group::point_encode(r),
        ]),
    )
}

/// Verify `pub_`'s proof of possession under the hand's `h0` for `seat`. Fails closed.
///
/// # Errors
///
/// Returns an error if `pub_` or `pop.r` is the point at infinity or the Schnorr verification
/// equation fails.
pub fn verify_pop(ctx: &Hash, seat: u8, pub_: &G1, pop: &Pop) -> Result<(), String> {
    if group::is_zero(pub_) || group::is_zero(&pop.r) {
        return Err("proof of possession point cannot be the point at infinity".into());
    }
    let c = challenge(ctx, seat, pub_, &pop.r);
    // z·G == R + c·Y
    if group::point_eq(
        &group::mul(&group::generator(), &pop.z),
        &group::add(&pop.r, &group::mul(pub_, &c)),
    ) {
        Ok(())
    } else {
        Err("proof of possession does not verify".into())
    }
}

/// Decode a `key` call's `pop` field: `R ‖ z`.
pub fn pop_decode(bytes: &[u8]) -> Result<Pop, String> {
    if bytes.len() != POP_BYTES {
        return Err(format!("a pop is {POP_BYTES} bytes, not {}", bytes.len()));
    }
    Ok(Pop {
        r: group::point_decode(&bytes[..group::POINT_BYTES])?,
        z: group::scalar_decode(&bytes[group::POINT_BYTES..])?,
    })
}

#[cfg(feature = "prover")]
pub fn pop_encode(pop: &Pop) -> Vec<u8> {
    let mut out = group::point_encode(&pop.r).to_vec();
    out.extend_from_slice(&group::scalar_encode(&pop.z));
    out
}

/// Prove possession of `x` for `pub_ = x·G`. The nonce is derived deterministically from the
/// secret and the context — a test's proof is reproducible, and no rng reaches consensus.
#[cfg(feature = "prover")]
pub fn prove_pop(ctx: &Hash, seat: u8, x: &Scalar) -> Pop {
    let y = group::mul(&group::generator(), x);
    let x_b = group::ZeroizingBytes(group::scalar_encode(x));
    for ctr in 0u64.. {
        let k = group::scalar_map(
            b"draupnir/poker/pop/nonce/v1",
            &crate::ctx::keccak(&[&x_b.0, ctx, &[seat], &ctr.to_be_bytes()]),
        );
        if k == group::scalar_zero() {
            continue;
        }
        let r = group::mul(&group::generator(), &k);
        let c = challenge(ctx, seat, &y, &r);
        let z = k + &(c * x);
        return Pop { r, z };
    }
    unreachable!("the counter space is unbounded")
}

/// A seat's key material for a test or a client: non-zero `x` secret, non-infinity `y = x·G`
/// public. Deriving `x` from a seed keeps tests deterministic.
#[cfg(feature = "prover")]
pub fn share_from_seed(ctx: &Hash, seat: u8) -> (Scalar, G1) {
    const DST_SECRET: &[u8] = b"draupnir/poker/secret/v1";
    let base = crate::ctx::keccak(&[ctx, b"secret", &[seat]]);
    let mut x = group::scalar_map(DST_SECRET, &base);
    if x == group::scalar_zero() {
        for ctr in 1u64.. {
            let retry = group::scalar_map(
                DST_SECRET,
                &crate::ctx::keccak(&[&base, &ctr.to_be_bytes()]),
            );
            if retry != group::scalar_zero() {
                x = retry;
                break;
            }
        }
    }
    (x.clone(), group::mul(&group::generator(), &x))
}
