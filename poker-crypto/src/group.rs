//! Canonical BLS12-381 G1 and Fr codecs and algebraic primitives. Decoding enforces the spec's
//! §4.4 checks: exactly the canonical byte length, on curve, prime-order subgroup, and never the
//! point at infinity. `blst` does all four on read (`commonware-cryptography`'s `Read` for `G1`
//! rejects a bad encoding, a point off the curve, a point outside the prime-order subgroup, and
//! infinity).
use commonware_codec::{Copying, Decode, DecodeExt, Encode};
use commonware_cryptography::bls12381::primitives::group::ScalarReadCfg;
pub use commonware_cryptography::bls12381::primitives::group::{Scalar, G1};
use commonware_math::algebra::{Additive, CryptoGroup, HashToGroup, Ring, Space};
use commonware_parallel::Sequential;

/// The compressed canonical size of a G1 point.
pub const POINT_BYTES: usize = 48;
/// The canonical size of a scalar.
pub const SCALAR_BYTES: usize = 32;

pub fn point_encode(p: &G1) -> [u8; POINT_BYTES] {
    p.encode()
        .as_ref()
        .try_into()
        .expect("a G1 encoding is 48 bytes")
}

/// A canonical G1 point: 48 bytes, on curve, in the prime-order subgroup, not infinity.
pub fn point_decode(bytes: &[u8]) -> Result<G1, String> {
    if bytes.len() != POINT_BYTES {
        return Err(format!(
            "a point is {POINT_BYTES} bytes, not {}",
            bytes.len()
        ));
    }
    G1::decode(Copying(bytes)).map_err(|e| format!("point: {e}"))
}

pub fn scalar_encode(s: &Scalar) -> [u8; SCALAR_BYTES] {
    s.encode()
        .as_ref()
        .try_into()
        .expect("a scalar encoding is 32 bytes")
}

/// A canonical scalar: 32 bytes, in range. Zero is allowed — it names no secret.
pub fn scalar_decode(bytes: &[u8]) -> Result<Scalar, String> {
    if bytes.len() != SCALAR_BYTES {
        return Err(format!(
            "a scalar is {SCALAR_BYTES} bytes, not {}",
            bytes.len()
        ));
    }
    Scalar::decode_cfg(Copying(bytes), &ScalarReadCfg::AllowZero)
        .map_err(|e| format!("scalar: {e}"))
}

pub fn generator() -> G1 {
    G1::generator()
}

pub fn point_zero() -> G1 {
    G1::zero()
}

pub fn is_zero(p: &G1) -> bool {
    *p == G1::zero()
}

pub fn scalar_zero() -> Scalar {
    Scalar::zero()
}

pub fn scalar_one() -> Scalar {
    Scalar::one()
}

pub fn scalar_from_u64(v: u64) -> Scalar {
    Scalar::from_u64(v)
}

pub fn scalar_neg(s: &Scalar) -> Scalar {
    -s.clone()
}

pub fn add(a: &G1, b: &G1) -> G1 {
    *a + b
}

pub fn sub(a: &G1, b: &G1) -> G1 {
    *a - b
}

pub fn mul(p: &G1, s: &Scalar) -> G1 {
    *p * s
}

/// Deterministic, consensus-safe multi-scalar multiplication over `blst`'s Pippenger routine
/// using Commonware's [`Sequential`] execution strategy.
///
/// # Panics
///
/// Panics if `points.len() != scalars.len()`.
pub fn msm(points: &[G1], scalars: &[Scalar]) -> G1 {
    assert_eq!(
        points.len(),
        scalars.len(),
        "msm length mismatch: {} points vs {} scalars",
        points.len(),
        scalars.len()
    );
    G1::msm(points, scalars, &Sequential)
}

/// RFC 9380 hash-to-curve into the BLS12-381 prime-order G1 subgroup (`blst_hash_to_g1`).
pub fn hash_to_g1(dst: &[u8], msg: &[u8]) -> G1 {
    G1::hash_to_group(dst, msg)
}

/// The scalar field's map for Fiat-Shamir challenges and derived scalars (RFC9380 over blst's
/// expand_message_xmd, which is what `Scalar::map` uses).
pub fn scalar_map(dst: &[u8], msg: &[u8]) -> Scalar {
    Scalar::map(dst, msg)
}

/// Canonical-equality: two points are the same when their encodings are.
pub fn point_eq(a: &G1, b: &G1) -> bool {
    point_encode(a) == point_encode(b)
}

/// Best-effort zeroization guard for secret byte buffers without `unsafe` (respecting
/// `#![forbid(unsafe_code)]`). Wipes the buffer on drop with a compiler fence and `black_box`
/// barrier so dead-store elimination cannot elide the zeroing.
#[cfg(feature = "prover")]
pub(crate) struct ZeroizingBytes<T: AsMut<[u8]>>(pub(crate) T);

#[cfg(feature = "prover")]
impl<T: AsMut<[u8]>> Drop for ZeroizingBytes<T> {
    fn drop(&mut self) {
        self.0.as_mut().fill(0);
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        std::hint::black_box(self.0.as_mut());
    }
}
