//! Transactions and blocks, with one byte form each.
//!
//! A transaction is signed by an ed25519 key. An account's key signs kernel transactions, buy-ins
//! and play; an operator's identity key signs what the registry and the key ceremony take. Both
//! are 32 bytes and share one transaction format.
use crate::{
    codec::{Reader, Writer},
    kcodec,
};
use bytes::Bytes;
use commonware_codec::{DecodeExt, Encode};
use commonware_consensus::simplex::scheme::bls12381_threshold::vrf;
use commonware_cryptography::{
    bls12381::primitives::variant::MinSig, ed25519, sha256, Hasher, Sha256, Signer as _,
    Verifier as _,
};
use mine_core::Hash;
use mine_kernel::{AccountId, Change, GameId, HourCheck, Lobby, MinuteShares, TxBody};
use mine_registry::{Motion, OperatorInfo};
use mine_table::{Commit, PlayCall, SeedId};

/// A block's or a transaction's digest.
pub type Digest = sha256::Digest;
/// The consensus scheme: threshold BLS with a seed in every certificate.
pub type Scheme = vrf::Scheme<ed25519::PublicKey, MinSig>;
/// The chain's seed for one consensus view.
pub type Seed = vrf::Seed<MinSig>;
/// An account's or an operator's key.
pub type Key = [u8; 32];

/// The namespace consensus signs under.
pub const CONSENSUS_NAMESPACE: &[u8] = b"DRAUPNIR_CONSENSUS";
/// The namespace a transaction is signed under.
pub const TX_NAMESPACE: &[u8] = b"DRAUPNIR_TX";
/// The namespace of the peer-to-peer network.
pub const P2P_NAMESPACE: &[u8] = b"DRAUPNIR_P2P";
/// The most bytes a block may be.
pub const MAX_BLOCK_BYTES: usize = 1024 * 1024;
/// The most transactions of the chain's own lane (registry, ceremony, delay results) in a block.
pub const CHAIN_LANE: usize = 64;

/// The fewest bytes a transaction is: signer, nonce, a one-byte call and the signature.
pub const MIN_TX_BYTES: usize = 32 + 8 + 1 + 64;
/// The fewest bytes a seed takes in a block: its length and one byte.
pub const MIN_SEED_BYTES: usize = 5;

/// Decode one of the library's types from a slice.
pub fn dec<T: DecodeExt<()>>(data: &[u8]) -> Option<T> {
    T::decode(Bytes::copy_from_slice(data)).ok()
}

/// A key's 32 bytes.
pub fn key_of(public: &ed25519::PublicKey) -> Key {
    public
        .as_ref()
        .try_into()
        .expect("an ed25519 key is 32 bytes")
}

/// What a transaction asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// A transaction of the money kernel, as it is.
    Kernel(TxBody),
    /// A buy-in: the kernel holds it, and the table layer keeps what the seat committed to
    /// (GDD 10.5, step 1). `pinned` is the hash of the rules the seat read; a buy-in that pins
    /// other rules than the chain's is refused (GDD 11A, "Players as the root of trust").
    Enter {
        /// The lobby.
        lobby: Lobby,
        /// The seat's two chains of hashes.
        commit: Commit,
        /// The hash of the rules the seat agreed to.
        pinned: Hash,
        /// The game asked for: a lobby is a (tier, game) pair. None waits for the tier's rotation.
        game: Option<GameId>,
    },
    /// An action or an opening at a table.
    Play(PlayCall),
    /// The answer of the delay for a round that waits for one. Anyone may send it.
    Delay {
        /// The table.
        table: u64,
        /// The round.
        round: u32,
        /// The delay's output.
        value: Hash,
        /// Its proof.
        proof: Vec<u8>,
    },
    /// An operator joins the bench.
    Register(OperatorInfo),
    /// An operator changes what it declared.
    Update {
        /// The hosting network.
        host: u32,
        /// The country.
        country: [u8; 2],
        /// The gateway's address.
        gateway: String,
    },
    /// A seated operator's measurement of another.
    Probe {
        /// The operator measured.
        target: Key,
        /// The share of the day it answered, in basis points.
        up_bps: u16,
        /// The round-trip time to it.
        rtt_ms: u32,
    },
    /// A seated operator's vote.
    Vote(Motion),
    /// A dealer's signed log of a key ceremony (GDD 10.3: "Every key ceremony's record in
    /// finalized blocks").
    DealerLog {
        /// The ceremony's round.
        round: u64,
        /// The library's signed dealer log, encoded.
        log: Vec<u8>,
    },
    /// The handoff into the latest term, with its signatures gathered (GDD 10.4).
    Handoff(Vec<u8>),
    /// A minute of mining closed: the accounts that did its piece of work (GDD 9.1; decision
    /// 68). The kernel divides the minute's pool among them and their shares land, provisional
    /// until the hour's check. Sent by a seated operator from what the mining layer decided.
    Minute(MinuteShares),
    /// An hour's check: the accounts whose check was accepted. The kernel makes the hour final:
    /// what passed is mined by work and what did not is void. Sent as a minute is.
    Check(HourCheck),
    /// A change of one of the parameters a notice can change, announced for an epoch (GDD 10.6).
    /// Sent by a seated operator; the kernel holds it to the notice the parameter needs.
    Notice {
        /// What changes.
        change: Change,
        /// The epoch from which it holds.
        epoch: u64,
    },
}

