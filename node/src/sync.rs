//! State sync: how a validator that is far behind, or new, gets a recent state from its peers
//! without running the chain from its first block.
//!
//! Every validator keeps the bytes of its newest snapshot (`snapshot.rs`), cut into parts of
//! [`PART_BYTES`], with the hash of each part. The messages, on a channel of their own:
//!
//! - `Ask`: what snapshot do you have? It carries a number the answer must repeat.
//! - `Have`: one at this height, of this many bytes, whose parts hash to these.
//! - `Get`: send me part `index` of the snapshot at this height.
//! - `Part`: here it is.
//!
//! **Nothing a peer says here is believed.** The only thing that makes a state this
//! validator's is [`crate::snapshot::Snapshot::verify`]: a finality certificate under the key
//! the handoffs lead to from the genesis, and the root that certified block carries. Until a
//! whole snapshot has passed that, every message is treated as hostile, and [`Syncer`] only
//! bounds what a hostile peer can cost:
//!
//! - an offer counts only as the answer to this validator's own outstanding `Ask`, once from
//!   each peer; the offers are gathered for [`OFFER_WAIT`] and the snapshot most peers agree on
//!   (height, length and every part's hash) is the one fetched, the higher if they tie;
//! - an offer longer than the validator's limit (`--max-snapshot-mb`, 64 MiB by default), or
//!   whose list of parts does not fit its length, is passed over;
//! - each part must be the next one, from the peer that was asked, of exactly the size its
//!   place gives it, and must hash to what the offer said, or it is refused on arrival and
//!   that peer is set aside; what arrived is written to a file, not held in memory;
//! - a peer has one deadline for all it was asked for: [`FETCH_GRACE`] and the bytes left at
//!   [`MIN_RATE`]. A part that arrives does not move it. Past it the peer is set aside and the
//!   next peer that made the same offer goes on from the same place;
//! - a snapshot whose parts all arrived and that then fails `verify` sets aside every peer
//!   that offered it.
//!
//! A peer set aside is not asked again in this run. So what a lying peer can cost is bounded:
//! at most the limit in disk, once, and at most its deadline in time, once.
//!
//! A validator asks when no block has become final for it for a few seconds: that is so when
//! it has just started, when it fell behind, and when the chain itself is halted. It syncs
//! only from a snapshot more than [`SYNC_GAP`] heights above what it has finalized; below the
//! gap it catches up by fetching blocks, which its peers keep for [`KEPT_BLOCKS`] heights.
use crate::codec::{Reader, Writer};
use mine_core::{keccak256, Hash};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::PathBuf,
    time::{Duration, SystemTime},
};

/// Heights of blocks kept below the finalized one, to serve a validator that fell behind: ten
/// minutes at 200 ms. It was 16, and on the devnet a validator stopped for a minute never
/// caught up again.
pub const KEPT_BLOCKS: u64 = 3_000;
/// A snapshot is taken at the first block finalized by its own certificate at least this many
/// heights after the last one: about three and a half minutes at 200 ms.
pub const SNAPSHOT_BLOCKS: u64 = 1_024;
/// A validator syncs from a peer's snapshot only if it is more than this many heights above
/// its own finalized height. The three figures fit together: behind by less than
/// `KEPT_BLOCKS`, the blocks can still be fetched; behind by more, the newest snapshot of a
/// peer (at most `SNAPSHOT_BLOCKS` old, and a little) is more than `SYNC_GAP` above.
pub const SYNC_GAP: u64 = KEPT_BLOCKS / 2;
/// The most bytes of a snapshot in one message.
pub const PART_BYTES: usize = 256 * 1024;
/// The most bytes a snapshot may be for a validator to fetch it, unless it is told otherwise:
/// a peer that names more is passed over. A devnet's snapshot is some hundred kilobytes; at a
/// hundred thousand accounts it is about twenty megabytes.
pub const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// How long offers are gathered for after an `Ask`.
pub const OFFER_WAIT: Duration = Duration::from_millis(500);
/// What a peer is given on top of the time its bytes take at [`MIN_RATE`].
pub const FETCH_GRACE: Duration = Duration::from_secs(5);
/// The slowest a peer may send a snapshot, in bytes a second.
pub const MIN_RATE: u64 = 64 * 1024;

