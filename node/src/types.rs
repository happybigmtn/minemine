//! Transactions and blocks, with one byte form each.
//!
//! A transaction is signed by an ed25519 key. An account's key signs kernel transactions, buy-ins
//! and play; an operator's identity key signs what the registry and the key ceremony take. Both
//! are 32 bytes and share one transaction format. A transaction may instead carry the proof of
//! one of its account's owners, a plain key's or a passkey's (`wallet.rs`).
use crate::{
    codec::{Reader, Writer},
    kcodec,
    wallet::{self, Proof, WalletRules, OWNER_MARK, OWNER_NAMESPACE, PROOF_KEY, PROOF_PASSKEY},
};
use bytes::Bytes;
use commonware_codec::{DecodeExt, Encode};
use commonware_consensus::simplex::scheme::bls12381_threshold::vrf;
use commonware_cryptography::{
    bls12381::primitives::variant::MinSig, ed25519, sha256, Hasher, Sha256, Signer as _,
    Verifier as _,
};
use draupnir_mining::{entropy::vdf::Elem, minute::Proven};
use mine_core::Hash;
use mine_kernel::{AccountId, Change, GameId, Lobby, Owner, TxBody};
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

/// The base namespace consensus signs under.
///
/// Production certificates bind this prefix to `chain_id` via [`consensus_namespace_for`],
/// preventing cross-fork BLS finality certificate replay if validator keys are ever reused.
pub const CONSENSUS_NAMESPACE: &[u8] = b"DRAUPNIR_CONSENSUS";

/// Compute the chain-bound consensus signing namespace (`DRAUPNIR_CONSENSUS || 0x00 || chain_id`).
#[must_use]
pub fn consensus_namespace_for(chain_id: &Hash) -> Vec<u8> {
    let mut out = Vec::with_capacity(CONSENSUS_NAMESPACE.len() + 1 + 32);
    out.extend_from_slice(CONSENSUS_NAMESPACE);
    out.push(0x00);
    out.extend_from_slice(chain_id);
    out
}

/// The namespace a transaction is signed under.
pub const TX_NAMESPACE: &[u8] = b"DRAUPNIR_TX";
/// The namespace of the peer-to-peer network.
pub const P2P_NAMESPACE: &[u8] = b"DRAUPNIR_P2P";
/// The most bytes a block may be.
pub const MAX_BLOCK_BYTES: usize = 1024 * 1024;
/// Fixed encoded byte overhead of a block with zero seeds and zero transactions:
/// `chain_id` (32) + `fork_epoch` (4) + `parent` (32) + 5 `u64` fields (40) + `leader` (32) +
/// `seeds.len()` (4) + `state_root` (32) + `events_root` (32) + `outbox_root` (32) +
/// `txs.len()` (4).
pub const MIN_BLOCK_HEADER_BYTES: usize = 32 + 4 + 32 + 8 * 5 + 32 + 4 + 32 + 32 + 32 + 4;
/// Default block byte overhead reserved by [`crate::mempool::Mempool::pick`] when the caller does
/// not supply the exact seed list: [`MIN_BLOCK_HEADER_BYTES`] plus one `MinSig` VRF seed
/// (4-byte length prefix + 16-byte `Round` + 48-byte `G1` signature).
pub const DEFAULT_BLOCK_OVERHEAD: usize = MIN_BLOCK_HEADER_BYTES + 4 + 16 + 48;
/// The most transactions of the chain's own lane (registry, ceremony, delay results) in a block.
pub const CHAIN_LANE: usize = 64;

/// The byte that says a transaction was signed by a session key, where a call's tag would be.
/// The key's 32 bytes follow, and then the call. No call has this tag, nor the tag an owner's
/// proof is marked by (`wallet::OWNER_MARK`).
pub const SESSION_MARK: u8 = 0x20;

/// The byte that says a transaction carries the last height it may land at, where a call's tag
/// would be, after a session key or an owner's proof: the height's 8 bytes follow, and then the
/// call. No call has this tag. Mandatory and bounded by [`Call::max_life_blocks`] on all
/// money-moving and ownership-changing calls (`AUD-12`, `OPEN.md` #62, D-505).
pub const UNTIL_MARK: u8 = 0x22;

/// Maximum future block horizon (`until - height`) permitted on market/bet/interactive calls
/// (`AUD-12`). At 200 ms/block, 1,500 blocks ≈ 5 minutes.
pub const MAX_TX_LIFE_BLOCKS: u64 = 1_500;

/// Minimum recommended institutional MPC/HSM transaction horizon (15 minutes at 200 ms/block).
pub const MIN_INSTITUTIONAL_TX_LIFE_BLOCKS: u64 = 4_500;

