//! Transactions and blocks, with one byte encoding each. A block's digest is the hash of its bytes,
//! so every decoder refuses bytes that do not encode back to themselves.
use bytes::Bytes;
use commonware_codec::{DecodeExt, Encode};
use commonware_consensus::{
    simplex::scheme::bls12381_threshold::vrf,
    types::{Epoch, Round, View},
};
use commonware_cryptography::{
    bls12381::primitives::variant::MinSig, ed25519, sha256, Hasher, Sha256, Signer as _,
    Verifier as _,
};

pub type Digest = sha256::Digest;
pub type Scheme = vrf::Scheme<ed25519::PublicKey, MinSig>;
pub type Seed = vrf::Seed<MinSig>;
pub type Address = [u8; 32];

pub const NAMESPACE: &[u8] = b"MINE_CHAIN_LOCAL";
/// The namespace consensus signs under. A timelock to a view is a timelock to that view's seed under it.
pub const CONSENSUS_NAMESPACE: &[u8] = b"MINE_CHAIN_LOCAL_CONSENSUS";
pub const TX_NAMESPACE: &[u8] = b"MINE_CHAIN_LOCAL_TX";
pub const EPOCH: u64 = 0;

/// One MINE in the chain's smallest unit, the same 18 decimals the EVM token has.
pub const MINE: u128 = 1_000_000_000_000_000_000;

pub fn round(view: u64) -> Round {
    Round::new(Epoch::new(EPOCH), View::new(view))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxBody {
    Transfer { to: Address, amount: u128 },
    /// `options` is the game's options as canonical JSON. `sealed` asks for timelocked actions.
    OpenTable { game: String, buy_in: u128, seats: u8, sealed: bool, options: String },
    Join { table: u64, name: String },
    /// `action` is canonical JSON.
    Act { table: u64, action: String },
    /// An action encrypted to the phase's reveal view. `phase` is the phase index it is meant for.
    Sealed { table: u64, phase: u32, ciphertext: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tx {
    pub signer: Address,
    pub nonce: u64,
    pub body: TxBody,
    pub signature: Vec<u8>,
}

pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    pub fn u128(&mut self, v: u128) {
        self.0.extend_from_slice(&v.to_be_bytes());
    }
    pub fn fixed(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    pub fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
}

pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }
    pub fn fixed(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.data.get(self.at..end)?;
        self.at = end;
        Some(out)
    }
    pub fn u8(&mut self) -> Option<u8> {
        Some(self.fixed(1)?[0])
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.fixed(4)?.try_into().ok()?))
    }
    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.fixed(8)?.try_into().ok()?))
    }
    pub fn u128(&mut self) -> Option<u128> {
        Some(u128::from_be_bytes(self.fixed(16)?.try_into().ok()?))
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.fixed(n)
    }
    pub fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
    pub fn address(&mut self) -> Option<Address> {
        self.fixed(32)?.try_into().ok()
    }
    pub fn done(&self) -> bool {
        self.at == self.data.len()
    }
}

