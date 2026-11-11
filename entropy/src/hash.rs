//! One hash, one framing, for everything in this crate and in `draupnir-mining`.
//!
//! Every digest is SHA-256 over a framed message:
//!
//! ```text
//! u8 length of the tag | the tag, ASCII | for each part: u32 big-endian length | the part
//! ```
//!
//! The tag names what is being hashed and keeps digests made for one purpose from being
//! accepted for another. The length before every part makes the framing injective: two
//! different lists of parts never frame to the same bytes.

use sha2::{Digest, Sha256};

/// A 32-byte digest.
pub type Hash = [u8; 32];

/// The framed SHA-256 of `parts` under `tag`. See the module documentation for the framing.
///
/// # Panics
///
/// If the tag is longer than 255 bytes or a part is longer than `u32::MAX` bytes. Tags are
/// constants of this code and parts are short, so neither can be caused by input.
pub fn tagged(tag: &str, parts: &[&[u8]]) -> Hash {
    let mut h = Sha256::new();
    let tag_len = u8::try_from(tag.len()).expect("a tag is at most 255 bytes");
    h.update([tag_len]);
    h.update(tag.as_bytes());
    for part in parts {
        let len = u32::try_from(part.len()).expect("a part is shorter than 4 GiB");
        h.update(len.to_be_bytes());
        h.update(part);
    }
    h.finalize().into()
}

/// An endless stream of bytes drawn from a seed: block `i` is `tagged(tag, [seed, i as u64])`.
///
/// Used wherever a rule needs several uniform numbers from one digest. Everything it gives
/// is a pure function of the tag and the seed.
#[derive(Clone, Debug)]
pub struct Stream {
    tag: &'static str,
    seed: Hash,
    block: u64,
    buf: Hash,
    used: usize,
}

impl Stream {
    /// A stream for `seed` under `tag`.
    pub fn new(tag: &'static str, seed: &Hash) -> Self {
        Stream {
            tag,
            seed: *seed,
            block: 0,
            buf: [0; 32],
            used: 32,
        }
    }

    fn refill(&mut self) {
        self.buf = tagged(self.tag, &[&self.seed, &self.block.to_be_bytes()]);
        self.block += 1;
        self.used = 0;
    }

    /// The next 8 bytes as a big-endian integer.
    pub fn next_u64(&mut self) -> u64 {
        if self.used + 8 > 32 {
            self.refill();
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[self.used..self.used + 8]);
        self.used += 8;
        u64::from_be_bytes(b)
    }

    /// A uniform integer in `0..n`, with no modulo bias: values from the uneven tail of the
    /// 64-bit range are thrown away and drawn again.
    ///
    /// # Panics
    ///
    /// If `n` is zero.
    pub fn below(&mut self, n: u64) -> u64 {
        assert!(n > 0, "a draw needs at least one outcome");
        // The largest multiple of n that fits in 2^64, less one, is the last accepted value.
        let reject_from = u64::MAX - (u64::MAX % n + 1) % n;
        loop {
            let v = self.next_u64();
            if v <= reject_from {
                return v % n;
            }
        }
    }

    /// The next 16 bytes as a big-endian integer.
    pub fn next_u128(&mut self) -> u128 {
        ((self.next_u64() as u128) << 64) | self.next_u64() as u128
    }

    /// A uniform integer in `0..n` for amounts too large for [`Stream::below`].
    ///
    /// # Panics
    ///
    /// If `n` is zero.
    pub fn below_u128(&mut self, n: u128) -> u128 {
        assert!(n > 0, "a draw needs at least one outcome");
        let reject_from = u128::MAX - (u128::MAX % n + 1) % n;
        loop {
            let v = self.next_u128();
            if v <= reject_from {
                return v % n;
            }
        }
    }

    /// True with probability `num / den`, exactly, for amounts of money.
    ///
    /// # Panics
    ///
    /// If `den` is zero or `num > den`.
    pub fn chance_u128(&mut self, num: u128, den: u128) -> bool {
        assert!(
            den > 0 && num <= den,
            "a chance is a fraction between 0 and 1"
        );
        self.below_u128(den) < num
    }

    /// True with probability `num / den`, exactly.
    ///
    /// # Panics
    ///
    /// If `den` is zero or `num > den`.
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        assert!(
            den > 0 && num <= den,
            "a chance is a fraction between 0 and 1"
        );
        self.below(den) < num
    }
}

/// Lower-case hex, no prefix.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// Bytes from hex of either case, no prefix. `None` if a character is not a hex digit or the
/// length is odd.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let body = s.as_bytes();
    if !body.len().is_multiple_of(2) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_separates_tags_and_part_boundaries() {
        assert_ne!(tagged("a", &[b"bc"]), tagged("ab", &[b"c"]));
        assert_ne!(tagged("t", &[b"ab", b"c"]), tagged("t", &[b"a", b"bc"]));
        assert_ne!(tagged("t", &[b"abc"]), tagged("t", &[b"abc", b""]));
    }

    #[test]
    fn below_is_inside_its_range_and_covers_it() {
        let mut s = Stream::new("test", &[7; 32]);
        let mut seen = [0u32; 7];
        for _ in 0..7000 {
            seen[s.below(7) as usize] += 1;
        }
        // 1,000 expected in each cell; a cell under 850 or over 1,150 is more than five
        // standard deviations out.
        assert!(seen.iter().all(|&c| (850..1150).contains(&c)), "{seen:?}");
    }

    #[test]
    fn below_rejects_the_uneven_tail() {
        // For n = 2^63 + 1 only raw values up to 2^63 are accepted, and those are their
        // own remainders. So the draws are exactly the raw values that are not above
        // 2^63, in order, and about half the raw values are thrown away.
        let n = (1u64 << 63) + 1;
        let mut raw = Stream::new("test", &[1; 32]);
        let mut s = Stream::new("test", &[1; 32]);
        let mut thrown = 0;
        for _ in 0..200 {
            let expected = loop {
                let v = raw.next_u64();
                if v <= 1 << 63 {
                    break v;
                }
                thrown += 1;
            };
            assert_eq!(s.below(n), expected);
        }
        assert!((120..290).contains(&thrown), "{thrown}");
        // The same for amounts of money.
        let n = (1u128 << 127) + 1;
        let mut raw = Stream::new("test", &[2; 32]);
        let mut s = Stream::new("test", &[2; 32]);
        for _ in 0..100 {
            let expected = loop {
                let v = raw.next_u128();
                if v <= 1 << 127 {
                    break v;
                }
            };
            assert_eq!(s.below_u128(n), expected);
        }
    }

    #[test]
    fn chance_extremes() {
        let mut s = Stream::new("test", &[2; 32]);
        assert!((0..100).all(|_| s.chance(5, 5)));
        assert!((0..100).all(|_| !s.chance(0, 5)));
    }

    #[test]
    fn hex_round_trip() {
        let b = [0u8, 1, 0xab, 0xff];
        assert_eq!(hex(&b), "0001abff");
        assert_eq!(unhex("0001ABff").unwrap(), b);
        assert!(unhex("abc").is_none() && unhex("zz").is_none());
    }
}