/// The most accounts one minute's item may name. A minute with more is sent in none: the lane
/// then needs the lot for turns the mining layer describes (`docs/build/MINING.md`, 8.6).
pub const MAX_MINUTE_ACCOUNTS: usize = 20_000;

/// The lane of block space a call belongs to (GDD 10.2; `docs/build/KERNEL.md`, section 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// Transfers, stakes, swaps and the like.
    General,
    /// Buy-ins, leavings and play.
    Play,
    /// The chain's own business: the registry, the ceremony, delay results, notices.
    Chain,
    /// What the mining layer decided: a minute's shares, an hour's check.
    Mining,
}

impl Call {
    /// The lane the call takes space in.
    pub fn lane(&self) -> Lane {
        match self {
            Call::Kernel(TxBody::Enter { .. } | TxBody::Leave { .. }) => Lane::Play,
            Call::Kernel(_) => Lane::General,
            Call::Enter { .. } | Call::Play(_) => Lane::Play,
            Call::Minute(_) | Call::Check(_) => Lane::Mining,
            _ => Lane::Chain,
        }
    }

    /// Whether the transaction's nonce is an account's or an operator's, and so must be the
    /// signer's next. The others are safe to see twice and carry nonce 0.
    pub fn counted(&self) -> bool {
        !matches!(
            self,
            Call::Play(_)
                | Call::Delay { .. }
                | Call::DealerLog { .. }
                | Call::Handoff(_)
                | Call::Minute(_)
                | Call::Check(_)
                | Call::Notice { .. }
        )
    }

