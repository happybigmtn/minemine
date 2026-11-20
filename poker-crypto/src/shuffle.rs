//! Zero-knowledge permutation-plus-rerandomisation shuffle argument over BLS12-381
//! (POKER-HEADSUP §4.2, Bayer–Groth 2012 / Terelius–Wikström 2010).
//!
//! Given an input deck `inn` of 52 ElGamal ciphertexts `(U_k, V_k)` under joint key `Y`, an
//! output deck `out` of 52 ciphertexts `(U'_j, V'_j)`, and the hand's bound transcript hash
//! `h_k`, the prover demonstrates knowledge of a bijection `π ∈ S_52` and rerandomisation scalars
//! `ρ_0..ρ_51 ∈ Fr` such that:
//!
//!   `U'_j = U_{π(j)} + ρ_j·G`   and   `V'_j = V_{π(j)} + ρ_j·Y`   for all `j ∈ 0..52`
//!
//! without revealing `π` or `ρ`.
//!
//! ## Construction
//!
//! 1. **Transparent commitment key (zero trusted setup, zero `Box::leak`):** 53 independent
//!    nothing-up-my-sleeve generators `(H_blind, H_0..H_51)` derived once via RFC 9380
//!    `blst_hash_to_g1` and cached in a `std::sync::OnceLock`.
//! 2. **Round 1:** Commit to the permutation vector `a_j = π(j)` in `c_A = Com(a; r_A)`.
//!    Fiat-Shamir challenge `x ∈ Fr*` binds `(h_k, Y, inn, out, c_A)`.
//! 3. **Round 2:** Commit to permuted powers `b_j = x^{π(j)+1}` in `c_B = Com(b; r_B)`.
//!    Fiat-Shamir challenges `(y, z) ∈ (Fr*)^2` bind `(..., x, c_B)`.
//! 4. **Round 3:** Combine `d_j = y·a_j + b_j - z` (committed publicly in
//!    `c_D = y·c_A + c_B - z·Σ H_j`) and run in parallel under a shared strong Fiat-Shamir
//!    challenge `e ∈ Fr*`:
//!    - **BG12 §5.3 Single-Value Product Argument** proving `Π_j d_j = Π_k (y·k + x^{k+1} - z)`
//!      (soundness error `≤ 52 / r ≈ 2^-249`, perfectly HVZK).
//!    - **Linear Multi-Exponentiation Sigma Protocol** proving `c_B` opens to `b` satisfying
//!      `Σ_j b_j·U'_j - ρ*·G = Σ_k x^{k+1}·U_k` and `Σ_j b_j·V'_j - ρ*·Y = Σ_k x^{k+1}·V_k`
//!      (combined soundness error `≤ 155 / r < 2^-247`, perfectly HVZK).
//!
//! ## Security & Consensus Properties
//!
//! - `#![forbid(unsafe_code)]`, zero floats, zero I/O, zero `Box::leak`.
//! - All multi-scalar multiplications run via Commonware's deterministic `Sequential` strategy.
//! - Every point in the proof, joint key, and decks is checked canonical, on-curve, in the
//!   prime-order subgroup, and non-infinity.
//! - `TOY` remains strictly `false` in release-derived profiles (`PS09`), and `verify_shuffle`
//!   always verifies real zero-knowledge proofs and rejects disclosed-witness toy proofs.
use crate::ctx::{self, Hash};
use crate::deck::{self, Cipher, CARDS};
use crate::group::{self, Scalar, G1};
use std::sync::OnceLock;

/// Whether the legacy dev-only `toy` profile flag is active. Release-derived profiles never
/// enable this (`PS09` / `check-poker-release.sh`), even with `--features toy` and debug
/// assertions enabled.
pub const TOY: bool = cfg!(all(feature = "toy", debug_assertions, poker_dev_profile));

/// Byte length of the retired disclosed-witness toy proof format (`h_k ‖ π ‖ s_0..s_51`).
/// Retained as a constant for PS09 release-absence regression tests verifying that toy proofs
/// are always rejected.
pub const TOY_PROOF_BYTES: usize = 32 + CARDS + CARDS * group::SCALAR_BYTES;

/// Wire version byte for the Bayer-Groth BLS12-381 shuffle proof.
pub const PROOF_VERSION: u8 = 0x01;

/// Number of compressed G1 points in a real shuffle proof:
/// `c_A, c_B, c_alpha, c_s, c_t, c_beta, e_u, e_v`.
pub const PROOF_POINTS: usize = 8;