/// A message of state sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wire {
    /// What snapshot do you have?
    Ask {
        /// A number the answer repeats.
        nonce: u64,
    },
    /// This one.
    Have {
        /// The number of the `Ask` this answers.
        nonce: u64,
        /// What is offered.
        offer: Offer,
    },
    /// Send part `index` of the snapshot at `height`.
    Get {
        /// The height.
        height: u64,
        /// Which part.
        index: u32,
    },
    /// Part `index` of the snapshot at `height`.
    Part {
        /// The height.
        height: u64,
        /// Which part.
        index: u32,
        /// The bytes.
        bytes: Vec<u8>,
    },
}

/// A snapshot as a peer offers it: enough to check every part as it arrives against the
/// offer. It says nothing about whether the snapshot is true.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Offer {
    /// The height of the snapshot's block.
    pub height: u64,
    /// How many bytes it is.
    pub len: u64,
    /// The hash of each part, in order.
    pub parts: Vec<Hash>,
}

impl Offer {
    /// The offer of a snapshot's bytes.
    pub fn of(height: u64, bytes: &[u8]) -> Offer {
        Offer {
            height,
            len: bytes.len() as u64,
            parts: bytes.chunks(PART_BYTES).map(keccak256).collect(),
        }
    }

    /// How many bytes part `index` is: [`PART_BYTES`] for every part but the last.
    pub fn part_len(&self, index: u32) -> Option<usize> {
        let start = (index as u64).checked_mul(PART_BYTES as u64)?;
        (start < self.len).then(|| (self.len - start).min(PART_BYTES as u64) as usize)
    }

    /// Whether the offer is one a validator would fetch at all: not empty, within `limit`,
    /// and with exactly the parts its length needs.
    pub fn well_formed(&self, limit: u64) -> bool {
        self.len > 0
            && self.len <= limit
            && self.parts.len() as u64 == self.len.div_ceil(PART_BYTES as u64)
    }
}

impl Wire {
    /// The message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        match self {
            Wire::Ask { nonce } => {
                w.u8(0);
                w.u64(*nonce);
            }
            Wire::Have { nonce, offer } => {
                w.u8(1);
                w.u64(*nonce);
                w.u64(offer.height);
                w.u64(offer.len);
                w.count(offer.parts.len());
                for part in &offer.parts {
                    w.fixed(part);
                }
            }
            Wire::Get { height, index } => {
                w.u8(2);
                w.u64(*height);
                w.u32(*index);
            }
            Wire::Part {
                height,
                index,
                bytes,
            } => {
                w.u8(3);
                w.u64(*height);
                w.u32(*index);
                w.bytes(bytes);
            }
        }
        w.0
    }

    /// A message from its bytes.
    pub fn decode(data: &[u8]) -> Option<Wire> {
        let mut r = Reader::new(data);
        let wire = match r.u8()? {
            0 => Wire::Ask { nonce: r.u64()? },
            1 => {
                let (nonce, height, len) = (r.u64()?, r.u64()?, r.u64()?);
                let mut parts = Vec::new();
                for _ in 0..r.count_of(32)? {
                    parts.push(r.arr()?);
                }
                Wire::Have {
                    nonce,
                    offer: Offer { height, len, parts },
                }
            }
            2 => Wire::Get {
                height: r.u64()?,
                index: r.u32()?,
            },
            3 => Wire::Part {
                height: r.u64()?,
                index: r.u32()?,
                bytes: r.bytes()?.to_vec(),
            },
            _ => return None,
        };
        r.done().then_some(wire)
    }
}

