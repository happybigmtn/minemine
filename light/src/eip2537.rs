//! Frozen EIP-2537 BLS12-381 `MinSig` framing and cross-language verification vectors (D-505).
//!
//! Ethereum Pectra (EIP-2537, precompiles `0x0b`–`0x11`) verifies BLS12-381 pairings natively on
//! Ethereum L1 and Base/OP-Stack L2s. Because Draupnir uses Commonware's `MinSig` variant:
//! - Threshold consensus signatures live in **G1** (48-byte Zcash compressed → 128-byte EIP-2537
//!   uncompressed: `0x00*16 || x_be48 || 0x00*16 || y_be48`).
//! - Term group public keys live in **G2** (96-byte Zcash compressed → 256-byte EIP-2537
//!   uncompressed: `x_c0_64 || x_c1_64 || y_c0_64 || y_c1_64`).
//! - Message hashing maps into **G1** using RFC 9380 `G1_MESSAGE` DST
//!   (`BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_POP_`), domain-separated with
//!   `consensus_namespace_for(chain_id)`.
//!
//! Freezing these encodings and domain separators at genesis guarantees that Base/Ethereum light
//! clients and future bridged USDC vaults can verify Draupnir finality certificates without a
//! regenesis.
use mine_core::Hash;
use mine_node::types::{BlockHeader, CONSENSUS_NAMESPACE};

/// RFC 9380 hash-to-G1 ciphersuite DST used by Commonware `bls12381::primitives::variant::MinSig`.
pub const RFC9380_G1_MESSAGE_DST: &[u8] = b"BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_POP_";

/// EIP-2537 padded base-field element (`Fp`) width in bytes (16 leading zero bytes + 48-byte BE).
pub const EIP2537_FP_BYTES: usize = 64;

/// EIP-2537 uncompressed G1 point width (`Fp(x) || Fp(y)` = 128 bytes).
pub const EIP2537_G1_BYTES: usize = 2 * EIP2537_FP_BYTES;

/// EIP-2537 uncompressed G2 point width (`Fp2(x) || Fp2(y)` = 256 bytes).
pub const EIP2537_G2_BYTES: usize = 4 * EIP2537_FP_BYTES;

/// EIP-2537 BLS12-381 `PAIRING` precompile address (`0x0f`).
pub const EIP2537_PAIRING_PRECOMPILE: u8 = 0x0f;

/// EIP-2537 BLS12-381 `MAP_FP_TO_G1` precompile address (`0x10`).
pub const EIP2537_MAP_FP_TO_G1_PRECOMPILE: u8 = 0x10;

/// Compute the chain-bound consensus signing namespace (`DRAUPNIR_CONSENSUS || 0x00 || chain_id`),
/// preventing cross-fork BLS finality certificate replay if validator keys are ever reused.
#[must_use]
pub fn consensus_namespace_for(chain_id: &Hash) -> Vec<u8> {
    let mut out = Vec::with_capacity(CONSENSUS_NAMESPACE.len() + 1 + 32);
    out.extend_from_slice(CONSENSUS_NAMESPACE);
    out.push(0x00);
    out.extend_from_slice(chain_id);
    out
}

/// Left-pad a 48-byte big-endian BLS12-381 `Fp` coordinate into EIP-2537's 64-byte word layout.
#[must_use]
pub fn pad_fp_to_eip2537(fp48: &[u8; 48]) -> [u8; EIP2537_FP_BYTES] {
    let mut out = [0u8; EIP2537_FP_BYTES];
    out[16..64].copy_from_slice(fp48);
    out
}

/// Encode raw uncompressed G1 coordinates `(x_be48, y_be48)` into EIP-2537's 128-byte input format.
#[must_use]
pub fn encode_g1_eip2537(x_be48: &[u8; 48], y_be48: &[u8; 48]) -> [u8; EIP2537_G1_BYTES] {
    let mut out = [0u8; EIP2537_G1_BYTES];
    out[0..64].copy_from_slice(&pad_fp_to_eip2537(x_be48));
    out[64..128].copy_from_slice(&pad_fp_to_eip2537(y_be48));
    out
}