/// Number of canonical Fr scalars in a real shuffle proof:
/// `a_tilde[52], b_tilde_mid[50], r_a_tilde, r_s_tilde, b_lin_tilde[52], r_b_tilde, rho_tilde`.
pub const PROOF_SCALARS: usize = CARDS + (CARDS - 2) + 2 + CARDS + 2;

/// Exact canonical byte length of a real Bayer-Groth 52-card shuffle proof (5,441 bytes).
pub const PROOF_BYTES: usize =
    1 + PROOF_POINTS * group::POINT_BYTES + PROOF_SCALARS * group::SCALAR_BYTES;

const MID_LEN: usize = CARDS - 2; // 50
const SHORT_LEN: usize = CARDS - 1; // 51

const DST_CK: &[u8] = b"draupnir/poker/shuffle-ck/v1";
const DST_STMT: &[u8] = b"draupnir/poker/shuffle-bg12/stmt/v1";
const DST_X: &[u8] = b"draupnir/poker/shuffle-bg12/x/v1";
const DST_Y: &[u8] = b"draupnir/poker/shuffle-bg12/y/v1";
const DST_Z: &[u8] = b"draupnir/poker/shuffle-bg12/z/v1";
const DST_E: &[u8] = b"draupnir/poker/shuffle-bg12/e/v1";

#[cfg(feature = "prover")]
const DST_PRF: &[u8] = b"draupnir/poker/shuffle-bg12/prf/v1";
#[cfg(feature = "prover")]
const DST_BLIND: &[u8] = b"draupnir/poker/shuffle-bg12/blind/v1";
#[cfg(feature = "prover")]
const DST_SAMPLE_PERM: &[u8] = b"draupnir/poker/shuffle-bg12/perm/v1";
#[cfg(feature = "prover")]
const DST_SAMPLE_MASK: &[u8] = b"draupnir/poker/shuffle-bg12/mask/v1";

/// Transparent Pedersen vector commitment key for `CARDS = 52` scalars, cached once in a static
/// `OnceLock` with zero `Box::leak`.
struct CommitmentKey {
    /// `[H_blind, H_0, H_1, ..., H_51]`.
    bases: [G1; CARDS + 1],
    /// `H_0..H_51` exposed separately for audit/inspection without copying.
    gens: [G1; CARDS],
    /// Precomputed `Σ_{j=0..52} H_j`.
    h_sum: G1,
}

impl CommitmentKey {
    fn derive() -> Self {
        let h_blind = group::hash_to_g1(DST_CK, b"blind");
        let mut bases = [group::point_zero(); CARDS + 1];
        let mut gens = [group::point_zero(); CARDS];
        let mut h_sum = group::point_zero();
        bases[0] = h_blind;
        for (j, slot) in gens.iter_mut().enumerate() {
            let mut msg = [0u8; 7];
            msg[..3].copy_from_slice(b"gen");
            msg[3..].copy_from_slice(&(j as u32).to_be_bytes());
            let g = group::hash_to_g1(DST_CK, &msg);
            bases[j + 1] = g;
            *slot = g;
            h_sum = group::add(&h_sum, &g);
        }
        Self { bases, gens, h_sum }
    }

    /// `r·H_blind + Σ_{j=0..52} values[j]·H_j`.
    fn commit_full(&self, values: &[Scalar; CARDS], r: &Scalar) -> G1 {
        let mut scalars = Vec::with_capacity(CARDS + 1);
        scalars.push(r.clone());
        scalars.extend_from_slice(values);
        group::msm(&self.bases, &scalars)
    }

    /// `r·H_blind + Σ_{j=0..51} values[j]·H_j`.
    fn commit_short(&self, values: &[Scalar; SHORT_LEN], r: &Scalar) -> G1 {
        let mut scalars = Vec::with_capacity(CARDS);
        scalars.push(r.clone());
        scalars.extend_from_slice(values);
        group::msm(&self.bases[..CARDS], &scalars)
    }
}

fn commitment_key() -> &'static CommitmentKey {
    static CK: OnceLock<CommitmentKey> = OnceLock::new();
    CK.get_or_init(CommitmentKey::derive)
}

/// Returns the static transparent commitment generators `(H_blind, &[H_0..H_51])` for audit and
/// subgroup verification tests. Backed by a `OnceLock` with zero `Box::leak`.
pub fn commitment_generators() -> (&'static G1, &'static [G1; CARDS]) {
    let ck = commitment_key();
    (&ck.bases[0], &ck.gens)
}