/// Whether a validator that has finalized `mine` should sync from a snapshot at `theirs`
/// rather than fetch the blocks between.
pub fn worth_syncing(mine: u64, theirs: u64) -> bool {
    theirs > mine.saturating_add(SYNC_GAP)
}

/// Where the parts of a snapshot being fetched are kept: a file when the validator has a disk,
/// memory (within the limit) when it has none.
enum Parts {
    File(File, PathBuf),
    Memory(Vec<u8>),
}

impl Parts {
    fn new(file: Option<&PathBuf>) -> io::Result<Parts> {
        match file {
            Some(path) => Ok(Parts::File(File::create(path)?, path.clone())),
            None => Ok(Parts::Memory(Vec::new())),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Parts::File(file, _) => file.write_all(bytes),
            Parts::Memory(all) => {
                all.extend_from_slice(bytes);
                Ok(())
            }
        }
    }

    fn take(self) -> io::Result<Vec<u8>> {
        match self {
            Parts::Memory(all) => Ok(all),
            Parts::File(file, path) => {
                // Written out and closed before it is read again.
                sync_and_close(file)?;
                let mut all = Vec::new();
                File::open(&path)?.read_to_end(&mut all)?;
                let _ = fs::remove_file(&path);
                Ok(all)
            }
        }
    }
}

/// Writes a file out and closes it: it is taken by value, so it is dropped here. (On WebAssembly a
/// `File` has no `Drop`, and an explicit `drop` of it is clippy's error.)
fn sync_and_close(file: File) -> io::Result<()> {
    file.sync_all()
}

struct Fetching<P> {
    offer: Offer,
    /// The peers that made this offer and have not been set aside, the one asked first.
    peers: Vec<P>,
    /// Every peer that made it, for when the whole snapshot turns out false.
    offered: Vec<P>,
    /// The next part wanted.
    next: u32,
    parts: Parts,
    /// When the peer being asked must have sent everything it was asked for.
    deadline: SystemTime,
}

enum State<P> {
    Idle,
    Asking {
        nonce: u64,
        since: SystemTime,
        offers: BTreeMap<P, Offer>,
    },
    Fetching(Fetching<P>),
}

/// A message the syncer wants sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Send<P> {
    /// To every peer.
    All(Wire),
    /// To one.
    One(P, Wire),
}

/// A snapshot whose every part arrived and matched the offer. It is still only a peer's word:
/// the caller verifies it, and calls [`Syncer::refused`] with `offered` if it fails.
pub struct Fetched<P> {
    /// The height it was offered at.
    pub height: u64,
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// The peers that offered it.
    pub offered: Vec<P>,
}

/// The fetching side of state sync, with no clock and no network of its own: it is told the
/// time and what arrived, and answers with what to send. The module's header has its rules.
pub struct Syncer<P> {
    state: State<P>,
    set_aside: BTreeSet<P>,
    limit: u64,
    file: Option<PathBuf>,
    asked_at: SystemTime,
    nonce: u64,
}

impl<P: Ord + Clone> Syncer<P> {
    /// A syncer that fetches no snapshot longer than `limit` and keeps what arrives in `file`,
    /// or in memory if there is none.
    pub fn new(limit: u64, file: Option<PathBuf>) -> Syncer<P> {
        Syncer {
            state: State::Idle,
            set_aside: BTreeSet::new(),
            limit,
            file,
            asked_at: SystemTime::UNIX_EPOCH,
            nonce: 0,
        }
    }

    /// Whether a snapshot is being fetched.
    pub fn fetching(&self) -> bool {
        matches!(self.state, State::Fetching(_))
    }

    /// The peers that are not asked again in this run.
    pub fn set_aside(&self) -> &BTreeSet<P> {
        &self.set_aside
    }

    fn deadline(now: SystemTime, bytes_left: u64) -> SystemTime {
        now + FETCH_GRACE + Duration::from_millis(bytes_left.saturating_mul(1_000) / MIN_RATE)
    }

