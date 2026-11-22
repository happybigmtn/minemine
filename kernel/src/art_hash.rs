//! Zero-dependency, deterministic `BLAKE3-256` and `SHA-256` digests plus canonical
//! `RSARTB01` multi-file bundle verification for on-chain ART release storage (`art.rs`).
//!
//! `mine-kernel` forbids external dependencies and `unsafe` code; these pure-Rust primitives
//! allow the kernel itself to verify every sealed on-chain generator bundle and dependency
//! against its declared `BLAKE3-256` and `SHA-256` hashes deterministically at consensus time.

/// Magic header for canonical rsociety ART multi-file bundles (`rsociety-art-bundle/v1`).
pub const RSARTB01_MAGIC: &[u8; 8] = b"RSARTB01";

const B3_IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const B3_MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

const B3_CHUNK_LEN: usize = 1024;
const B3_BLOCK_LEN: usize = 64;
const B3_CHUNK_START: u32 = 1;
const B3_CHUNK_END: u32 = 2;
const B3_PARENT: u32 = 4;
const B3_ROOT: u32 = 8;

#[inline]
fn b3_g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(mx);
    s[d] = (s[d] ^ s[a]).rotate_right(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(12);
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(my);
    s[d] = (s[d] ^ s[a]).rotate_right(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(7);
}

#[inline]
fn b3_round(s: &mut [u32; 16], m: &[u32; 16]) {
    b3_g(s, 0, 4, 8, 12, m[0], m[1]);
    b3_g(s, 1, 5, 9, 13, m[2], m[3]);
    b3_g(s, 2, 6, 10, 14, m[4], m[5]);
    b3_g(s, 3, 7, 11, 15, m[6], m[7]);
    b3_g(s, 0, 5, 10, 15, m[8], m[9]);
    b3_g(s, 1, 6, 11, 12, m[10], m[11]);
    b3_g(s, 2, 7, 8, 13, m[12], m[13]);
    b3_g(s, 3, 4, 9, 14, m[14], m[15]);
}

#[inline]
fn b3_permute(m: &mut [u32; 16]) {
    let mut next = [0u32; 16];
    for (dst, &src_idx) in next.iter_mut().zip(B3_MSG_PERMUTATION.iter()) {
        *dst = m[src_idx];
    }
    *m = next;
}

fn b3_compress(
    cv: &[u32; 8],
    block_words: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut s = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        B3_IV[0],
        B3_IV[1],
        B3_IV[2],
        B3_IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut m = *block_words;
    for r in 0..7 {
        b3_round(&mut s, &m);
        if r < 6 {
            b3_permute(&mut m);
        }
    }
    for i in 0..8 {
        s[i] ^= s[i + 8];
        s[i + 8] ^= cv[i];
    }
    s
}

fn words_from_le_bytes(bytes: &[u8]) -> [u32; 16] {
    let mut words = [0u32; 16];
    for (i, chunk) in bytes.chunks(4).enumerate() {
        let mut arr = [0u8; 4];
        arr[..chunk.len()].copy_from_slice(chunk);
        words[i] = u32::from_le_bytes(arr);
    }
    words
}

struct B3Output {
    cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl B3Output {
    fn chaining_value(&self) -> [u32; 8] {
        let out = b3_compress(
            &self.cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags,
        );
        let mut cv = [0u32; 8];
        cv.copy_from_slice(&out[..8]);
        cv
    }

    fn root_bytes(&self) -> [u8; 32] {
        let words = b3_compress(
            &self.cv,
            &self.block_words,
            0,
            self.block_len,
            self.flags | B3_ROOT,
        );
        let mut out = [0u8; 32];
        for (i, &w) in words[..8].iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

fn b3_chunk_output(chunk: &[u8], chunk_index: u64) -> B3Output {
    let mut cv = B3_IV;
    if chunk.is_empty() {
        return B3Output {
            cv,
            block_words: [0u32; 16],
            counter: chunk_index,
            block_len: 0,
            flags: B3_CHUNK_START | B3_CHUNK_END,
        };
    }
    let num_blocks = chunk.len().div_ceil(B3_BLOCK_LEN);
    for b in 0..num_blocks {
        let start = b * B3_BLOCK_LEN;
        let end = (start + B3_BLOCK_LEN).min(chunk.len());
        let block = &chunk[start..end];
        let block_words = words_from_le_bytes(block);
        let mut flags = 0u32;
        if b == 0 {
            flags |= B3_CHUNK_START;
        }
        if b + 1 == num_blocks {
            flags |= B3_CHUNK_END;
            return B3Output {
                cv,
                block_words,
                counter: chunk_index,
                block_len: block.len() as u32,
                flags,
            };
        }
        let out = b3_compress(&cv, &block_words, chunk_index, block.len() as u32, flags);
        cv.copy_from_slice(&out[..8]);
    }
    unreachable!("num_blocks >= 1")
}

fn b3_parent_output(left_cv: [u32; 8], right_cv: [u32; 8]) -> B3Output {
    let mut block_words = [0u32; 16];
    block_words[..8].copy_from_slice(&left_cv);
    block_words[8..].copy_from_slice(&right_cv);
    B3Output {
        cv: B3_IV,
        block_words,
        counter: 0,
        block_len: B3_BLOCK_LEN as u32,
        flags: B3_PARENT,
    }
}

/// Compute standard `BLAKE3-256` digest over `data` (per the official BLAKE3 specification).
#[must_use]
pub fn blake3_256(data: &[u8]) -> [u8; 32] {
    if data.len() <= B3_CHUNK_LEN {
        return b3_chunk_output(data, 0).root_bytes();
    }
    let total_chunks = data.len().div_ceil(B3_CHUNK_LEN);
    let mut cv_stack: Vec<[u32; 8]> = Vec::new();
    for chunk_idx in 0..total_chunks - 1 {
        let start = chunk_idx * B3_CHUNK_LEN;
        let mut new_cv =
            b3_chunk_output(&data[start..start + B3_CHUNK_LEN], chunk_idx as u64).chaining_value();
        let mut completed = (chunk_idx + 1) as u64;
        while (completed & 1) == 0 {
            let left_cv = cv_stack
                .pop()
                .expect("Merkle stack has left sibling for every even completion");
            new_cv = b3_parent_output(left_cv, new_cv).chaining_value();
            completed >>= 1;
        }
        cv_stack.push(new_cv);
    }
    let last_idx = total_chunks - 1;
    let last_start = last_idx * B3_CHUNK_LEN;
    let mut output = b3_chunk_output(&data[last_start..], last_idx as u64);
    while let Some(left_cv) = cv_stack.pop() {
        let right_cv = output.chaining_value();
        output = b3_parent_output(left_cv, right_cv);
    }
    output.root_bytes()
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Compute standard `SHA-256` digest over `data` (FIPS 180-4).
#[must_use]
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let padded_len = (data.len() + 9).div_ceil(64) * 64;
    let mut padded = Vec::with_capacity(padded_len);
    padded.extend_from_slice(data);
    padded.push(0x80);
    padded.resize(padded_len - 8, 0);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for (dst, word_bytes) in w[..16].iter_mut().zip(chunk.chunks_exact(4)) {
            *dst = u32::from_be_bytes([word_bytes[0], word_bytes[1], word_bytes[2], word_bytes[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (&k, &wi) in SHA256_K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, &word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Format a 32-byte digest as lowercase ASCII hex into a 64-byte stack buffer.
#[must_use]
pub fn hex_lower_32(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Validate a relative path inside an `RSARTB01` bundle archive (rejects traversal/absolute paths).
fn is_safe_bundle_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > 256
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
    {
        return false;
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

/// Compute the canonical AR-02 manifest `(codeHashBlake3, codeHashSha256)` over an uncompressed
/// `RSARTB01` multi-file bundle archive.
///
/// Format:
/// - `8B`: magic `b"RSARTB01"`
/// - `4B`: `file_count: u32 BE` (`>= 1`)
/// - For each file:
///   - `2B`: `path_len: u16 BE`
///   - `path_len B`: UTF-8 safe relative path
///   - `4B`: `data_len: u32 BE`
///   - `data_len B`: exact raw file bytes
///
/// Returns `None` if the archive is malformed, contains unsafe/duplicate paths, or has trailing bytes.
#[must_use]
pub fn rsartb01_manifest_hashes(archive: &[u8]) -> Option<([u8; 32], [u8; 32])> {
    if archive.len() < 12 || &archive[..8] != RSARTB01_MAGIC {
        return None;
    }
    let file_count = u32::from_be_bytes(archive[8..12].try_into().ok()?) as usize;
    if file_count == 0 || file_count > 1_024 {
        return None;
    }
    let mut pos = 12usize;
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut combined = String::new();
    for _ in 0..file_count {
        if pos.checked_add(2)? > archive.len() {
            return None;
        }
        let path_len = u16::from_be_bytes(archive[pos..pos + 2].try_into().ok()?) as usize;
        pos += 2;
        let path_end = pos.checked_add(path_len)?;
        if path_end > archive.len() {
            return None;
        }
        let path = core::str::from_utf8(&archive[pos..path_end]).ok()?;
        if !is_safe_bundle_path(path) || !seen.insert(path) {
            return None;
        }
        pos = path_end;
        if pos.checked_add(4)? > archive.len() {
            return None;
        }
        let data_len = u32::from_be_bytes(archive[pos..pos + 4].try_into().ok()?) as usize;
        pos += 4;
        let data_end = pos.checked_add(data_len)?;
        if data_end > archive.len() {
            return None;
        }
        let file_bytes = &archive[pos..data_end];
        pos = data_end;
        let file_b3 = hex_lower_32(&blake3_256(file_bytes));
        combined.push_str(path);
        combined.push(':');
        combined.push_str(&data_len.to_string());
        combined.push(':');
        combined.push_str(&file_b3);
        combined.push('\n');
    }
    if pos != archive.len() {
        return None;
    }
    let bytes = combined.as_bytes();
    Some((blake3_256(bytes), sha256(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b3_pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn blake3_matches_all_official_test_vectors() {
        let vectors: [(usize, &str); 11] = [
            (
                0,
                "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
            ),
            (
                1,
                "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213",
            ),
            (
                64,
                "4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98",
            ),
            (
                1024,
                "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
            ),
            (
                1025,
                "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
            ),
            (
                2048,
                "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a",
            ),
            (
                2049,
                "5f4d72f40d7a5f82b15ca2b2e44b1de3c2ef86c426c95c1af0b6879522563030",
            ),
            (
                3072,
                "b98cb0ff3623be03326b373de6b9095218513e64f1ee2edd2525c7ad1e5cffd2",
            ),
            (
                4096,
                "015094013f57a5277b59d8475c0501042c0b642e531b0a1c8f58d2163229e969",
            ),
            (
                65536,
                "68d647e619a930e7b1082f74f334b0c65a315725569bdc123f0ee11881717bfe",
            ),
            (
                102400,
                "bc3e3d41a1146b069abffad3c0d44860cf664390afce4d9661f7902e7943e085",
            ),
        ];
        for (len, expected) in vectors {
            let got = hex_lower_32(&blake3_256(&b3_pattern(len)));
            assert_eq!(got, expected, "BLAKE3 mismatch at len={len}");
        }
    }

    #[test]
    fn sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            hex_lower_32(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_lower_32(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex_lower_32(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn rsartb01_archive_computes_exact_combined_manifest_hashes() {
        let mut archive = Vec::new();
        archive.extend_from_slice(RSARTB01_MAGIC);
        archive.extend_from_slice(&2u32.to_be_bytes());
        for (name, body) in [
            ("hash.js", b"export const a = 1;" as &[u8]),
            ("engine.js", b"export const b = 2;"),
        ] {
            archive.extend_from_slice(&(name.len() as u16).to_be_bytes());
            archive.extend_from_slice(name.as_bytes());
            archive.extend_from_slice(&(body.len() as u32).to_be_bytes());
            archive.extend_from_slice(body);
        }
        let (b3, s2) = rsartb01_manifest_hashes(&archive).expect("valid RSARTB01 archive");
        let expected_str = format!(
            "hash.js:19:{}\nengine.js:19:{}\n",
            hex_lower_32(&blake3_256(b"export const a = 1;")),
            hex_lower_32(&blake3_256(b"export const b = 2;")),
        );
        assert_eq!(b3, blake3_256(expected_str.as_bytes()));
        assert_eq!(s2, sha256(expected_str.as_bytes()));

        // Reject path traversal
        let mut bad = Vec::new();
        bad.extend_from_slice(RSARTB01_MAGIC);
        bad.extend_from_slice(&1u32.to_be_bytes());
        bad.extend_from_slice(&10u16.to_be_bytes());
        bad.extend_from_slice(b"../evil.js");
        bad.extend_from_slice(&1u32.to_be_bytes());
        bad.push(b'x');
        assert!(rsartb01_manifest_hashes(&bad).is_none());
    }
}