/// Decoded Bayer-Groth 52-card shuffle proof.
struct ShuffleProof {
    c_a: G1,
    c_b: G1,
    c_alpha: G1,
    c_s: G1,
    c_t: G1,
    c_beta: G1,
    e_u: G1,
    e_v: G1,
    a_tilde: [Scalar; CARDS],
    b_tilde_mid: [Scalar; MID_LEN],
    r_a_tilde: Scalar,
    r_s_tilde: Scalar,
    b_lin_tilde: [Scalar; CARDS],
    r_b_tilde: Scalar,
    rho_tilde: Scalar,
}

fn read_point(bytes: &[u8], off: &mut usize) -> Result<G1, String> {
    let p = group::point_decode(&bytes[*off..*off + group::POINT_BYTES])?;
    *off += group::POINT_BYTES;
    Ok(p)
}

fn read_scalar(bytes: &[u8], off: &mut usize) -> Result<Scalar, String> {
    let s = group::scalar_decode(&bytes[*off..*off + group::SCALAR_BYTES])?;
    *off += group::SCALAR_BYTES;
    Ok(s)
}

fn read_scalar_array<const N: usize>(bytes: &[u8], off: &mut usize) -> Result<[Scalar; N], String> {
    let mut out = Vec::with_capacity(N);
    for _ in 0..N {
        out.push(read_scalar(bytes, off)?);
    }
    out.try_into()
        .map_err(|_| "unreachable scalar array length".to_string())
}

fn decode_proof(bytes: &[u8]) -> Result<ShuffleProof, String> {
    if bytes.len() != PROOF_BYTES {
        return Err(format!(
            "a shuffle proof is {PROOF_BYTES} bytes, not {}",
            bytes.len()
        ));
    }
    if bytes[0] != PROOF_VERSION {
        return Err(format!(
            "unsupported shuffle proof version 0x{:02x}",
            bytes[0]
        ));
    }
    let mut off = 1usize;
    let c_a = read_point(bytes, &mut off)?;
    let c_b = read_point(bytes, &mut off)?;
    let c_alpha = read_point(bytes, &mut off)?;
    let c_s = read_point(bytes, &mut off)?;
    let c_t = read_point(bytes, &mut off)?;
    let c_beta = read_point(bytes, &mut off)?;
    let e_u = read_point(bytes, &mut off)?;
    let e_v = read_point(bytes, &mut off)?;

    let a_tilde = read_scalar_array::<CARDS>(bytes, &mut off)?;
    let b_tilde_mid = read_scalar_array::<MID_LEN>(bytes, &mut off)?;
    let r_a_tilde = read_scalar(bytes, &mut off)?;
    let r_s_tilde = read_scalar(bytes, &mut off)?;
    let b_lin_tilde = read_scalar_array::<CARDS>(bytes, &mut off)?;
    let r_b_tilde = read_scalar(bytes, &mut off)?;
    let rho_tilde = read_scalar(bytes, &mut off)?;
    debug_assert_eq!(off, PROOF_BYTES);

    Ok(ShuffleProof {
        c_a,
        c_b,
        c_alpha,
        c_s,
        c_t,
        c_beta,
        e_u,
        e_v,
        a_tilde,
        b_tilde_mid,
        r_a_tilde,
        r_s_tilde,
        b_lin_tilde,
        r_b_tilde,
        rho_tilde,
    })
}

#[cfg(feature = "prover")]
fn encode_proof(p: &ShuffleProof) -> Vec<u8> {
    let mut out = Vec::with_capacity(PROOF_BYTES);
    out.push(PROOF_VERSION);
    for pt in [
        &p.c_a, &p.c_b, &p.c_alpha, &p.c_s, &p.c_t, &p.c_beta, &p.e_u, &p.e_v,
    ] {
        out.extend_from_slice(&group::point_encode(pt));
    }
    for s in &p.a_tilde {
        out.extend_from_slice(&group::scalar_encode(s));
    }
    for s in &p.b_tilde_mid {
        out.extend_from_slice(&group::scalar_encode(s));
    }
    out.extend_from_slice(&group::scalar_encode(&p.r_a_tilde));
    out.extend_from_slice(&group::scalar_encode(&p.r_s_tilde));
    for s in &p.b_lin_tilde {
        out.extend_from_slice(&group::scalar_encode(s));
    }
    out.extend_from_slice(&group::scalar_encode(&p.r_b_tilde));
    out.extend_from_slice(&group::scalar_encode(&p.rho_tilde));
    debug_assert_eq!(out.len(), PROOF_BYTES);
    out
}

