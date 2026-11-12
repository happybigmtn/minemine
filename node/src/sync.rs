//! State sync: how a validator that is far behind, or new, gets a recent state from its peers
//! without running the chain from its first block.
//!
//! Every validator keeps the bytes of its newest snapshot (`snapshot.rs`). The messages, on a
//! channel of their own:
//!
//! - `Ask`: what snapshot do you have?
//! - `Have`: one at this height, of this many bytes, with this hash.
//! - `Get`: send me the bytes of the snapshot at this height from this offset.
//! - `Part`: here they are, up to [`PART_BYTES`] of them.
//!
//! A validator asks when no block has become final for it for a few seconds: that is so when
//! it has just started, when it fell behind, and when the chain itself is halted. If a peer
//! has a snapshot more than [`SYNC_GAP`] heights above what the validator has finalized, it
//! fetches that snapshot from that peer, part by part, checks the bytes against the hash the
//! peer named, and then checks the snapshot itself against the genesis
//! ([`crate::snapshot::Snapshot::verify`]). The hash only ties the parts together; nothing is
//! believed because a peer said it. A peer whose snapshot fails is not asked again in this run.
//! Below the gap the validator catches up by fetching blocks, which its peers keep for
//! [`KEPT_BLOCKS`] heights.
use crate::codec::{Reader, Writer};
use mine_core::Hash;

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
/// The most bytes a snapshot may be for a validator to fetch it: a peer that names more is
/// passed over.
pub const MAX_SNAPSHOT_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// A message of state sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wire {
    /// What snapshot do you have?
    Ask,
    /// This one.
    Have {
        /// The height of its block.
        height: u64,
        /// How many bytes it is.
        len: u64,
        /// The hash of those bytes.
        hash: Hash,
    },
    /// Send the snapshot at `height` from `offset`.
    Get {
        /// The height.
        height: u64,
        /// The first byte wanted.
        offset: u64,
    },
    /// Bytes of the snapshot at `height`, from `offset`.
    Part {
        /// The height.
        height: u64,
        /// Where they begin.
        offset: u64,
        /// The bytes.
        bytes: Vec<u8>,
    },
}

impl Wire {
    /// The message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        match self {
            Wire::Ask => w.u8(0),
            Wire::Have { height, len, hash } => {
                w.u8(1);
                w.u64(*height);
                w.u64(*len);
                w.fixed(hash);
            }
            Wire::Get { height, offset } => {
                w.u8(2);
                w.u64(*height);
                w.u64(*offset);
            }
            Wire::Part {
                height,
                offset,
                bytes,
            } => {
                w.u8(3);
                w.u64(*height);
                w.u64(*offset);
                w.bytes(bytes);
            }
        }
        w.0
    }

    /// A message from its bytes.
    pub fn decode(data: &[u8]) -> Option<Wire> {
        let mut r = Reader::new(data);
        let wire = match r.u8()? {
            0 => Wire::Ask,
            1 => Wire::Have {
                height: r.u64()?,
                len: r.u64()?,
                hash: r.arr()?,
            },
            2 => Wire::Get {
                height: r.u64()?,
                offset: r.u64()?,
            },
            3 => Wire::Part {
                height: r.u64()?,
                offset: r.u64()?,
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

/// A snapshot being fetched from one peer.
pub struct Fetch<P> {
    /// The peer.
    pub from: P,
    /// The snapshot's height.
    pub height: u64,
    /// How many bytes it is.
    pub len: u64,
    /// The hash the peer named.
    pub hash: Hash,
    /// The bytes so far.
    pub got: Vec<u8>,
}

impl<P: PartialEq> Fetch<P> {
    /// Take a part. True if it was the next part of this fetch from this peer.
    pub fn take(&mut self, from: &P, height: u64, offset: u64, bytes: &[u8]) -> bool {
        let fits = *from == self.from
            && height == self.height
            && offset == self.got.len() as u64
            && !bytes.is_empty()
            && bytes.len() <= PART_BYTES
            && offset + bytes.len() as u64 <= self.len;
        if fits {
            self.got.extend_from_slice(bytes);
        }
        fits
    }

    /// Whether every byte has arrived.
    pub fn complete(&self) -> bool {
        self.got.len() as u64 == self.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sync_message_has_one_byte_form() {
        for wire in [
            Wire::Ask,
            Wire::Have {
                height: 9,
                len: 70_000,
                hash: [7; 32],
            },
            Wire::Get {
                height: 9,
                offset: 65_536,
            },
            Wire::Part {
                height: 9,
                offset: 0,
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
    fn a_fetch_takes_only_the_next_part_from_the_peer_it_asked() {
        let mut fetch = Fetch {
            from: 1u8,
            height: 9,
            len: 5,
            hash: [0; 32],
            got: Vec::new(),
        };
        assert!(!fetch.take(&2, 9, 0, &[1, 2]), "another peer");
        assert!(!fetch.take(&1, 8, 0, &[1, 2]), "another snapshot");
        assert!(!fetch.take(&1, 9, 2, &[1, 2]), "not the next part");
        assert!(!fetch.take(&1, 9, 0, &[]), "nothing");
        assert!(fetch.take(&1, 9, 0, &[1, 2]));
        assert!(!fetch.take(&1, 9, 0, &[1, 2]), "the same part again");
        assert!(!fetch.take(&1, 9, 2, &[3, 4, 5, 6]), "past the end");
        assert!(!fetch.complete());
        assert!(fetch.take(&1, 9, 2, &[3, 4, 5]));
        assert!(fetch.complete());
        assert_eq!(fetch.got, vec![1, 2, 3, 4, 5]);
    }
}