    fn get(fetch: &Fetching<P>) -> Option<Send<P>> {
        let peer = fetch.peers.first()?.clone();
        Some(Send::One(
            peer,
            Wire::Get {
                height: fetch.offer.height,
                index: fetch.next,
            },
        ))
    }

    /// Set the peer being asked aside and go on with the next that made the same offer, from
    /// the same place and with a deadline of its own. With none left the fetch is dropped.
    fn rotate(&mut self, now: SystemTime) -> Vec<Send<P>> {
        let State::Fetching(fetch) = &mut self.state else {
            return Vec::new();
        };
        if !fetch.peers.is_empty() {
            let peer = fetch.peers.remove(0);
            self.set_aside.insert(peer);
        }
        let done = fetch.next as u64 * PART_BYTES as u64;
        fetch.deadline = Self::deadline(now, fetch.offer.len.saturating_sub(done));
        match Self::get(fetch) {
            Some(send) => vec![send],
            None => {
                self.state = State::Idle;
                Vec::new()
            }
        }
    }

    /// Move with the clock. `mine` is the height this validator has finalized, and `idle`
    /// whether no block has become final for it for a while; `ask_every` is how often it asks
    /// while that is so.
    pub fn tick(
        &mut self,
        now: SystemTime,
        mine: u64,
        idle: bool,
        ask_every: Duration,
    ) -> Vec<Send<P>> {
        let since = |at: SystemTime| now.duration_since(at).unwrap_or_default();
        match &mut self.state {
            State::Idle => {
                if !idle || since(self.asked_at) <= ask_every {
                    return Vec::new();
                }
                self.asked_at = now;
                self.nonce += 1;
                self.state = State::Asking {
                    nonce: self.nonce,
                    since: now,
                    offers: BTreeMap::new(),
                };
                vec![Send::All(Wire::Ask { nonce: self.nonce })]
            }
            State::Asking {
                since: asked,
                offers,
                ..
            } => {
                if since(*asked) < OFFER_WAIT {
                    return Vec::new();
                }
                // The snapshot most peers agree on, the higher if they tie.
                let mut groups: BTreeMap<&Offer, Vec<P>> = BTreeMap::new();
                for (peer, offer) in offers.iter() {
                    if worth_syncing(mine, offer.height) {
                        groups.entry(offer).or_default().push(peer.clone());
                    }
                }
                let best = groups
                    .into_iter()
                    .max_by_key(|(offer, peers)| (peers.len(), offer.height))
                    .map(|(offer, peers)| (offer.clone(), peers));
                let Some((offer, peers)) = best else {
                    self.state = State::Idle;
                    return Vec::new();
                };
                let Ok(parts) = Parts::new(self.file.as_ref()) else {
                    self.state = State::Idle;
                    return Vec::new();
                };
                let fetch = Fetching {
                    deadline: Self::deadline(now, offer.len),
                    offered: peers.clone(),
                    peers,
                    offer,
                    next: 0,
                    parts,
                };
                let send = Self::get(&fetch);
                self.state = State::Fetching(fetch);
                send.into_iter().collect()
            }
            State::Fetching(fetch) => {
                if now <= fetch.deadline {
                    return Vec::new();
                }
                self.rotate(now)
            }
        }
    }

    /// A peer's offer. It counts only as the answer to the `Ask` that is outstanding, once
    /// from each peer, from a peer not set aside, and only if it is well formed and within
    /// the limit. Returns whether it was taken.
    pub fn have(&mut self, from: P, nonce: u64, offer: Offer) -> bool {
        let State::Asking {
            nonce: asked,
            offers,
            ..
        } = &mut self.state
        else {
            return false;
        };
        if *asked != nonce
            || self.set_aside.contains(&from)
            || offers.contains_key(&from)
            || !offer.well_formed(self.limit)
        {
            return false;
        }
        offers.insert(from, offer);
        true
    }