/// Deterministic non-zero Fiat-Shamir scalar map.
fn nonzero_scalar_map(dst: &[u8], msg: &Hash) -> Scalar {
    let s = group::scalar_map(dst, msg);
    if s != group::scalar_zero() {
        return s;
    }
    for ctr in 1u64.. {
        let retry = group::scalar_map(dst, &ctx::keccak(&[msg, &ctr.to_be_bytes()]));
        if retry != group::scalar_zero() {
            return retry;
        }
    }
    unreachable!("the counter space is unbounded")
}

/// Strong Fiat-Shamir statement commitment binding domain, commitment-key domain `DST_CK`,
/// hand transcript `h_k`, joint key `Y`, input deck `inn`, and output deck `out`.
fn statement_hash(h_k: &Hash, joint: &G1, inn: &[Cipher; CARDS], out: &[Cipher; CARDS]) -> Hash {
    let joint_b = group::point_encode(joint);
    let inn_b = deck::deck_encode(inn);
    let out_b = deck::deck_encode(out);
    ctx::keccak(&[DST_STMT, DST_CK, h_k, &joint_b, &inn_b, &out_b])
}

fn challenge_x(stmt: &Hash, c_a: &G1) -> Scalar {
    let c_a_b = group::point_encode(c_a);
    let digest = ctx::keccak(&[stmt, &c_a_b]);
    nonzero_scalar_map(DST_X, &digest)
}

fn challenge_yz(stmt: &Hash, c_a: &G1, x: &Scalar, c_b: &G1) -> (Scalar, Scalar) {
    let c_a_b = group::point_encode(c_a);
    let x_b = group::scalar_encode(x);
    let c_b_b = group::point_encode(c_b);
    let dy = ctx::keccak(&[stmt, &c_a_b, &x_b, &c_b_b]);
    let y = nonzero_scalar_map(DST_Y, &dy);
    let y_b = group::scalar_encode(&y);
    let dz = ctx::keccak(&[stmt, &c_a_b, &x_b, &c_b_b, &y_b]);
    let z = nonzero_scalar_map(DST_Z, &dz);
    (y, z)
}

fn challenge_e(stmt: &Hash, points: &[&G1; 8], challenges: &[&Scalar; 3]) -> Scalar {
    let p_enc: [[u8; group::POINT_BYTES]; 8] =
        std::array::from_fn(|i| group::point_encode(points[i]));
    let s_enc: [[u8; group::SCALAR_BYTES]; 3] =
        std::array::from_fn(|i| group::scalar_encode(challenges[i]));
    let digest = ctx::keccak(&[
        stmt, &p_enc[0], &s_enc[0], &p_enc[1], &s_enc[1], &s_enc[2], &p_enc[2], &p_enc[3],
        &p_enc[4], &p_enc[5], &p_enc[6], &p_enc[7],
    ]);
    nonzero_scalar_map(DST_E, &digest)
}

/// Computes `[x^1, x^2, ..., x^52]`.
fn x_powers(x: &Scalar) -> [Scalar; CARDS] {
    let mut cur = x.clone();
    std::array::from_fn(|i| {
        if i > 0 {
            cur = cur.clone() * x;
        }
        cur.clone()
    })
}

/// Checks that no point in a deck is the point at infinity.
fn check_deck_non_zero(deck: &[Cipher; CARDS]) -> Result<(), String> {
    for c in deck {
        if group::is_zero(&c.u) || group::is_zero(&c.v) {
            return Err("a deck ciphertext contains the point at infinity".into());
        }
    }
    Ok(())
}