/// Maximum future block horizon (`until - height`) permitted on institutional/governance calls
/// (`Transfer`, `TransferAsset`, `Custody`, `Admin`): 24 hours at 200 ms/block (D-505).
pub const MAX_INSTITUTIONAL_TX_LIFE_BLOCKS: u64 = 432_000;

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
    /// An account's claim that it did a minute's piece of mining work (GDD 9.1;
    /// `docs/build/MINING-CHAIN.md`). The signer is the account. It is the only thing a
    /// transaction can say about who mined: a minute's list is made by execution from the
    /// claims finalized before the minute's closing block.
    Claim {
        /// The minute, counted from genesis.
        minute: u64,
        /// The hash of the piece's result (`draupnir_mining::minute::commitment`).
        commitment: Hash,
    },
    /// The answer to an account's lot for an hour: the results of the minutes the hour's
    /// beacon picked, each with its proof. Anyone may send it for any account: a result is
    /// bound to the account by the piece's input, and a refused answer changes nothing.
    Answer {
        /// The hour.
        hour: u64,
        /// The account answered for.
        account: Key,
        /// The picked minutes, in the lot's order.
        proven: Vec<Proven>,
    },
    /// A new account's first check (GDD decision 138; `docs/build/MINING-CHAIN.md` 3A): the
    /// result of the first minute the account claimed and the delay's proof of it, which shows
    /// the whole piece was done. Anyone may send it for any account that has never passed a
    /// check; a refused one changes nothing.
    First {
        /// The account.
        account: Key,
        /// The minute, counted from genesis: the first the account claimed.
        minute: u64,
        /// The piece's result.
        output: Box<Elem>,
        /// Its proof.
        proof: Box<Elem>,
    },
    /// An hour's beacon: the result of the delay on the seed the state holds for the hour,
    /// and its proof. Anyone may send it; the first that verifies is the beacon.
    Beacon {
        /// The hour.
        hour: u64,
        /// The delay's result.
        output: Box<Elem>,
        /// Its proof.
        proof: Box<Elem>,
    },
    /// Ask for an owner to be added to the signer's account, with that owner's agreement
    /// (`wallet::Accept`). The node checks the agreement and hands the kernel
    /// `TxBody::AddOwner`; the same body sent bare is refused, as a bare buy-in is.
    AddOwner {
        /// The owner to add.
        owner: Owner,
        /// The last height at which a block may carry this: the agreement names it.
        expires: u64,
        /// Its agreement.
        accept: wallet::Accept,
    },
    /// A casino book (GDD decision 144; `docs/build/HOUSE-API.md`): one player against the house
    /// at the EDGE engine's payouts. The casino layer checks the bets and quotes the book, and the
    /// node hands the kernel `TxBody::HouseBet`, signed as this was; the same body sent bare is
    /// refused, as a bare buy-in is. Counted: it carries the account's nonce.
    HouseBet(mine_house::HouseBet),
    /// A choice in an open casino round (Span's moves, Ridge's roll, take-down, odds and press).
    /// It carries nonce 0; a raise it makes is locked by the kernel. A book that joins a hand is
    /// `HouseBet` with its `hand` (call 23).
    HouseAct(mine_house::HouseAct),
    /// A gift of glow to another account, both present at the same casino game
    /// (`docs/build/HOUSE-API.md`, "The social layer"). It moves no money and carries nonce 0.
    HouseGlow(mine_house::HouseGlow),
    /// A change of one of the parameters a notice can change, announced for an epoch (GDD 10.6).
    /// Historical wire form. Current validators refuse it and take admin votes instead.
    Notice {
        /// What changes.
        change: Change,
        /// The epoch from which it holds.
        epoch: u64,
    },
    /// A direct vote in the public administration queue.
    Admin(crate::admin::Call),
}

/// The lane of block space a call belongs to (GDD 10.2; `docs/build/KERNEL.md`, section 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// Transfers, stakes, swaps and the like.
    General,
    /// Buy-ins, leavings and play.
    Play,
    /// The chain's own business: the registry, the ceremony, delay results, notices.
    Chain,
    /// Claims of a minute's mining work.
    Mining,
    /// Answers to the hour's lot: each is a few proofs to check.
    Answers,
}

impl Call {
    /// The lane the call takes space in.
    pub fn lane(&self) -> Lane {
        match self {
            Call::Kernel(TxBody::Enter { .. } | TxBody::Leave { .. }) => Lane::Play,
            Call::Kernel(_) | Call::AddOwner { .. } => Lane::General,
            Call::Enter { .. }
            | Call::Play(_)
            | Call::HouseBet(_)
            | Call::HouseAct(_)
            | Call::HouseGlow(_) => Lane::Play,
            Call::Claim { .. } => Lane::Mining,
            Call::Answer { .. } | Call::First { .. } => Lane::Answers,
            _ => Lane::Chain,
        }
    }

    /// Maximum future block horizon (`until - height`) allowed for this call (`AUD-12` / D-505).
    /// Interactive bets/markets stay at [`MAX_TX_LIFE_BLOCKS`] (~5 min), while institutional
    /// `Transfer`, `Custody`, and `Admin` calls permit up to [`MAX_INSTITUTIONAL_TX_LIFE_BLOCKS`]
    /// (~24 h) so MPC/HSM signing quorums never expire mid-approval.
    #[must_use]
    pub fn max_life_blocks(&self) -> u64 {
        match self {
            Call::Admin(_) | Call::Kernel(TxBody::Custody(_) | TxBody::Transfer { .. }) => {
                MAX_INSTITUTIONAL_TX_LIFE_BLOCKS
            }
            _ => MAX_TX_LIFE_BLOCKS,
        }
    }

    /// Whether this call moves money or changes account ownership/keys and therefore MUST carry
    /// a bounded [`UNTIL_MARK`] expiry height (`height <= until <= height + self.max_life_blocks()`)
    /// under consensus (`AUD-12`).
    pub fn requires_until(&self) -> bool {
        matches!(
            self,
            Call::Kernel(_)
                | Call::Enter { .. }
                | Call::AddOwner { .. }
                | Call::HouseBet(_)
                | Call::Admin(_)
        )
    }