    /// A part. It is taken only if it is the part that was asked for, from the peer that was
    /// asked, of the size its place gives it, and hashes to what the offer said. A part from
    /// that peer that is anything else sets the peer aside. A part that is taken does not move
    /// the peer's deadline. When the last part is in, the whole snapshot is returned.
    pub fn part(
        &mut self,
        now: SystemTime,
        from: &P,
        height: u64,
        index: u32,
        bytes: &[u8],
    ) -> (Vec<Send<P>>, Option<Fetched<P>>) {
        let State::Fetching(fetch) = &mut self.state else {
            return (Vec::new(), None);
        };
        if fetch.peers.first() != Some(from) || height != fetch.offer.height {
            return (Vec::new(), None);
        }
        let good = index == fetch.next
            && fetch.offer.part_len(index) == Some(bytes.len())
            && fetch.offer.parts.get(index as usize) == Some(&keccak256(bytes))
            && fetch.parts.push(bytes).is_ok();
        if !good {
            return (self.rotate(now), None);
        }
        fetch.next += 1;
        if (fetch.next as usize) < fetch.offer.parts.len() {
            return (Self::get(fetch).into_iter().collect(), None);
        }
        let State::Fetching(fetch) = std::mem::replace(&mut self.state, State::Idle) else {
            unreachable!("the state was just seen to be a fetch");
        };
        let fetched = fetch.parts.take().ok().map(|bytes| Fetched {
            height: fetch.offer.height,
            bytes,
            offered: fetch.offered,
        });
        (Vec::new(), fetched)
    }