/// Verify that `out` is a valid zero-knowledge permutation-plus-rerandomisation of `inn` under
/// the joint key `joint` and the phase's bound transcript hash `h_k`.
///
/// Consensus-safe: deterministic single-threaded MSMs, fixed 52-card bounds, canonical subgroup
/// decoding, zero `unsafe`, zero floats, zero I/O, zero `Box::leak`. Always rejects toy proofs.
///
/// # Errors
///
/// Returns an error if any point is invalid or infinity, the proof length or version is wrong,
/// or any of the five Bayer-Groth verification equations fail.
pub fn verify_shuffle(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    out: &[Cipher; CARDS],
    proof: &[u8],
    joint: &G1,
) -> Result<(), String> {
    if group::is_zero(joint) {
        return Err("the joint key cannot be the point at infinity".into());
    }
    check_deck_non_zero(inn)?;
    check_deck_non_zero(out)?;

    let p = decode_proof(proof)?;
    let ck = commitment_key();
    let stmt = statement_hash(h_k, joint, inn, out);

    // Recompute strong Fiat-Shamir challenges in exact protocol round order.
    let x = challenge_x(&stmt, &p.c_a);
    let (y, z) = challenge_yz(&stmt, &p.c_a, &x, &p.c_b);
    let e = challenge_e(
        &stmt,
        &[
            &p.c_a, &p.c_b, &p.c_alpha, &p.c_s, &p.c_t, &p.c_beta, &p.e_u, &p.e_v,
        ],
        &[&x, &y, &z],
    );

    let x_pows = x_powers(&x);

    // Target product: Π_{k=0..52} (y·k + x^{k+1} - z).
    let mut target_prod = group::scalar_one();
    for (k, x_pow) in x_pows.iter().enumerate() {
        let term = (y.clone() * &group::scalar_from_u64(k as u64)) + x_pow - &z;
        target_prod *= &term;
    }

    // Check 1 (Product linear): Com(a_tilde; r_a_tilde) == e·c_D + c_alpha
    // where c_D = y·c_A + c_B - z·Σ H_j.
    let c_d = group::sub(
        &group::add(&group::mul(&p.c_a, &y), &p.c_b),
        &group::mul(&ck.h_sum, &z),
    );
    let lhs1 = ck.commit_full(&p.a_tilde, &p.r_a_tilde);
    let rhs1 = group::add(&group::mul(&c_d, &e), &p.c_alpha);
    if !group::point_eq(&lhs1, &rhs1) {
        return Err("shuffle proof failed product-linear verification".into());
    }

    // Check 2 (Product quadratic): Com(v_0..v_50; r_s_tilde) == e·c_s + c_t
    // where b_tilde[0] = a_tilde[0], b_tilde[51] = e·target_prod,
    // and v[i] = e·b_tilde[i+1] - b_tilde[i]·a_tilde[i+1].
    let mut b_tilde: [Scalar; CARDS] = std::array::from_fn(|_| group::scalar_zero());
    b_tilde[0] = p.a_tilde[0].clone();
    b_tilde[1..=MID_LEN].clone_from_slice(&p.b_tilde_mid);
    b_tilde[CARDS - 1] = e.clone() * &target_prod;

    let v_vec: [Scalar; SHORT_LEN] = std::array::from_fn(|i| {
        let lhs = e.clone() * &b_tilde[i + 1];
        let rhs = b_tilde[i].clone() * &p.a_tilde[i + 1];
        lhs - &rhs
    });
    let lhs2 = ck.commit_short(&v_vec, &p.r_s_tilde);
    let rhs2 = group::add(&group::mul(&p.c_s, &e), &p.c_t);
    if !group::point_eq(&lhs2, &rhs2) {
        return Err("shuffle proof failed product-quadratic verification".into());
    }

    // Check 3 (Linear c_B): Com(b_lin_tilde; r_b_tilde) == e·c_B + c_beta.
    let lhs3 = ck.commit_full(&p.b_lin_tilde, &p.r_b_tilde);
    let rhs3 = group::add(&group::mul(&p.c_b, &e), &p.c_beta);
    if !group::point_eq(&lhs3, &rhs3) {
        return Err("shuffle proof failed linear-commitment verification".into());
    }

    // Check 4 (Linear U'): Σ b_lin_tilde[j]·U'_j - rho_tilde·G == e·(Σ x^{k+1}·U_k) + e_u.
    let inn_u: [G1; CARDS] = std::array::from_fn(|k| inn[k].u);
    let u_target = group::msm(&inn_u, &x_pows);
    let mut out_u_ext = Vec::with_capacity(CARDS + 1);
    out_u_ext.extend(out.iter().map(|c| c.u));
    out_u_ext.push(group::generator());
    let mut lin_scalars = Vec::with_capacity(CARDS + 1);
    lin_scalars.extend_from_slice(&p.b_lin_tilde);
    lin_scalars.push(group::scalar_neg(&p.rho_tilde));

    let lhs4 = group::msm(&out_u_ext, &lin_scalars);
    let rhs4 = group::add(&group::mul(&u_target, &e), &p.e_u);
    if !group::point_eq(&lhs4, &rhs4) {
        return Err("shuffle proof failed ciphertext-U verification".into());
    }

    // Check 5 (Linear V'): Σ b_lin_tilde[j]·V'_j - rho_tilde·Y == e·(Σ x^{k+1}·V_k) + e_v.
    let inn_v: [G1; CARDS] = std::array::from_fn(|k| inn[k].v);
    let v_target = group::msm(&inn_v, &x_pows);
    let mut out_v_ext = Vec::with_capacity(CARDS + 1);
    out_v_ext.extend(out.iter().map(|c| c.v));
    out_v_ext.push(*joint);

    let lhs5 = group::msm(&out_v_ext, &lin_scalars);
    let rhs5 = group::add(&group::mul(&v_target, &e), &p.e_v);
    if !group::point_eq(&lhs5, &rhs5) {
        return Err("shuffle proof failed ciphertext-V verification".into());
    }

    Ok(())
}