impl TxBody {
    fn write(&self, w: &mut Writer) {
        match self {
            TxBody::Transfer { to, amount } => {
                w.u8(0);
                w.fixed(to);
                w.u128(*amount);
            }
            TxBody::OpenTable { game, buy_in, seats, sealed, options } => {
                w.u8(1);
                w.bytes(game.as_bytes());
                w.u128(*buy_in);
                w.u8(*seats);
                w.u8(u8::from(*sealed));
                w.bytes(options.as_bytes());
            }
            TxBody::Join { table, name } => {
                w.u8(2);
                w.u64(*table);
                w.bytes(name.as_bytes());
            }
            TxBody::Act { table, action } => {
                w.u8(3);
                w.u64(*table);
                w.bytes(action.as_bytes());
            }
            TxBody::Sealed { table, phase, ciphertext } => {
                w.u8(4);
                w.u64(*table);
                w.u32(*phase);
                w.bytes(ciphertext);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Option<TxBody> {
        Some(match r.u8()? {
            0 => TxBody::Transfer { to: r.address()?, amount: r.u128()? },
            1 => {
                let game = r.string()?;
                let buy_in = r.u128()?;
                let seats = r.u8()?;
                let sealed = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                TxBody::OpenTable { game, buy_in, seats, sealed, options: r.string()? }
            }
            2 => TxBody::Join { table: r.u64()?, name: r.string()? },
            3 => TxBody::Act { table: r.u64()?, action: r.string()? },
            4 => TxBody::Sealed { table: r.u64()?, phase: r.u32()?, ciphertext: r.bytes()?.to_vec() },
            _ => return None,
        })
    }
}

impl Tx {
    fn signed_bytes(signer: &Address, nonce: u64, body: &TxBody) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.fixed(signer);
        w.u64(nonce);
        body.write(&mut w);
        w.0
    }

    pub fn sign(key: &ed25519::PrivateKey, nonce: u64, body: TxBody) -> Tx {
        let signer: Address = key.public_key().as_ref().try_into().expect("an ed25519 key is 32 bytes");
        let signature = key.sign(TX_NAMESPACE, &Self::signed_bytes(&signer, nonce, &body));
        Tx { signer, nonce, body, signature: signature.encode().to_vec() }
    }

    pub fn verify(&self) -> bool {
        let Some(key) = dec::<ed25519::PublicKey>(&self.signer) else { return false };
        let Some(signature) = dec::<ed25519::Signature>(&self.signature) else { return false };
        key.verify(TX_NAMESPACE, &Self::signed_bytes(&self.signer, self.nonce, &self.body), &signature)
    }

    pub fn write(&self, w: &mut Writer) {
        w.fixed(&self.signer);
        w.u64(self.nonce);
        self.body.write(w);
        w.fixed(&self.signature);
    }

    pub fn read(r: &mut Reader<'_>) -> Option<Tx> {
        let signer = r.address()?;
        let nonce = r.u64()?;
        let body = TxBody::read(r)?;
        let signature = r.fixed(64)?.to_vec();
        Some(Tx { signer, nonce, body, signature })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        self.write(&mut w);
        w.0
    }

    pub fn decode(data: &[u8]) -> Option<Tx> {
        let mut r = Reader::new(data);
        let tx = Tx::read(&mut r)?;
        (r.done() && tx.encode() == data).then_some(tx)
    }

    pub fn id(&self) -> Digest {
        Sha256::hash(&[&self.encode()])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub parent: Digest,
    pub height: u64,
    pub view: u64,
    pub parent_view: u64,
    /// The proposer's clock in ms since the Unix epoch. The table clock is derived from it.
    pub timestamp: u64,
    /// The seed of every view from the parent's up to the one before this block's, in order.
    pub seeds: Vec<Seed>,
    /// The state root after this block.
    pub state_root: [u8; 32],
    pub txs: Vec<Tx>,
}

impl Block {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.fixed(self.parent.as_ref());
        w.u64(self.height);
        w.u64(self.view);
        w.u64(self.parent_view);
        w.u64(self.timestamp);
        w.u32(self.seeds.len() as u32);
        for seed in &self.seeds {
            w.bytes(&seed.encode());
        }
        w.fixed(&self.state_root);
        w.u32(self.txs.len() as u32);
        for tx in &self.txs {
            tx.write(&mut w);
        }
        w.0
    }

    pub fn decode(data: &[u8]) -> Option<Block> {
        let mut r = Reader::new(data);
        let parent = dec::<Digest>(r.fixed(32)?)?;
        let height = r.u64()?;
        let view = r.u64()?;
        let parent_view = r.u64()?;
        let timestamp = r.u64()?;
        let n = r.u32()? as usize;
        let mut seeds = Vec::new();
        for _ in 0..n {
            seeds.push(dec::<Seed>(r.bytes()?)?);
        }
        let state_root = r.fixed(32)?.try_into().ok()?;
        let n = r.u32()? as usize;
        let mut txs = Vec::new();
        for _ in 0..n {
            txs.push(Tx::read(&mut r)?);
        }
        let block = Block { parent, height, view, parent_view, timestamp, seeds, state_root, txs };
        (r.done() && block.encode() == data).then_some(block)
    }

    pub fn digest(&self) -> Digest {
        Sha256::hash(&[&self.encode()])
    }
}

pub fn genesis_digest() -> Digest {
    Sha256::hash(&[b"mine chain local genesis"])
}

pub fn hex(bytes: &[u8]) -> String {
    mine_core::hash::hex(bytes)
}

/// A count as JSON. Every number the chain serves is whole.
pub fn num<T: TryInto<i64>>(v: T) -> mine_core::Json {
    mine_core::Json::Int(v.try_into().ok().expect("the number fits a JSON integer"))
}

/// Decode one of Commonware's types from a slice.
pub fn dec<T: DecodeExt<()>>(data: &[u8]) -> Option<T> {
    T::decode(Bytes::copy_from_slice(data)).ok()
}