    fn write(&self, w: &mut Writer) {
        match self {
            Call::Kernel(body) => {
                w.u8(0);
                kcodec::tx_body(w, body);
            }
            Call::Enter {
                lobby,
                commit,
                pinned,
                game,
            } => {
                w.u8(if game.is_some() { 11 } else { 1 });
                kcodec::lobby(w, lobby);
                w.fixed(&commit.rounds);
                w.fixed(&commit.cards);
                w.fixed(pinned);
                if let Some(game) = game {
                    w.u32(game.0);
                }
            }
            Call::Play(PlayCall::Act { table, seq, action }) => {
                w.u8(2);
                w.u64(*table);
                w.u64(*seq);
                w.bytes(action.as_bytes());
            }
            Call::Play(PlayCall::Open { table, round, link }) => {
                w.u8(3);
                w.u64(*table);
                w.u32(*round);
                w.fixed(link);
            }
            Call::Delay {
                table,
                round,
                value,
                proof,
            } => {
                w.u8(4);
                w.u64(*table);
                w.u32(*round);
                w.fixed(value);
                w.bytes(proof);
            }
            Call::Register(info) => {
                w.u8(5);
                w.fixed(&info.account);
                w.u32(info.host);
                w.fixed(&info.country);
                w.bytes(info.gateway.as_bytes());
            }
            Call::Update {
                host,
                country,
                gateway,
            } => {
                w.u8(6);
                w.u32(*host);
                w.fixed(country);
                w.bytes(gateway.as_bytes());
            }
            Call::Probe {
                target,
                up_bps,
                rtt_ms,
            } => {
                w.u8(7);
                w.fixed(target);
                w.u16(*up_bps);
                w.u32(*rtt_ms);
            }
            Call::Vote(motion) => {
                w.u8(8);
                w.bytes(&motion.encode());
            }
            Call::DealerLog { round, log } => {
                w.u8(9);
                w.u64(*round);
                w.bytes(log);
            }
            Call::Handoff(bytes) => {
                w.u8(10);
                w.bytes(bytes);
            }
            Call::Minute(MinuteShares {
                epoch,
                minute,
                accounts,
            }) => {
                w.u8(12);
                w.u64(*epoch);
                w.u8(*minute);
                w.count(accounts.len());
                for account in accounts {
                    w.fixed(&account.0);
                }
            }
            Call::Check(HourCheck { epoch, passed }) => {
                w.u8(13);
                w.u64(*epoch);
                w.count(passed.len());
                for account in passed {
                    w.fixed(&account.0);
                }
            }
            Call::Notice { change, epoch } => {
                w.u8(14);
                kcodec::write_change(w, change);
                w.u64(*epoch);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Option<Call> {
        Some(match r.u8()? {
            0 => Call::Kernel(kcodec::read_tx_body(r)?),
            tag @ (1 | 11) => Call::Enter {
                lobby: kcodec::read_lobby(r)?,
                commit: Commit {
                    rounds: r.arr()?,
                    cards: r.arr()?,
                },
                pinned: r.arr()?,
                game: if tag == 11 {
                    Some(GameId(r.u32()?))
                } else {
                    None
                },
            },
            2 => Call::Play(PlayCall::Act {
                table: r.u64()?,
                seq: r.u64()?,
                action: r.string()?,
            }),
            3 => Call::Play(PlayCall::Open {
                table: r.u64()?,
                round: r.u32()?,
                link: r.arr()?,
            }),
            4 => Call::Delay {
                table: r.u64()?,
                round: r.u32()?,
                value: r.arr()?,
                proof: r.bytes()?.to_vec(),
            },
            5 => Call::Register(OperatorInfo {
                account: r.arr()?,
                host: r.u32()?,
                country: r.arr()?,
                gateway: r.string()?,
            }),
            6 => Call::Update {
                host: r.u32()?,
                country: r.arr()?,
                gateway: r.string()?,
            },
            7 => Call::Probe {
                target: r.arr()?,
                up_bps: r.u16()?,
                rtt_ms: r.u32()?,
            },
            8 => Call::Vote(Motion::decode(r.bytes()?)?),
            9 => Call::DealerLog {
                round: r.u64()?,
                log: r.bytes()?.to_vec(),
            },
            10 => Call::Handoff(r.bytes()?.to_vec()),
            12 => {
                let (epoch, minute) = (r.u64()?, r.u8()?);
                let mut accounts = Vec::new();
                for _ in 0..r.count_of(32)? {
                    accounts.push(AccountId(r.arr()?));
                }
                Call::Minute(MinuteShares {
                    epoch,
                    minute,
                    accounts,
                })
            }
            13 => {
                let epoch = r.u64()?;
                let mut passed = Vec::new();
                for _ in 0..r.count_of(32)? {
                    passed.push(AccountId(r.arr()?));
                }
                Call::Check(HourCheck { epoch, passed })
            }
            14 => Call::Notice {
                change: kcodec::read_change(r)?,
                epoch: r.u64()?,
            },
            _ => return None,
        })
    }
}

/// A signed transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tx {
    /// The key that signed it.
    pub signer: Key,
    /// The signer's nonce, for a counted call; 0 otherwise.
    pub nonce: u64,
    /// What it asks for.
    pub call: Call,
    /// The ed25519 signature, 64 bytes.
    pub signature: Vec<u8>,
}

impl Tx {
    /// The bytes a signature is over: the chain, the signer, the nonce and the call. Naming the
    /// chain means a transaction cannot be replayed on another one.
    pub fn signed_bytes(chain_id: &Hash, signer: &Key, nonce: u64, call: &Call) -> Vec<u8> {
        let mut w = Writer::default();
        w.fixed(chain_id);
        w.fixed(signer);
        w.u64(nonce);
        call.write(&mut w);
        w.0
    }

    /// Sign a call.
    pub fn sign(chain_id: &Hash, key: &ed25519::PrivateKey, nonce: u64, call: Call) -> Tx {
        let signer = key_of(&key.public_key());
        let signature = key.sign(
            TX_NAMESPACE,
            &Self::signed_bytes(chain_id, &signer, nonce, &call),
        );
        Tx {
            signer,
            nonce,
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// Whether the signature is the signer's, on this chain.
    pub fn verify(&self, chain_id: &Hash) -> bool {
        let Some(key) = dec::<ed25519::PublicKey>(&self.signer) else {
            return false;
        };
        let Some(signature) = dec::<ed25519::Signature>(&self.signature) else {
            return false;
        };
        key.verify(
            TX_NAMESPACE,
            &Self::signed_bytes(chain_id, &self.signer, self.nonce, &self.call),
            &signature,
        )
    }

    /// Append the transaction's bytes.
    pub fn write(&self, w: &mut Writer) {
        w.fixed(&self.signer);
        w.u64(self.nonce);
        self.call.write(w);
        w.fixed(&self.signature);
    }

    /// Read one transaction.
    pub fn read(r: &mut Reader<'_>) -> Option<Tx> {
        let signer = r.arr()?;
        let nonce = r.u64()?;
        let call = Call::read(r)?;
        let signature = r.fixed(64)?.to_vec();
        Some(Tx {
            signer,
            nonce,
            call,
            signature,
        })
    }

    /// The transaction's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        self.write(&mut w);
        w.0
    }

    /// A transaction from its bytes; none for bytes that do not encode back to themselves.
    pub fn decode(data: &[u8]) -> Option<Tx> {
        let mut r = Reader::new(data);
        let tx = Tx::read(&mut r)?;
        (r.done() && tx.encode() == data).then_some(tx)
    }

    /// The transaction's id: the hash of its bytes.
    pub fn id(&self) -> Digest {
        Sha256::hash(&[&self.encode()])
    }
}

/// The view a seed belongs to, as the table layer names it.
pub fn seed_id(seed: &Seed) -> SeedId {
    SeedId {
        term: seed.round.epoch().get(),
        view: seed.round.view().get(),
    }
}

/// A block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The digest of the block before it.
    pub parent: Digest,
    /// Its height: the parent's plus one.
    pub height: u64,
    /// The term it was made in.
    pub term: u64,
    /// The consensus view it was proposed in.
    pub view: u64,
    /// The parent's view if the parent is of the same term; 0 for a term's first block.
    pub parent_view: u64,
    /// The proposer's clock in milliseconds since the Unix epoch.
    pub timestamp: u64,
    /// The proposer.
    pub leader: Key,
    /// The seed of every view from the parent's up to the one before this block's, in order.
    pub seeds: Vec<Seed>,
    /// The state root after this block.
    pub state_root: Hash,
    /// The transactions, in the order they are applied.
    pub txs: Vec<Tx>,
}

impl Block {
    /// The block's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.fixed(self.parent.as_ref());
        w.u64(self.height);
        w.u64(self.term);
        w.u64(self.view);
        w.u64(self.parent_view);
        w.u64(self.timestamp);
        w.fixed(&self.leader);
        w.count(self.seeds.len());
        for seed in &self.seeds {
            w.bytes(&seed.encode());
        }
        w.fixed(&self.state_root);
        w.count(self.txs.len());
        for tx in &self.txs {
            tx.write(&mut w);
        }
        w.0
    }

    /// A block from its bytes; none for bytes that do not encode back to themselves.
    pub fn decode(data: &[u8]) -> Option<Block> {
        if data.len() > MAX_BLOCK_BYTES {
            return None;
        }
        let mut r = Reader::new(data);
        let parent = dec::<Digest>(r.fixed(32)?)?;
        let height = r.u64()?;
        let term = r.u64()?;
        let view = r.u64()?;
        let parent_view = r.u64()?;
        let timestamp = r.u64()?;
        let leader = r.arr()?;
        // Nothing is allocated from a count: each is checked against the bytes that are left,
        // at the least size of what it counts, and the vectors grow as elements decode.
        let n = r.count_of(MIN_SEED_BYTES)?;
        let mut seeds = Vec::new();
        for _ in 0..n {
            seeds.push(dec::<Seed>(r.bytes()?)?);
        }
        let state_root = r.arr()?;
        let n = r.count_of(MIN_TX_BYTES)?;
        let mut txs = Vec::new();
        for _ in 0..n {
            txs.push(Tx::read(&mut r)?);
        }
        let block = Block {
            parent,
            height,
            term,
            view,
            parent_view,
            timestamp,
            leader,
            seeds,
            state_root,
            txs,
        };
        (r.done() && block.encode() == data).then_some(block)
    }

    /// The block's digest: the hash of its bytes.
    pub fn digest(&self) -> Digest {
        Sha256::hash(&[&self.encode()])
    }
}