    /// Whether the transaction's nonce is an account's or an operator's, and so must be the
    /// signer's next. The others are safe to see twice and carry nonce 0.
    pub fn counted(&self) -> bool {
        !matches!(
            self,
            Call::Play(_)
                | Call::HouseAct(_)
                | Call::HouseGlow(_)
                | Call::Delay { .. }
                | Call::DealerLog { .. }
                | Call::Handoff(_)
                | Call::Claim { .. }
                | Call::Answer { .. }
                | Call::First { .. }
                | Call::Beacon { .. }
                | Call::Notice { .. }
                | Call::Admin(_)
        )
    }

    /// The call's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        self.write(&mut w);
        w.0
    }

    /// A call from its bytes; none for bytes that do not encode back to themselves.
    pub fn decode(data: &[u8]) -> Option<Call> {
        let mut r = Reader::new(data);
        let call = Call::read(&mut r)?;
        (r.done() && call.encode() == data).then_some(call)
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
            Call::Claim { minute, commitment } => {
                w.u8(15);
                w.u64(*minute);
                w.fixed(commitment);
            }
            Call::Answer {
                hour,
                account,
                proven,
            } => {
                w.u8(16);
                w.u64(*hour);
                w.fixed(account);
                w.count(proven.len());
                for p in proven {
                    w.u8(p.minute);
                    w.fixed(p.output.as_bytes());
                    w.fixed(p.proof.as_bytes());
                }
            }
            Call::First {
                account,
                minute,
                output,
                proof,
            } => {
                w.u8(19);
                w.fixed(account);
                w.u64(*minute);
                w.fixed(output.as_bytes());
                w.fixed(proof.as_bytes());
            }
            Call::Beacon {
                hour,
                output,
                proof,
            } => {
                w.u8(17);
                w.u64(*hour);
                w.fixed(output.as_bytes());
                w.fixed(proof.as_bytes());
            }
            Call::AddOwner {
                owner,
                expires,
                accept,
            } => {
                w.u8(18);
                kcodec::owner(w, owner);
                w.u64(*expires);
                match accept {
                    wallet::Accept::Key { signature } => w.fixed(signature),
                    wallet::Accept::Passkey {
                        auth_data,
                        client_data,
                        signature,
                    } => {
                        w.bytes(auth_data);
                        w.bytes(client_data);
                        w.fixed(signature);
                    }
                }
            }
            Call::HouseBet(bet) => {
                // A book that joins a hand is call 23, with the hand after the game.
                match bet.hand {
                    None => {
                        w.u8(20);
                        w.u32(bet.game.0);
                    }
                    Some(h) => {
                        w.u8(23);
                        w.u32(bet.game.0);
                        w.u64(h);
                    }
                }
                w.count(bet.bets.len());
                for b in &bet.bets {
                    w.u64(b.kind);
                    w.u128(b.amount);
                }
            }
            Call::HouseAct(act) => {
                w.u8(21);
                w.u64(act.round);
                w.u32(act.step);
                w.u8(act.action);
            }
            Call::HouseGlow(g) => {
                w.u8(22);
                w.fixed(&g.to.0);
                w.u32(g.game.0);
                w.u64(g.seq);
            }
            Call::Notice { change, epoch } => {
                w.u8(14);
                kcodec::write_change(w, change);
                w.u64(*epoch);
            }
            Call::Admin(call) => {
                w.u8(24);
                call.write(w);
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
            tag @ (20 | 23) => {
                let game = GameId(r.u32()?);
                let hand = if tag == 23 { Some(r.u64()?) } else { None };
                let mut bets = Vec::new();
                for _ in 0..r.count_of(24)? {
                    bets.push(mine_house::Bet {
                        kind: r.u64()?,
                        amount: r.u128()?,
                    });
                }
                Call::HouseBet(mine_house::HouseBet { game, bets, hand })
            }
            21 => Call::HouseAct(mine_house::HouseAct {
                round: r.u64()?,
                step: r.u32()?,
                action: r.u8()?,
            }),
            22 => Call::HouseGlow(mine_house::HouseGlow {
                to: mine_kernel::AccountId(r.arr()?),
                game: mine_kernel::GameId(r.u32()?),
                seq: r.u64()?,
            }),
            15 => Call::Claim {
                minute: r.u64()?,
                commitment: r.arr()?,
            },
            16 => {
                let (hour, account) = (r.u64()?, r.arr()?);
                let mut proven = Vec::new();
                for _ in 0..r.count_of(Proven::BYTES)? {
                    proven.push(Proven {
                        minute: r.u8()?,
                        output: elem(r)?,
                        proof: elem(r)?,
                    });
                }
                Call::Answer {
                    hour,
                    account,
                    proven,
                }
            }
            19 => Call::First {
                account: r.arr()?,
                minute: r.u64()?,
                output: Box::new(elem(r)?),
                proof: Box::new(elem(r)?),
            },
            17 => Call::Beacon {
                hour: r.u64()?,
                output: Box::new(elem(r)?),
                proof: Box::new(elem(r)?),
            },
            18 => {
                let owner = kcodec::read_owner(r)?;
                let expires = r.u64()?;
                let accept = match owner {
                    Owner::Key(_) => wallet::Accept::Key {
                        signature: r.fixed(64)?.to_vec(),
                    },
                    Owner::Passkey(_) => {
                        let auth_data = r.bytes()?;
                        let client_data = r.bytes()?;
                        if !(wallet::AUTH_DATA_MIN..=wallet::AUTH_DATA_MAX)
                            .contains(&auth_data.len())
                            || client_data.is_empty()
                            || client_data.len() > wallet::CLIENT_DATA_MAX
                        {
                            return None;
                        }
                        wallet::Accept::Passkey {
                            auth_data: auth_data.to_vec(),
                            client_data: client_data.to_vec(),
                            signature: r.fixed(64)?.to_vec(),
                        }
                    }
                };
                Call::AddOwner {
                    owner,
                    expires,
                    accept,
                }
            }
            14 => Call::Notice {
                change: kcodec::read_change(r)?,
                epoch: r.u64()?,
            },
            24 => Call::Admin(crate::admin::Call::read(r)?),
            _ => return None,
        })
    }
}