/// Validates that `perm` is a bijection on `0..52`.
#[cfg(feature = "prover")]
fn validate_perm(perm: &[u8; CARDS]) -> Result<(), String> {
    let mut seen = [false; CARDS];
    for &p in perm {
        let idx = p as usize;
        if idx >= CARDS || seen[idx] {
            return Err("the shuffle permutation is not a valid bijection on 0..52".into());
        }
        seen[idx] = true;
    }
    Ok(())
}

/// Prove a real zero-knowledge Bayer-Groth shuffle:
/// `out[j] = inn[perm[j]] + (masks[j]·G, masks[j]·Y)` using deterministic witness-keyed
/// blinding scalars derived from `(perm, masks, stmt_hash)`.
///
/// For production client calls with fresh CSPRNG entropy, prefer [`prove_shuffle_with_seed`].
///
/// # Errors
///
/// Returns an error if `perm` is not a bijection on `0..52`, `masks.len() != 52`, `joint` or any
/// ciphertext point is infinity, or rerandomisation hits infinity.
#[cfg(feature = "prover")]
pub fn prove_shuffle(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    perm: &[u8; CARDS],
    masks: &[Scalar],
    joint: &G1,
) -> Result<([Cipher; CARDS], Vec<u8>), String> {
    let det_seed = ctx::keccak(&[DST_PRF, b"det", h_k, perm]);
    prove_shuffle_with_seed(h_k, inn, perm, masks, joint, &det_seed)
}