    /// A fetched snapshot did not verify: every peer that offered it is set aside.
    pub fn refused(&mut self, offered: Vec<P>) {
        self.set_aside.extend(offered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: Duration = Duration::from_secs(2);

    fn at(ms: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(1_000_000 + ms)
    }

    /// A snapshot of two full parts and a short one.
    fn snapshot(fill: u8) -> Vec<u8> {
        let mut bytes = vec![fill; 2 * PART_BYTES + 1_000];
        bytes[PART_BYTES] = fill.wrapping_add(1);
        bytes
    }

    fn part(bytes: &[u8], index: u32) -> &[u8] {
        bytes.chunks(PART_BYTES).nth(index as usize).unwrap()
    }

    /// A syncer that has asked, with the number it asked under.
    fn asked() -> (Syncer<u8>, u64) {
        let mut syncer = Syncer::new(MAX_SNAPSHOT_BYTES, None);
        let sent = syncer.tick(at(0), 0, true, EVERY);
        let [Send::All(Wire::Ask { nonce })] = sent.as_slice() else {
            panic!("it asks every peer: {sent:?}");
        };
        (syncer, *nonce)
    }

    fn get(to: u8, height: u64, index: u32) -> Vec<Send<u8>> {
        vec![Send::One(to, Wire::Get { height, index })]
    }

    #[test]
    fn a_sync_message_has_one_byte_form() {
        for wire in [
            Wire::Ask { nonce: 5 },
            Wire::Have {
                nonce: 5,
                offer: Offer {
                    height: 9,
                    len: 70_000,
                    parts: vec![[7; 32]],
                },
            },
            Wire::Get {
                height: 9,
                index: 3,
            },
            Wire::Part {
                height: 9,
                index: 0,
                bytes: vec![1, 2, 3],
            },
        ] {
            let bytes = wire.encode();
            assert_eq!(Wire::decode(&bytes), Some(wire));
            let mut longer = bytes.clone();
            longer.push(0);
            assert_eq!(Wire::decode(&longer), None);
        }
        assert_eq!(Wire::decode(&[9]), None);
        // An offer that names more parts than its bytes hold is no message.
        let mut lie = Wire::Have {
            nonce: 1,
            offer: Offer {
                height: 1,
                len: 1,
                parts: Vec::new(),
            },
        }
        .encode();
        let n = lie.len();
        lie[n - 4..].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(Wire::decode(&lie), None);
    }

    #[test]
    fn a_validator_syncs_only_when_the_blocks_between_may_be_gone() {
        // Behind by less than the peers keep: the newest snapshot is never far enough above.
        assert!(!worth_syncing(10_000, 10_000 + SYNC_GAP));
        assert!(worth_syncing(10_000, 10_001 + SYNC_GAP));
        // Behind by more than the peers keep, the newest snapshot of a peer, which is at most
        // a snapshot's interval below the tip, is far enough above whatever the tip is.
        let (mine, tip) = (5_000u64, 5_000 + KEPT_BLOCKS + 1);
        let oldest_newest_snapshot = tip - SNAPSHOT_BLOCKS - 64;
        assert!(worth_syncing(mine, oldest_newest_snapshot));
        // And when it does not sync, the tip is within what the peers keep.
        let newest_not_worth = mine + SYNC_GAP;
        assert!(newest_not_worth + SNAPSHOT_BLOCKS + 64 < mine + KEPT_BLOCKS);
        // A new validator next to a chain younger than the gap fetches blocks.
        assert!(!worth_syncing(0, SYNC_GAP));
    }

    #[test]
    fn an_offer_nobody_asked_for_starts_nothing() {
        let good = Offer::of(5_000, &snapshot(1));
        // Before any ask, and when not idle, an offer is not taken and nothing is asked for.
        let mut syncer: Syncer<u8> = Syncer::new(MAX_SNAPSHOT_BYTES, None);
        assert!(!syncer.have(1, 0, good.clone()));
        assert!(syncer.tick(at(0), 0, false, EVERY).is_empty());
        assert!(!syncer.have(1, 1, good.clone()));
        assert!(!syncer.fetching());

        // Under another number than the ask's, a second time from one peer, or from a peer
        // set aside: not taken.
        let (mut syncer, nonce) = asked();
        assert!(!syncer.have(1, nonce + 1, good.clone()));
        assert!(syncer.have(1, nonce, good.clone()));
        assert!(!syncer.have(1, nonce, Offer::of(9_000, &snapshot(2))));
        syncer.refused(vec![4]);
        assert!(!syncer.have(4, nonce, good.clone()));
        // Once the fetch has begun, an offer is too late.
        assert_eq!(syncer.tick(at(600), 0, true, EVERY), get(1, 5_000, 0));
        assert!(!syncer.have(2, nonce, good));
    }

    #[test]
    fn an_offer_that_is_too_long_or_does_not_fit_its_length_is_passed_over() {
        let bytes = snapshot(1);
        let good = Offer::of(5_000, &bytes);
        let (mut syncer, nonce) = asked();
        let mut long = good.clone();
        long.len = MAX_SNAPSHOT_BYTES + 1;
        long.parts = vec![[0; 32]; long.len.div_ceil(PART_BYTES as u64) as usize];
        assert!(!syncer.have(1, nonce, long), "longer than the limit");
        let mut short_list = good.clone();
        short_list.parts.pop();
        assert!(
            !syncer.have(1, nonce, short_list),
            "fewer parts than its length"
        );
        let mut long_list = good.clone();
        long_list.parts.push([0; 32]);
        assert!(
            !syncer.have(1, nonce, long_list),
            "more parts than its length"
        );
        let empty = Offer {
            height: 5_000,
            len: 0,
            parts: Vec::new(),
        };
        assert!(!syncer.have(1, nonce, empty));
        // A limit the operator set lower is the limit.
        let mut small: Syncer<u8> = Syncer::new(bytes.len() as u64 - 1, None);
        let sent = small.tick(at(0), 0, true, EVERY);
        let [Send::All(Wire::Ask { nonce: asked })] = sent.as_slice() else {
            panic!()
        };
        assert!(!small.have(1, *asked, good.clone()));
        assert!(syncer.have(1, nonce, good));
    }

    #[test]
    fn the_snapshot_most_peers_offer_is_the_one_fetched_and_only_if_it_is_far_enough_above() {
        let (truth, lie) = (snapshot(1), snapshot(9));
        let (mut syncer, nonce) = asked();
        // One peer offers something else at a greater height; two agree.
        assert!(syncer.have(1, nonce, Offer::of(9_000, &lie)));
        assert!(syncer.have(2, nonce, Offer::of(5_000, &truth)));
        assert!(syncer.have(3, nonce, Offer::of(5_000, &truth)));
        assert!(
            syncer.tick(at(100), 0, true, EVERY).is_empty(),
            "offers are still gathered"
        );
        assert_eq!(syncer.tick(at(500), 0, true, EVERY), get(2, 5_000, 0));

        // Offers that are not far enough above what this validator has are not fetched.
        let (mut syncer, nonce) = asked();
        assert!(syncer.have(1, nonce, Offer::of(5_000, &truth)));
        assert!(syncer
            .tick(at(500), 5_000 - SYNC_GAP, true, EVERY)
            .is_empty());
        assert!(!syncer.fetching());
    }

    #[test]
    fn a_part_is_checked_as_it_arrives_and_a_wrong_one_sets_its_peer_aside() {
        let truth = snapshot(1);
        let offer = Offer::of(5_000, &truth);
        let start = || {
            let (mut syncer, nonce) = asked();
            for peer in [1, 2, 3] {
                assert!(syncer.have(peer, nonce, offer.clone()));
            }
            assert_eq!(syncer.tick(at(500), 0, true, EVERY), get(1, 5_000, 0));
            syncer
        };

        // From a peer that was not asked, or of another snapshot: ignored, and nobody blamed.
        let mut syncer = start();
        assert_eq!(
            syncer.part(at(600), &2, 5_000, 0, part(&truth, 0)).0,
            Vec::new()
        );
        assert_eq!(
            syncer.part(at(600), &1, 4_000, 0, part(&truth, 0)).0,
            Vec::new()
        );
        assert!(syncer.set_aside().is_empty());

        // Each of these from the peer that was asked sets it aside, and the next peer is
        // asked for the same part.
        let mut bent = part(&truth, 0).to_vec();
        bent[7] ^= 1;
        let wrong: [(u32, &[u8]); 4] = [
            (0, &bent),                     // not what the offer's hash names
            (1, part(&truth, 1)),           // not the part asked for
            (0, &part(&truth, 0)[..1_000]), // shorter than a part that is not the last
            (0, &[]),                       // nothing
        ];
        for (index, bytes) in wrong {
            let mut syncer = start();
            let (sent, fetched) = syncer.part(at(600), &1, 5_000, index, bytes);
            assert_eq!(sent, get(2, 5_000, 0));
            assert!(fetched.is_none());
            assert!(syncer.set_aside().contains(&1));
        }

        // The true parts, in order, give the snapshot; what one peer sent before it was set
        // aside is kept, and the next goes on from there.
        let mut syncer = start();
        assert_eq!(
            syncer.part(at(600), &1, 5_000, 0, part(&truth, 0)).0,
            get(1, 5_000, 1)
        );
        assert_eq!(
            syncer.part(at(700), &1, 5_000, 1, &bent).0,
            get(2, 5_000, 1)
        );
        assert_eq!(
            syncer.part(at(800), &2, 5_000, 1, part(&truth, 1)).0,
            get(2, 5_000, 2)
        );
        // The last part must be exactly what is left.
        let mut padded = part(&truth, 2).to_vec();
        padded.push(0);
        assert_eq!(
            syncer.part(at(900), &2, 5_000, 2, &padded).0,
            get(3, 5_000, 2)
        );
        let (sent, fetched) = syncer.part(at(950), &3, 5_000, 2, part(&truth, 2));
        assert!(sent.is_empty());
        let fetched = fetched.expect("every part arrived");
        assert_eq!(fetched.bytes, truth);
        assert_eq!(fetched.offered, vec![1, 2, 3]);
        assert!(!syncer.fetching());

        // If that snapshot then fails to verify, every peer that offered it is set aside.
        syncer.refused(fetched.offered);
        assert_eq!(syncer.set_aside().len(), 3);
    }

    #[test]
    fn a_peer_has_one_deadline_for_the_whole_snapshot_and_parts_do_not_move_it() {
        let truth = snapshot(1);
        let offer = Offer::of(5_000, &truth);
        let (mut syncer, nonce) = asked();
        assert!(syncer.have(1, nonce, offer.clone()));
        assert!(syncer.have(2, nonce, offer.clone()));
        assert_eq!(syncer.tick(at(500), 0, true, EVERY), get(1, 5_000, 0));
        // The grace, and the bytes at the slowest rate allowed.
        let allowed = FETCH_GRACE.as_millis() as u64 + truth.len() as u64 * 1_000 / MIN_RATE;

        // The peer sends a part just before its time is up. It is taken, and the time is
        // still up: a peer cannot buy time with parts.
        let late = 500 + allowed - 1;
        assert!(syncer.tick(at(late), 0, true, EVERY).is_empty());
        assert_eq!(
            syncer.part(at(late), &1, 5_000, 0, part(&truth, 0)).0,
            get(1, 5_000, 1)
        );
        assert_eq!(
            syncer.tick(at(500 + allowed + 1), 0, true, EVERY),
            get(2, 5_000, 1)
        );
        assert!(syncer.set_aside().contains(&1));
        // Its part after that is not taken.
        let (sent, fetched) = syncer.part(at(500 + allowed + 2), &1, 5_000, 1, part(&truth, 1));
        assert!(sent.is_empty() && fetched.is_none());

        // The next peer has a deadline of its own, for what is left. When it too says nothing
        // and nobody else made the offer, the fetch is dropped and the validator asks again.
        let left = (truth.len() - PART_BYTES) as u64;
        let second = 500 + allowed + 1 + FETCH_GRACE.as_millis() as u64 + left * 1_000 / MIN_RATE;
        assert!(syncer.tick(at(second), 0, true, EVERY).is_empty());
        assert!(syncer.tick(at(second + 1), 0, true, EVERY).is_empty());
        assert!(!syncer.fetching());
        assert_eq!(syncer.set_aside().len(), 2);
        let sent = syncer.tick(at(second + 2), 0, true, EVERY);
        assert!(
            matches!(sent.as_slice(), [Send::All(Wire::Ask { .. })]),
            "{sent:?}"
        );
    }

    #[test]
    fn what_arrives_is_kept_in_a_file_when_there_is_a_disk() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/tmp-sync");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sync.part");
        let truth = snapshot(3);
        let mut syncer: Syncer<u8> = Syncer::new(MAX_SNAPSHOT_BYTES, Some(file.clone()));
        let sent = syncer.tick(at(0), 0, true, EVERY);
        let [Send::All(Wire::Ask { nonce })] = sent.as_slice() else {
            panic!()
        };
        assert!(syncer.have(1, *nonce, Offer::of(5_000, &truth)));
        syncer.tick(at(500), 0, true, EVERY);
        syncer.part(at(600), &1, 5_000, 0, part(&truth, 0));
        syncer.part(at(600), &1, 5_000, 1, part(&truth, 1));
        assert_eq!(
            std::fs::metadata(&file).unwrap().len(),
            2 * PART_BYTES as u64
        );
        let (_, fetched) = syncer.part(at(600), &1, 5_000, 2, part(&truth, 2));
        assert_eq!(fetched.unwrap().bytes, truth);
        assert!(
            !file.exists(),
            "the file is gone once the snapshot is read back"
        );
    }
}