/// A group element of the delay function in its one encoding: 256 bytes, refused otherwise.
fn elem(r: &mut Reader<'_>) -> Option<Elem> {
    Elem::from_slice(r.fixed(256)?).ok()
}

/// A signed transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tx {
    /// The account or the operator the transaction acts for. Its own key signed, unless
    /// `session` names another.
    pub signer: Key,
    /// The session key that signed for `signer`, if its own key did not (GDD 11, "Keys";
    /// `docs/build/KEYS.md`). The kernel decides whether that key may.
    pub session: Option<Key>,
    /// The proof of an owner of `signer` that signed, if one did (`docs/build/WALLET.md`). The
    /// kernel decides whether it is an owner. Never beside a session key.
    pub owner: Option<Proof>,
    /// The signer's nonce for a counted call, or the session key's own; 0 otherwise.
    pub nonce: u64,
    /// The last height it may land at, if its signer set one: the chain refuses it in any later
    /// block (`node/expired`), before its nonce or anything else of it counts, so a gateway that
    /// held it cannot land it late. Signed with the rest.
    pub until: Option<u64>,
    /// What it asks for.
    pub call: Call,
    /// The signature, 64 bytes: ed25519, or for a passkey's proof ECDSA over P-256 as `r ‖ s`.
    pub signature: Vec<u8>,
}

impl Tx {
    /// The bytes a signature is over: the chain, the account acted for, the nonce, the session
    /// key if one signs, and the call. Naming the chain means a transaction cannot be replayed
    /// on another one; naming the account means a key that signs for two accounts signs for
    /// each apart; naming the session key means its signature is never an account key's.
    pub fn signed_bytes(
        chain_id: &Hash,
        signer: &Key,
        session: Option<&Key>,
        nonce: u64,
        call: &Call,
    ) -> Vec<u8> {
        Self::signed_bytes_until(chain_id, signer, session, nonce, None, call)
    }

    /// The bytes a signature is over, with the last height the transaction may land at: the same
    /// as [`Tx::signed_bytes`], with [`UNTIL_MARK`] and the height before the call. Without a
    /// height they are exactly [`Tx::signed_bytes`]'s, so every signature made before this
    /// existed still holds.
    pub fn signed_bytes_until(
        chain_id: &Hash,
        signer: &Key,
        session: Option<&Key>,
        nonce: u64,
        until: Option<u64>,
        call: &Call,
    ) -> Vec<u8> {
        let mut w = Writer::default();
        w.fixed(chain_id);
        w.fixed(signer);
        w.u64(nonce);
        if let Some(key) = session {
            w.u8(SESSION_MARK);
            w.fixed(key);
        }
        if let Some(h) = until {
            w.u8(UNTIL_MARK);
            w.u64(h);
        }
        call.write(&mut w);
        w.0
    }