/// Prove a real zero-knowledge Bayer-Groth shuffle, mixing 32 bytes of caller-provided CSPRNG
/// `aux_seed` into the zero-knowledge blinding scalars.
///
/// # Errors
///
/// Returns an error if `perm` is not a bijection on `0..52`, `masks.len() != 52`, `joint` or any
/// ciphertext point is infinity, or rerandomisation hits infinity.
#[cfg(feature = "prover")]
pub fn prove_shuffle_with_seed(
    h_k: &Hash,
    inn: &[Cipher; CARDS],
    perm: &[u8; CARDS],
    masks: &[Scalar],
    joint: &G1,
    aux_seed: &Hash,
) -> Result<([Cipher; CARDS], Vec<u8>), String> {
    validate_perm(perm)?;
    if masks.len() != CARDS {
        return Err(format!(
            "the shuffle prover needs {CARDS} masks, not {}",
            masks.len()
        ));
    }
    if group::is_zero(joint) {
        return Err("the joint key cannot be the point at infinity".into());
    }
    check_deck_non_zero(inn)?;

    let g = group::generator();
    let mut out = [Cipher {
        u: group::point_zero(),
        v: group::point_zero(),
    }; CARDS];
    for (j, c) in out.iter_mut().enumerate() {
        let src = &inn[perm[j] as usize];
        let s = &masks[j];
        c.u = group::add(&src.u, &group::mul(&g, s));
        c.v = group::add(&src.v, &group::mul(joint, s));
        if group::is_zero(&c.u) || group::is_zero(&c.v) {
            return Err("rerandomised ciphertext hit the point at infinity".into());
        }
    }

    let ck = commitment_key();
    let stmt = statement_hash(h_k, joint, inn, &out);

    // Key the blinding PRF on caller entropy, statement hash, permutation, and all 52 secret masks.
    let mut mask_bytes = group::ZeroizingBytes(Vec::with_capacity(CARDS * group::SCALAR_BYTES));
    for m in masks {
        mask_bytes.0.extend_from_slice(&group::scalar_encode(m));
    }
    let prf_key = group::ZeroizingBytes(ctx::keccak(&[
        DST_PRF,
        aux_seed,
        &stmt,
        perm,
        &mask_bytes.0,
    ]));
    drop(mask_bytes);

    let a_vec: [Scalar; CARDS] = std::array::from_fn(|j| group::scalar_from_u64(perm[j] as u64));

    let mut out_u_ext = Vec::with_capacity(CARDS + 1);
    out_u_ext.extend(out.iter().map(|c| c.u));
    out_u_ext.push(g);
    let mut out_v_ext = Vec::with_capacity(CARDS + 1);
    out_v_ext.extend(out.iter().map(|c| c.v));
    out_v_ext.push(*joint);

    for attempt in 0u64..16 {
        let attempt_b = attempt.to_be_bytes();
        let blind = |tag: &[u8], idx: u32| -> Scalar {
            group::scalar_map(
                DST_BLIND,
                &ctx::keccak(&[&prf_key.0, &attempt_b, tag, &idx.to_be_bytes()]),
            )
        };

        // Round 1: commit to permutation vector a_j = π(j).
        let r_a = blind(b"r_a", 0);
        let c_a = ck.commit_full(&a_vec, &r_a);

        // Challenge 1: x ∈ Fr*.
        let x = challenge_x(&stmt, &c_a);
        let x_pows = x_powers(&x);

        // Round 2: commit to permuted powers b_j = x^{π(j)+1}.
        let b_vec: [Scalar; CARDS] = std::array::from_fn(|j| x_pows[perm[j] as usize].clone());
        let r_b = blind(b"r_b", 0);
        let c_b = ck.commit_full(&b_vec, &r_b);

        // Challenge 2: (y, z) ∈ (Fr*)^2.
        let (y, z) = challenge_yz(&stmt, &c_a, &x, &c_b);

        // Combined vector d_j = y·π(j) + b_j - z and partial products p_j = Π_{m=0..=j} d_m.
        let d_vec: [Scalar; CARDS] =
            std::array::from_fn(|j| (y.clone() * &a_vec[j]) + &b_vec[j] - &z);
        let r_d = (y.clone() * &r_a) + &r_b;
        let mut p_vec: [Scalar; CARDS] = std::array::from_fn(|_| group::scalar_zero());
        p_vec[0] = d_vec[0].clone();
        for j in 1..CARDS {
            p_vec[j] = p_vec[j - 1].clone() * &d_vec[j];
        }

        // Round 3a: BG12 §5.3 Single-Value Product Argument commitments.
        let alpha: [Scalar; CARDS] = std::array::from_fn(|j| blind(b"alpha", j as u32));
        let delta: [Scalar; CARDS] = std::array::from_fn(|j| {
            if j == 0 {
                alpha[0].clone()
            } else if j == CARDS - 1 {
                group::scalar_zero()
            } else {
                blind(b"delta", j as u32)
            }
        });

        let s_vec: [Scalar; SHORT_LEN] = std::array::from_fn(|i| {
            let term1 = d_vec[i + 1].clone() * &delta[i];
            let term2 = p_vec[i].clone() * &alpha[i + 1];
            delta[i + 1].clone() - &term1 - &term2
        });
        let t_vec: [Scalar; SHORT_LEN] =
            std::array::from_fn(|i| group::scalar_neg(&(delta[i].clone() * &alpha[i + 1])));

        let r_alpha = blind(b"r_alpha", 0);
        let r_s = blind(b"r_s", 0);
        let r_t = blind(b"r_t", 0);
        let c_alpha = ck.commit_full(&alpha, &r_alpha);
        let c_s = ck.commit_short(&s_vec, &r_s);
        let c_t = ck.commit_short(&t_vec, &r_t);

        // Round 3b: Linear multi-exponentiation Sigma commitments.
        let beta: [Scalar; CARDS] = std::array::from_fn(|j| blind(b"beta", j as u32));
        let r_beta = blind(b"r_beta", 0);
        let tau = blind(b"tau", 0);
        let c_beta = ck.commit_full(&beta, &r_beta);

        let mut beta_ext = Vec::with_capacity(CARDS + 1);
        beta_ext.extend_from_slice(&beta);
        beta_ext.push(group::scalar_neg(&tau));
        let e_u = group::msm(&out_u_ext, &beta_ext);
        let e_v = group::msm(&out_v_ext, &beta_ext);

        // Canonical point encodings reject infinity; re-roll attempt if any commitment hit zero.
        if [c_a, c_b, c_alpha, c_s, c_t, c_beta, e_u, e_v]
            .iter()
            .any(group::is_zero)
        {
            continue;
        }

        // Challenge 3: strong Fiat-Shamir challenge e ∈ Fr*.
        let e = challenge_e(
            &stmt,
            &[&c_a, &c_b, &c_alpha, &c_s, &c_t, &c_beta, &e_u, &e_v],
            &[&x, &y, &z],
        );

        // Responses.
        let a_tilde: [Scalar; CARDS] = std::array::from_fn(|j| (e.clone() * &d_vec[j]) + &alpha[j]);
        let b_tilde_mid: [Scalar; MID_LEN] =
            std::array::from_fn(|i| (e.clone() * &p_vec[i + 1]) + &delta[i + 1]);
        let r_a_tilde = (e.clone() * &r_d) + &r_alpha;
        let r_s_tilde = (e.clone() * &r_s) + &r_t;

        let b_lin_tilde: [Scalar; CARDS] =
            std::array::from_fn(|j| (e.clone() * &b_vec[j]) + &beta[j]);
        let r_b_tilde = (e.clone() * &r_b) + &r_beta;

        let mut rho_star = group::scalar_zero();
        for (b, m) in b_vec.iter().zip(masks.iter()) {
            rho_star += &(b.clone() * m);
        }
        let rho_tilde = (e * &rho_star) + &tau;

        let proof = ShuffleProof {
            c_a,
            c_b,
            c_alpha,
            c_s,
            c_t,
            c_beta,
            e_u,
            e_v,
            a_tilde,
            b_tilde_mid,
            r_a_tilde,
            r_s_tilde,
            b_lin_tilde,
            r_b_tilde,
            rho_tilde,
        };
        return Ok((out, encode_proof(&proof)));
    }

    Err("failed to generate non-infinity shuffle commitments".into())
}

