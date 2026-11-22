//! Decryption tokens and their DLEQ proofs (POKER-HEADSUP §4.2). Seat `i`'s token for position
//! `p` is `T_p = x_i·U_p`; the proof shows `log_G(Y_i) == log_{U_p}(T_p)` — a Chaum-Pedersen
//! equality under the bound transcript hash. Real, consensus-safe, deterministic.
use crate::ctx::Hash;
use crate::group;
use commonware_cryptography::bls12381::primitives::group::{Scalar, G1};

const DST_DLEQ: &[u8] = b"draupnir/poker/dleq/v1";

/// One token's DLEQ proof: `(R1, R2, z)` for `R1 = k·G`, `R2 = k·U_p`, `z = k + c·x_i`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dleq {
    pub r1: G1,
    pub r2: G1,
    pub z: Scalar,
}

/// A proof's canonical bytes: `R1 ‖ R2 ‖ z`, 128 bytes.
pub const DLEQ_BYTES: usize = 2 * group::POINT_BYTES + group::SCALAR_BYTES;

fn challenge(ctx: &Hash, seat: u8, pos: u8, points: [&G1; 5]) -> Scalar {
    let [y, u, t, r1, r2] = points;
    group::scalar_map(
        DST_DLEQ,
        &crate::ctx::keccak(&[
            ctx,
            b"reveal",
            &[seat],
            &[pos],
            &group::point_encode(y),
            &group::point_encode(u),
            &group::point_encode(t),
            &group::point_encode(r1),
            &group::point_encode(r2),
        ]),
    )
}

/// Verify `token`'s DLEQ proof against seat `seat`'s share `y` for ciphertext component `u` at
/// position `pos` under the phase's bound `h_k`. Fails closed.
///
/// # Errors
///
/// Returns an error if any point is the point at infinity or the Chaum-Pedersen verification
/// equations fail.
pub fn verify_dleq(
    ctx: &Hash,
    seat: u8,
    pos: u8,
    y: &G1,
    u: &G1,
    token: &G1,
    proof: &Dleq,
) -> Result<(), String> {
    if group::is_zero(y)
        || group::is_zero(u)
        || group::is_zero(token)
        || group::is_zero(&proof.r1)
        || group::is_zero(&proof.r2)
    {
        return Err("DLEQ proof point cannot be the point at infinity".into());
    }
    let c = challenge(ctx, seat, pos, [y, u, token, &proof.r1, &proof.r2]);
    // z·G == R1 + c·Y_i and z·U == R2 + c·T
    if group::point_eq(
        &group::mul(&group::generator(), &proof.z),
        &group::add(&proof.r1, &group::mul(y, &c)),
    ) && group::point_eq(
        &group::mul(u, &proof.z),
        &group::add(&proof.r2, &group::mul(token, &c)),
    ) {
        Ok(())
    } else {
        Err("the token's DLEQ proof does not verify".into())
    }
}

pub fn dleq_decode(bytes: &[u8]) -> Result<Dleq, String> {
    if bytes.len() != DLEQ_BYTES {
        return Err(format!(
            "a DLEQ proof is {DLEQ_BYTES} bytes, not {}",
            bytes.len()
        ));
    }
    Ok(Dleq {
        r1: group::point_decode(&bytes[..group::POINT_BYTES])?,
        r2: group::point_decode(&bytes[group::POINT_BYTES..2 * group::POINT_BYTES])?,
        z: group::scalar_decode(&bytes[2 * group::POINT_BYTES..])?,
    })
}

#[cfg(feature = "prover")]
pub fn dleq_encode(d: &Dleq) -> Vec<u8> {
    let mut out = group::point_encode(&d.r1).to_vec();
    out.extend_from_slice(&group::point_encode(&d.r2));
    out.extend_from_slice(&group::scalar_encode(&d.z));
    out
}

/// The token and its proof for a seat's secret `x` at a position.
///
/// Binds the deterministic nonce `k` to `(x, ctx, seat, pos, y, u, t)` so calling `prove_token`
/// with a distinct `(y, u)` never reuses `k` across distinct challenges.
///
/// # Errors
///
/// Returns an error if `x` is zero, `y` or `u` is the point at infinity, or `y != x·G`.
#[cfg(feature = "prover")]
pub fn prove_token(
    ctx: &Hash,
    seat: u8,
    pos: u8,
    y: &G1,
    u: &G1,
    x: &Scalar,
) -> Result<(G1, Dleq), String> {
    if *x == group::scalar_zero() {
        return Err("secret scalar cannot be zero".into());
    }
    if group::is_zero(y) || group::is_zero(u) {
        return Err("token proving point cannot be the point at infinity".into());
    }
    if !group::point_eq(y, &group::mul(&group::generator(), x)) {
        return Err("public key share does not match secret scalar".into());
    }
    let t = group::mul(u, x);
    if group::is_zero(&t) {
        return Err("decryption token cannot be the point at infinity".into());
    }
    let x_b = group::ZeroizingBytes(group::scalar_encode(x));
    let y_b = group::point_encode(y);
    let u_b = group::point_encode(u);
    let t_b = group::point_encode(&t);
    for ctr in 0u64.. {
        let k = group::scalar_map(
            b"draupnir/poker/dleq/nonce/v1",
            &crate::ctx::keccak(&[
                &x_b.0,
                ctx,
                b"reveal",
                &[seat],
                &[pos],
                &y_b,
                &u_b,
                &t_b,
                &ctr.to_be_bytes(),
            ]),
        );
        if k == group::scalar_zero() {
            continue;
        }
        let r1 = group::mul(&group::generator(), &k);
        let r2 = group::mul(u, &k);
        if group::is_zero(&r1) || group::is_zero(&r2) {
            continue;
        }
        let c = challenge(ctx, seat, pos, [y, u, &t, &r1, &r2]);
        return Ok((
            t,
            Dleq {
                r1,
                r2,
                z: k + &(c * x),
            },
        ));
    }
    unreachable!("the counter space is unbounded")
}