    /// Validate the transaction's `until` expiry against `height` (`AUD-12`).
    ///
    /// Money-moving and ownership calls (`Call::requires_until`) MUST carry `UNTIL_MARK` with
    /// `height <= until <= height + self.call.max_life_blocks()`. Other calls (`Call::Claim`,
    /// `Call::Answer`, `Call::First`, `Call::Beacon`, `Call::Play`, `Call::HouseAct`,
    /// `Call::HouseGlow`, `Call::Delay`, and operator governance) may omit `until`, and expire
    /// if `until` is set and `height > until`.
    pub fn check_until(&self, height: u64) -> Result<(), &'static str> {
        match self.until {
            Some(u) if height > u => Err("node/expired"),
            Some(u)
                if self.call.requires_until()
                    && u > height.saturating_add(self.call.max_life_blocks()) =>
            {
                Err("node/until-too-far")
            }
            None if self.call.requires_until() => Err("node/missing-until"),
            _ => Ok(()),
        }
    }

    /// Whether the transaction may land in a block at `height`.
    pub fn live_at(&self, height: u64) -> bool {
        self.check_until(height).is_ok()
    }

    /// Sign a call with the account's own key, valid until `until` (the last height it may land
    /// at).
    pub fn sign_until(
        chain_id: &Hash,
        key: &ed25519::PrivateKey,
        nonce: u64,
        until: u64,
        call: Call,
    ) -> Tx {
        let signer = key_of(&key.public_key());
        let signature = key.sign(
            TX_NAMESPACE,
            &Self::signed_bytes_until(chain_id, &signer, None, nonce, Some(until), &call),
        );
        Tx {
            signer,
            session: None,
            owner: None,
            nonce,
            until: Some(until),
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// Sign a call for `account` with a session key, valid until `until`. `nonce` is the session
    /// key's.
    pub fn sign_for_until(
        chain_id: &Hash,
        account: Key,
        key: &ed25519::PrivateKey,
        nonce: u64,
        until: u64,
        call: Call,
    ) -> Tx {
        let session = key_of(&key.public_key());
        let signature = key.sign(
            TX_NAMESPACE,
            &Self::signed_bytes_until(
                chain_id,
                &account,
                Some(&session),
                nonce,
                Some(until),
                &call,
            ),
        );
        Tx {
            signer: account,
            session: Some(session),
            owner: None,
            nonce,
            until: Some(until),
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// Sign a call with the account's or the operator's own key.
    pub fn sign(chain_id: &Hash, key: &ed25519::PrivateKey, nonce: u64, call: Call) -> Tx {
        let signer = key_of(&key.public_key());
        let signature = key.sign(
            TX_NAMESPACE,
            &Self::signed_bytes(chain_id, &signer, None, nonce, &call),
        );
        Tx {
            signer,
            session: None,
            owner: None,
            nonce,
            until: None,
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// The bytes an owner's signature is over: the chain, the account, the account's nonce and
    /// the call. They are an ordinary transaction's, signed under another namespace
    /// (`DRAUPNIR_OWNER`), so an owner's signature is never an ordinary transaction's. A plain
    /// key signs them; a passkey signs the WebAuthn challenge that is their hash.
    pub fn owner_bytes(chain_id: &Hash, account: &Key, nonce: u64, call: &Call) -> Vec<u8> {
        Self::signed_bytes(chain_id, account, None, nonce, call)
    }

    /// [`Tx::owner_bytes`] with the last height the transaction may land at.
    pub fn owner_bytes_until(
        chain_id: &Hash,
        account: &Key,
        nonce: u64,
        until: Option<u64>,
        call: &Call,
    ) -> Vec<u8> {
        Self::signed_bytes_until(chain_id, account, None, nonce, until, call)
    }

    /// The WebAuthn challenge a passkey signs to send `call` for `account`.
    pub fn owner_challenge(chain_id: &Hash, account: &Key, nonce: u64, call: &Call) -> [u8; 32] {
        wallet::challenge(&Self::owner_bytes(chain_id, account, nonce, call))
    }

    /// The WebAuthn challenge a passkey signs to send `call` for `account`, valid until `until`.
    pub fn owner_challenge_until(
        chain_id: &Hash,
        account: &Key,
        nonce: u64,
        until: u64,
        call: &Call,
    ) -> [u8; 32] {
        wallet::challenge(&Self::owner_bytes_until(
            chain_id,
            account,
            nonce,
            Some(until),
            call,
        ))
    }

    /// Sign a call for `account` as an owner that is a plain key, valid until `until`.
    pub fn sign_owner_until(
        chain_id: &Hash,
        account: Key,
        key: &ed25519::PrivateKey,
        nonce: u64,
        until: u64,
        call: Call,
    ) -> Tx {
        let signature = key.sign(
            OWNER_NAMESPACE,
            &Self::owner_bytes_until(chain_id, &account, nonce, Some(until), &call),
        );
        Tx {
            signer: account,
            session: None,
            owner: Some(Proof::Key {
                pk: key_of(&key.public_key()),
            }),
            nonce,
            until: Some(until),
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// Sign a call for `account` as an owner that is a plain key. `nonce` is the account's.
    pub fn sign_owner(
        chain_id: &Hash,
        account: Key,
        key: &ed25519::PrivateKey,
        nonce: u64,
        call: Call,
    ) -> Tx {
        let signature = key.sign(
            OWNER_NAMESPACE,
            &Self::owner_bytes(chain_id, &account, nonce, &call),
        );
        Tx {
            signer: account,
            session: None,
            owner: Some(Proof::Key {
                pk: key_of(&key.public_key()),
            }),
            nonce,
            until: None,
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// A call for `account` carrying a passkey's assertion over its challenge, valid until `until`.
    pub fn with_assertion_until(
        account: Key,
        pk: wallet::PasskeyKey,
        nonce: u64,
        until: u64,
        call: Call,
        assertion: wallet::soft::Assertion,
    ) -> Tx {
        Tx {
            signer: account,
            session: None,
            owner: Some(Proof::Passkey {
                pk,
                auth_data: assertion.auth_data,
                client_data: assertion.client_data,
            }),
            nonce,
            until: Some(until),
            call,
            signature: assertion.signature,
        }
    }

    /// A call for `account` carrying a passkey's assertion over its challenge. `nonce` is the
    /// account's. Nothing is checked here.
    pub fn with_assertion(
        account: Key,
        pk: wallet::PasskeyKey,
        nonce: u64,
        call: Call,
        assertion: wallet::soft::Assertion,
    ) -> Tx {
        Tx {
            signer: account,
            session: None,
            owner: Some(Proof::Passkey {
                pk,
                auth_data: assertion.auth_data,
                client_data: assertion.client_data,
            }),
            nonce,
            until: None,
            call,
            signature: assertion.signature,
        }
    }

    /// How many passkeys' signatures checking this transaction takes: its owner's proof, if a
    /// passkey's, and the agreement of an owner it adds, if a passkey's. A block carries at
    /// most `NodeRules::passkeys_per_block` of them, because each costs far more to check than
    /// an ed25519 signature and a proposer can fill a block with ones no validator has seen.
    pub fn passkey_checks(&self) -> usize {
        let proof = matches!(self.owner, Some(Proof::Passkey { .. }));
        let agreed = matches!(
            self.call,
            Call::AddOwner {
                accept: wallet::Accept::Passkey { .. },
                ..
            }
        );
        usize::from(proof) + usize::from(agreed)
    }

    /// Whether this transaction carries a Poker Bayer-Groth ZK shuffle action (`AUD-06`),
    /// counted against [`crate::describe::NodeRules::poker_shuffles_per_block`].
    pub fn is_poker_shuffle(&self) -> bool {
        match &self.call {
            Call::Play(PlayCall::Act { action, .. }) => mine_core::Json::parse(action)
                .ok()
                .and_then(|j| {
                    j.get("kind")
                        .and_then(mine_core::Json::as_str)
                        .map(|k| k == "shuffle")
                })
                .unwrap_or(false),
            _ => false,
        }
    }

    /// The owner whose proof the transaction carries, with the account that owner names by
    /// itself: a plain key's own bytes, a passkey's hash (`wallet::passkey_account`).
    pub fn proved(&self) -> Option<(Owner, AccountId)> {
        Some(match self.owner.as_ref()? {
            Proof::Key { pk } => (Owner::Key(*pk), AccountId(*pk)),
            Proof::Passkey { pk, .. } => {
                (Owner::Passkey(*pk), AccountId(wallet::passkey_account(pk)))
            }
        })
    }

    /// Sign a call for `account` with a session key. `nonce` is the session key's.
    pub fn sign_for(
        chain_id: &Hash,
        account: Key,
        key: &ed25519::PrivateKey,
        nonce: u64,
        call: Call,
    ) -> Tx {
        let session = key_of(&key.public_key());
        let signature = key.sign(
            TX_NAMESPACE,
            &Self::signed_bytes(chain_id, &account, Some(&session), nonce, &call),
        );
        Tx {
            signer: account,
            session: Some(session),
            owner: None,
            nonce,
            until: None,
            call,
            signature: signature.encode().to_vec(),
        }
    }

    /// The key whose signature the transaction carries.
    pub fn signed_by(&self) -> &Key {
        self.session.as_ref().unwrap_or(&self.signer)
    }

    /// Whether the signature is the signing key's, on this chain, or why not. Whether a session
    /// key may sign for the account, and whether an owner is the account's, are not decided
    /// here: the state decides them.
    pub fn check(&self, chain_id: &Hash, rules: &WalletRules) -> Result<(), &'static str> {
        const BAD: &str = "node/bad-signature";
        // An owner being added agreed to it: its own signature, whoever signs the transaction.
        if let Call::AddOwner {
            owner,
            expires,
            accept,
        } = &self.call
        {
            wallet::check_accept(rules, chain_id, &self.signer, *expires, owner, accept)
                .map_err(|_| "wallet/NotAccepted")?;
        }
        match &self.owner {
            Some(proof) => {
                if self.session.is_some() {
                    return Err(BAD);
                }
                let bytes = Self::owner_bytes_until(
                    chain_id,
                    &self.signer,
                    self.nonce,
                    self.until,
                    &self.call,
                );
                match proof {
                    Proof::Key { pk } => wallet::check_key(pk, &bytes, &self.signature),
                    Proof::Passkey {
                        pk,
                        auth_data,
                        client_data,
                    } => wallet::check_assertion(
                        rules,
                        pk,
                        &wallet::challenge(&bytes),
                        auth_data,
                        client_data,
                        &self.signature,
                    ),
                }
                .map_err(wallet::Refused::code)
            }
            None => {
                if self.session == Some(self.signer) {
                    return Err(BAD);
                }
                let key = dec::<ed25519::PublicKey>(self.signed_by()).ok_or(BAD)?;
                let signature = dec::<ed25519::Signature>(&self.signature).ok_or(BAD)?;
                let bytes = Self::signed_bytes_until(
                    chain_id,
                    &self.signer,
                    self.session.as_ref(),
                    self.nonce,
                    self.until,
                    &self.call,
                );
                if key.verify(TX_NAMESPACE, &bytes, &signature) {
                    Ok(())
                } else {
                    Err(BAD)
                }
            }
        }
    }

    /// Whether the signature is the signing key's, on this chain ([`Tx::check`]).
    pub fn verify(&self, chain_id: &Hash, rules: &WalletRules) -> bool {
        self.check(chain_id, rules).is_ok()
    }

    /// Append the transaction's bytes.
    pub fn write(&self, w: &mut Writer) {
        w.fixed(&self.signer);
        w.u64(self.nonce);
        if let Some(key) = &self.session {
            w.u8(SESSION_MARK);
            w.fixed(key);
        }
        match &self.owner {
            None => {}
            Some(Proof::Key { pk }) => {
                w.u8(OWNER_MARK);
                w.u8(PROOF_KEY);
                w.fixed(pk);
            }
            Some(Proof::Passkey {
                pk,
                auth_data,
                client_data,
            }) => {
                w.u8(OWNER_MARK);
                w.u8(PROOF_PASSKEY);
                w.fixed(pk);
                w.bytes(auth_data);
                w.bytes(client_data);
            }
        }
        if let Some(h) = self.until {
            w.u8(UNTIL_MARK);
            w.u64(h);
        }
        self.call.write(w);
        w.fixed(&self.signature);
    }

    /// Read one transaction. A session key that is the account itself is not a form a
    /// transaction has: the account's own key signs without the mark.
    pub fn read(r: &mut Reader<'_>) -> Option<Tx> {
        let signer = r.arr()?;
        let nonce = r.u64()?;
        let session = if r.peek()? == SESSION_MARK {
            r.u8()?;
            let key: Key = r.arr()?;
            if key == signer {
                return None;
            }
            Some(key)
        } else {
            None
        };
        // An owner's proof stands where the session key's mark would: a transaction has one
        // or the other, or neither. Its sizes are held here, so that nothing longer is read.
        let owner = if session.is_none() && r.peek()? == OWNER_MARK {
            r.u8()?;
            Some(match r.u8()? {
                PROOF_KEY => Proof::Key { pk: r.arr()? },
                PROOF_PASSKEY => {
                    let pk = r.arr()?;
                    let auth_data = r.bytes()?;
                    let client_data = r.bytes()?;
                    if !(wallet::AUTH_DATA_MIN..=wallet::AUTH_DATA_MAX).contains(&auth_data.len())
                        || client_data.is_empty()
                        || client_data.len() > wallet::CLIENT_DATA_MAX
                    {
                        return None;
                    }
                    Proof::Passkey {
                        pk,
                        auth_data: auth_data.to_vec(),
                        client_data: client_data.to_vec(),
                    }
                }
                _ => return None,
            })
        } else {
            None
        };
        let until = if r.peek()? == UNTIL_MARK {
            r.u8()?;
            Some(r.u64()?)
        } else {
            None
        };
        let call = Call::read(r)?;
        let signature = r.fixed(64)?.to_vec();
        Some(Tx {
            signer,
            session,
            owner,
            nonce,
            until,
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

/// Compact fixed-size `BlockHeader` v1 (300 bytes, big-endian), certified by Simplex BLS12-381
/// `MinSig` (D-505). Mobile light clients and future EIP-2537 L1 verifiers validate this compact
/// header directly without downloading full transaction bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockHeader {
    /// Chain identifier (domain-separates forks).
    pub chain_id: Hash,
    /// Monotonic fork epoch (0 at mainnet genesis; +1 per balance-preserving regenesis).
    pub fork_epoch: u32,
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
    /// Canonical Keccak-256 Merkle commitment over `Block::txs`.
    pub txs_root: Hash,
    /// Canonical Keccak-256 Merkle commitment over `Block::seeds`.
    pub seeds_root: Hash,
    /// The state root after this block.
    pub state_root: Hash,
    /// Canonical Keccak-256 Merkle root over deterministic block events/effects (`events_root`).
    pub events_root: Hash,
    /// Canonical Keccak-256 Merkle root over L1 bridge outbox withdrawals (`[0; 32]` while gated off).
    pub outbox_root: Hash,
}

/// Exact encoded byte length of [`BlockHeader`] v1 (`300` bytes).
pub const BLOCK_HEADER_V1_BYTES: usize = 300;

impl BlockHeader {
    /// Encode this header in canonical fixed big-endian layout (`300` bytes).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.fixed(&self.chain_id);
        w.u32(self.fork_epoch);
        w.fixed(self.parent.as_ref());
        w.u64(self.height);
        w.u64(self.term);
        w.u64(self.view);
        w.u64(self.parent_view);
        w.u64(self.timestamp);
        w.fixed(&self.leader);
        w.fixed(&self.txs_root);
        w.fixed(&self.seeds_root);
        w.fixed(&self.state_root);
        w.fixed(&self.events_root);
        w.fixed(&self.outbox_root);
        debug_assert_eq!(w.0.len(), BLOCK_HEADER_V1_BYTES);
        w.0
    }

    /// Decode a canonical `300`-byte `BlockHeader` v1.
    #[must_use]
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() != BLOCK_HEADER_V1_BYTES {
            return None;
        }
        let mut r = Reader::new(data);
        let chain_id = r.arr()?;
        let fork_epoch = r.u32()?;
        let parent = dec::<Digest>(r.fixed(32)?)?;
        let height = r.u64()?;
        let term = r.u64()?;
        let view = r.u64()?;
        let parent_view = r.u64()?;
        let timestamp = r.u64()?;
        let leader = r.arr()?;
        let txs_root = r.arr()?;
        let seeds_root = r.arr()?;
        let state_root = r.arr()?;
        let events_root = r.arr()?;
        let outbox_root = r.arr()?;
        r.done().then_some(Self {
            chain_id,
            fork_epoch,
            parent,
            height,
            term,
            view,
            parent_view,
            timestamp,
            leader,
            txs_root,
            seeds_root,
            state_root,
            events_root,
            outbox_root,
        })
    }

    /// The canonical block digest (`SHA-256` of [`Self::encode`]), certified by BLS finality QCs.
    #[must_use]
    pub fn digest(&self) -> Digest {
        Sha256::hash(&[&self.encode()])
    }
}

/// Compute a balanced binary Keccak-256 Merkle root over a sequence of leaf hashes.
#[must_use]
pub fn merkle_root_hashes(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let width = leaves.len().next_power_of_two();
    let mut level = Vec::with_capacity(width);
    level.extend_from_slice(leaves);
    level.resize(width, [0u8; 32]);
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len() / 2);
        for pair in level.chunks_exact(2) {
            let mut buf = [0u8; 65];
            buf[0] = 0x01;
            buf[1..33].copy_from_slice(&pair[0]);
            buf[33..65].copy_from_slice(&pair[1]);
            next.push(mine_core::keccak256(&buf));
        }
        level = next;
    }
    level[0]
}

/// Canonical Keccak-256 root over a block's ordered transactions.
#[must_use]
pub fn compute_txs_root(txs: &[Tx]) -> Hash {
    let leaves: Vec<Hash> = txs
        .iter()
        .map(|tx| mine_core::keccak256(&tx.encode()))
        .collect();
    merkle_root_hashes(&leaves)
}

/// Canonical Keccak-256 root over a block's ordered consensus VRF seeds.
#[must_use]
pub fn compute_seeds_root(seeds: &[Seed]) -> Hash {
    let leaves: Vec<Hash> = seeds
        .iter()
        .map(|s| mine_core::keccak256(s.encode().as_ref()))
        .collect();
    merkle_root_hashes(&leaves)
}

/// A block (header commitments + seeds + transactions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Chain identifier committed in [`BlockHeader`].
    pub chain_id: Hash,
    /// Fork epoch committed in [`BlockHeader`].
    pub fork_epoch: u32,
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
    /// Canonical Merkle root over the deterministic events/effects emitted by this block.
    pub events_root: Hash,
    /// Canonical Merkle root over L1 bridge outbox items (`[0; 32]` while bridge is disabled).
    pub outbox_root: Hash,
    /// The transactions, in the order they are applied.
    pub txs: Vec<Tx>,
}

impl Block {
    /// Derive the compact 300-byte [`BlockHeader`] v1 for this block.
    #[must_use]
    pub fn header(&self) -> BlockHeader {
        BlockHeader {
            chain_id: self.chain_id,
            fork_epoch: self.fork_epoch,
            parent: self.parent,
            height: self.height,
            term: self.term,
            view: self.view,
            parent_view: self.parent_view,
            timestamp: self.timestamp,
            leader: self.leader,
            txs_root: compute_txs_root(&self.txs),
            seeds_root: compute_seeds_root(&self.seeds),
            state_root: self.state_root,
            events_root: self.events_root,
            outbox_root: self.outbox_root,
        }
    }

    /// Exact encoded byte length of a block header carrying `seeds` and zero transactions.
    #[must_use]
    pub fn header_encoded_len(seeds: &[Seed]) -> usize {
        let mut len = MIN_BLOCK_HEADER_BYTES;
        for seed in seeds {
            len = len.saturating_add(4 + seed.encode().len());
        }
        len
    }

    /// The block's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.fixed(&self.chain_id);
        w.u32(self.fork_epoch);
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
        w.fixed(&self.events_root);
        w.fixed(&self.outbox_root);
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
        let chain_id = r.arr()?;
        let fork_epoch = r.u32()?;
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
        let events_root = r.arr()?;
        let outbox_root = r.arr()?;
        let n = r.count_of(MIN_TX_BYTES)?;
        let mut txs = Vec::new();
        for _ in 0..n {
            txs.push(Tx::read(&mut r)?);
        }
        let block = Block {
            chain_id,
            fork_epoch,
            parent,
            height,
            term,
            view,
            parent_view,
            timestamp,
            leader,
            seeds,
            state_root,
            events_root,
            outbox_root,
            txs,
        };
        (r.done() && block.encode() == data).then_some(block)
    }

    /// The block's digest: equal to [`BlockHeader::digest`] so compact header clients and full
    /// validators certify the exact same 32-byte digest.
    pub fn digest(&self) -> Digest {
        self.header().digest()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mine_kernel::{custody, AccountId};

    fn unsigned_tx(call: Call, until: u64) -> Tx {
        Tx {
            signer: [1; 32],
            session: None,
            owner: None,
            nonce: 0,
            until: Some(until),
            call,
            signature: Vec::new(),
        }
    }

    #[test]
    fn institutional_calls_use_the_extended_until_horizon() {
        let height = 100;
        let until = height + MIN_INSTITUTIONAL_TX_LIFE_BLOCKS;
        let custody_call = Call::Kernel(TxBody::Custody(custody::Call::Approve(
            custody::ProposalId {
                account: AccountId([2; 32]),
                slot: custody::Slot::Main,
                nonce: 0,
                digest: [3; 32],
            },
        )));
        assert!(unsigned_tx(custody_call, until).check_until(height).is_ok());

        let house_bet = Call::HouseBet(mine_house::HouseBet {
            game: GameId(1),
            bets: vec![mine_house::Bet { kind: 1, amount: 1 }],
            hand: None,
        });
        assert_eq!(
            unsigned_tx(house_bet, until).check_until(height),
            Err("node/until-too-far")
        );
    }
}