/// Encode raw uncompressed G2 coordinates `(x_c0, x_c1, y_c0, y_c1)` into EIP-2537's 256-byte
/// input format (`c0` real part first, `c1` imaginary part second, matching EIP-2537 §Fp2).
#[must_use]
pub fn encode_g2_eip2537(
    x_c0: &[u8; 48],
    x_c1: &[u8; 48],
    y_c0: &[u8; 48],
    y_c1: &[u8; 48],
) -> [u8; EIP2537_G2_BYTES] {
    let mut out = [0u8; EIP2537_G2_BYTES];
    out[0..64].copy_from_slice(&pad_fp_to_eip2537(x_c0));
    out[64..128].copy_from_slice(&pad_fp_to_eip2537(x_c1));
    out[128..192].copy_from_slice(&pad_fp_to_eip2537(y_c0));
    out[192..256].copy_from_slice(&pad_fp_to_eip2537(y_c1));
    out
}

/// Canonical 2-pair EIP-2537 `PAIRING` (`0x0f`) input (`2 * (128 + 256) = 768` bytes):
/// `e(sig_g1, neg_g2_gen) * e(hash_to_g1(msg), pk_g2) == 1`.
#[must_use]
pub fn encode_pairing_check_input(
    sig_g1: &[u8; EIP2537_G1_BYTES],
    neg_g2_generator: &[u8; EIP2537_G2_BYTES],
    msg_g1: &[u8; EIP2537_G1_BYTES],
    group_pk_g2: &[u8; EIP2537_G2_BYTES],
) -> [u8; 768] {
    let mut out = [0u8; 768];
    out[0..128].copy_from_slice(sig_g1);
    out[128..384].copy_from_slice(neg_g2_generator);
    out[384..512].copy_from_slice(msg_g1);
    out[512..768].copy_from_slice(group_pk_g2);
    out
}

/// Self-contained EIP-2537 header verification vector exported for Solidity/Foundry parity tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderVerificationFrame {
    /// Domain-bound consensus namespace (`DRAUPNIR_CONSENSUS || 0x00 || chain_id`).
    pub namespace: Vec<u8>,
    /// RFC 9380 G1 hash-to-curve DST.
    pub dst: &'static [u8],
    /// Canonical encoded compact [`BlockHeader`] bytes.
    pub header_bytes: Vec<u8>,
    /// SHA-256 block digest certified by Simplex BLS12-381 `MinSig`.
    pub header_digest: [u8; 32],
    /// State root committed inside the header.
    pub state_root: Hash,
    /// Events root committed inside the header.
    pub events_root: Hash,
    /// Outbox root committed inside the header (zero while bridge disabled).
    pub outbox_root: Hash,
}

impl HeaderVerificationFrame {
    /// Construct the frozen EIP-2537 verification frame for `header`.
    #[must_use]
    pub fn from_header(header: &BlockHeader) -> Self {
        let digest = header.digest();
        let mut header_digest = [0u8; 32];
        header_digest.copy_from_slice(digest.as_ref());
        Self {
            namespace: consensus_namespace_for(&header.chain_id),
            dst: RFC9380_G1_MESSAGE_DST,
            header_bytes: header.encode(),
            header_digest,
            state_root: header.state_root,
            events_root: header.events_root,
            outbox_root: header.outbox_root,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_is_distinct_per_chain_id() {
        let a = consensus_namespace_for(&[0x01; 32]);
        let b = consensus_namespace_for(&[0x02; 32]);
        assert_ne!(a, b);
        assert_eq!(a.len(), CONSENSUS_NAMESPACE.len() + 1 + 32);
        assert!(a.starts_with(CONSENSUS_NAMESPACE));
        assert_eq!(a[CONSENSUS_NAMESPACE.len()], 0x00);
    }

    #[test]
    fn eip2537_point_padding_and_pairing_layout_are_exact() {
        let fp = [0xab; 48];
        let padded = pad_fp_to_eip2537(&fp);
        assert_eq!(&padded[0..16], &[0u8; 16]);
        assert_eq!(&padded[16..64], &fp);

        let g1 = encode_g1_eip2537(&[0x11; 48], &[0x22; 48]);
        assert_eq!(g1.len(), 128);
        assert_eq!(&g1[0..16], &[0u8; 16]);
        assert_eq!(&g1[64..80], &[0u8; 16]);

        let g2 = encode_g2_eip2537(&[0x01; 48], &[0x02; 48], &[0x03; 48], &[0x04; 48]);
        assert_eq!(g2.len(), 256);
        let pairing = encode_pairing_check_input(&g1, &g2, &g1, &g2);
        assert_eq!(pairing.len(), 768);
        assert_eq!(&pairing[0..128], &g1);
        assert_eq!(&pairing[128..384], &g2);
        assert_eq!(&pairing[384..512], &g1);
        assert_eq!(&pairing[512..768], &g2);
    }
}
