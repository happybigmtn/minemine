//! keccak-256 and the byte shapes shared with the hall contract.
use sha3::{Digest, Keccak256};

pub type Hash = [u8; 32];

pub fn keccak256(data: &[u8]) -> Hash {
    Keccak256::digest(data).into()
}

/// Lower-case hex with a 0x prefix.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("0x");
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// Bytes from 0x-prefixed hex of either case.
pub fn parse_hex(s: &str) -> Option<Vec<u8>> {
    let body = s.strip_prefix("0x")?.as_bytes();
    if body.len() % 2 != 0 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    body.chunks(2)
        .map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?))
        .collect()
}

/// A seed as a log holds it: 32 bytes of lower-case hex.
pub fn parse_seed(s: &str) -> Option<Hash> {
    if s.len() != 66 || s.bytes().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    parse_hex(s)?.try_into().ok()
}

/// A signed integer as a 32-byte big-endian word, two's complement: Solidity's int256.
pub fn word_i64(n: i64) -> [u8; 32] {
    let mut out = if n < 0 { [0xff; 32] } else { [0; 32] };
    out[24..].copy_from_slice(&n.to_be_bytes());
    out
}

pub fn word_u128(n: u128) -> [u8; 32] {
    let mut out = [0; 32];
    out[16..].copy_from_slice(&n.to_be_bytes());
    out
}