/// Unbiased Fisher–Yates permutation of `0..52` sampled from a 32-byte seed using Keccak256
/// rejection sampling (zero modulo bias).
#[cfg(feature = "prover")]
pub fn sample_perm(seed: &Hash) -> [u8; CARDS] {
    let mut perm: [u8; CARDS] = std::array::from_fn(|j| j as u8);
    let mut ctr = 0u64;
    for i in (1..CARDS).rev() {
        let bound = (i + 1) as u32;
        let limit = u32::MAX - (u32::MAX % bound);
        let j = loop {
            let block = ctx::keccak(&[DST_SAMPLE_PERM, seed, &ctr.to_be_bytes()]);
            ctr += 1;
            let mut found = None;
            for chunk in block.chunks_exact(4) {
                let v = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if v < limit {
                    found = Some((v % bound) as usize);
                    break;
                }
            }
            if let Some(pick) = found {
                break pick;
            }
        };
        perm.swap(i, j);
    }
    perm
}

/// 52 non-zero ElGamal rerandomisation scalars derived from a 32-byte seed.
#[cfg(feature = "prover")]
pub fn sample_masks(seed: &Hash) -> Vec<Scalar> {
    (0..CARDS as u8)
        .map(|j| {
            let digest = ctx::keccak(&[DST_SAMPLE_MASK, seed, &[j]]);
            nonzero_scalar_map(DST_SAMPLE_MASK, &digest)
        })
        .collect()
}

/// Deterministic helper masks for legacy dev-test call sites.
#[cfg(all(
    feature = "prover",
    feature = "toy",
    debug_assertions,
    poker_dev_profile
))]
pub fn toy_masks(h_k: &Hash, seat: u8) -> Vec<Scalar> {
    let seed = ctx::keccak(&[h_k, b"toy-masks", &[seat]]);
    sample_masks(&seed)
}

/// Deterministic helper permutation for legacy dev-test call sites.
#[cfg(all(
    feature = "prover",
    feature = "toy",
    debug_assertions,
    poker_dev_profile
))]
pub fn toy_perm(h_k: &Hash, seat: u8) -> [u8; CARDS] {
    let seed = ctx::keccak(&[h_k, b"toy-perm", &[seat]]);
    sample_perm(&seed)
}

pub use deck::deck_decode;
