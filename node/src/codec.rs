//! The canonical byte form of everything the node writes: big-endian integers of fixed width and
//! a four-byte count before every variable-length field. A decoder refuses bytes that do not
//! encode back to themselves, so a thing has exactly one byte form and one hash.

/// Appends canonical bytes.
#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    /// One byte.
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    /// A flag, as 0 or 1.
    pub fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    /// Two bytes.
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    /// Four bytes.
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    /// Eight bytes.
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    /// Eight bytes, signed.
    pub fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    /// Sixteen bytes.
    pub fn u128(&mut self, v: u128) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    /// Bytes of a length the reader knows.
    pub fn fixed(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    /// A count, then that many bytes.
    pub fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
    /// A count of things that follow.
    pub fn count(&mut self, n: usize) {
        self.u32(n as u32);
    }
}

/// Reads canonical bytes.
pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// A reader at the start of `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }
    /// The next `n` bytes.
    pub fn fixed(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.data.get(self.at..end)?;
        self.at = end;
        Some(out)
    }
    /// The next `N` bytes as an array.
    pub fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.fixed(N)?.try_into().ok()
    }
    /// The next byte, without taking it.
    pub fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }
    /// One byte.
    pub fn u8(&mut self) -> Option<u8> {
        Some(self.fixed(1)?[0])
    }
    /// A flag: 0 or 1 and nothing else.
    pub fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    /// Two bytes.
    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.arr()?))
    }
    /// Four bytes.
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.arr()?))
    }
    /// Eight bytes.
    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.arr()?))
    }
    /// Eight bytes, signed.
    pub fn i64(&mut self) -> Option<i64> {
        Some(i64::from_be_bytes(self.arr()?))
    }
    /// Sixteen bytes.
    pub fn u128(&mut self) -> Option<u128> {
        Some(u128::from_be_bytes(self.arr()?))
    }
    /// A count, then that many bytes.
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.fixed(n)
    }
    /// A count of things that follow, refused if the bytes left could not hold that many.
    pub fn count(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        (n <= self.data.len() - self.at).then_some(n)
    }
    /// A count of things that follow, each of at least `least` bytes: refused if the bytes left
    /// could not hold that many. A decoder sizes nothing from a count it has not checked so.
    pub fn count_of(&mut self, least: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n <= (self.data.len() - self.at) / least.max(1)).then_some(n)
    }
    /// Text.
    pub fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
    /// Whether every byte was read.
    pub fn done(&self) -> bool {
        self.at == self.data.len()
    }
}
