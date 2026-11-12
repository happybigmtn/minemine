//! A miner's reads of the chain, believed only with proof (`docs/build/WEBMINE.md`,
//! `docs/build/ANDROID.md`).
//!
//! A miner acts on three leaves: a minute's opening (the seed and beacon its piece is made from),
//! an hour's leaf (closed, its beacon, done) and the account's claims of an hour (the minutes the
//! chain took, whether the answer passed). A gateway's one-shot `read` gives a leaf with a proof
//! at the gateway's head; [`check`] holds that proof against the root the device's own light
//! client verified at the same height, and refuses a proof from well behind the newest block the
//! device verified ([`STALE_BLOCKS`]): an old proof is true of an old state, and a gateway could
//! pick one from before a leaf existed. Anything but [`Read::Proven`] means "unknown, ask again".
//!
//! [`Finality`] is the rule for when an hour is final: both leaves proven from one state, after
//! the kernel can have taken the hour's check, and seen so again at least [`CONFIRM_BLOCKS`]
//! later. A single read never decides it.
use crate::light::{Light, LightError, Seen};
use mine_core::{parse_hex, Json};
use std::collections::BTreeMap;

pub use mine_node::mining::{claims_key, hour_key, opened_key, Claims, Hour, Opened};

/// A mining read proven more than this many blocks (10 s) behind the newest verified block is stale.
pub const STALE_BLOCKS: u64 = 50;
/// Two reads of one hour further apart than this are not one state: ask again.
pub const SAME_STATE_BLOCKS: u64 = 10;
/// An hour seen final is believed only when seen final again at least this many blocks later.
pub const CONFIRM_BLOCKS: u64 = 5;

/// Whether a read proven at `height` is too old to believe, given the newest verified block.
pub fn stale(top: Option<u64>, height: u64) -> bool {
    top.is_some_and(|top| top.saturating_sub(height) > STALE_BLOCKS)
}

/// What a gateway's read gave, once held against the light client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// The leaf, or none, proven under the root verified at `height`, and fresh.
    Proven {
        /// The leaf's bytes; none when the proof shows there is no such leaf.
        leaf: Option<Vec<u8>>,
        /// The height of the verified block whose root it is proven under.
        height: u64,
    },
    /// The device has not verified the read's height yet: ask again after the next block.
    Later,
    /// Proven, but at `height`, more than [`STALE_BLOCKS`] behind the newest verified `top`.
    Stale {
        /// The read's height.
        height: u64,
        /// The newest height the device verified.
        top: u64,
    },
    /// The proof does not hold, or is of a height the device no longer keeps or never verified.
    Bad(String),
}

impl Read {
    /// The leaf and its height, only when proven and fresh.
    pub fn proven(self) -> Option<(Option<Vec<u8>>, u64)> {
        match self {
            Read::Proven { leaf, height } => Some((leaf, height)),
            _ => None,
        }
    }
}

/// Hold a gateway's read (`leaf` under `key` at `height`, with `proof`) against the root the
/// light client verified at that height.
pub fn check(light: &Light, height: u64, key: &[u8], leaf: Option<&[u8]>, proof: &[u8]) -> Read {
    match light.read(height, key, leaf, proof) {
        Ok(()) => match light.height() {
            Some(top) if stale(Some(top), height) => Read::Stale { height, top },
            _ => Read::Proven {
                leaf: leaf.map(<[u8]>::to_vec),
                height,
            },
        },
        Err(LightError::NoRootAt(h)) if light.height().is_none_or(|top| h > top) => Read::Later,
        Err(LightError::NoRootAt(h)) => Read::Bad(format!("no verified root at {h}")),
        Err(e) => Read::Bad(format!("{e:?}")),
    }
}

/// A gateway's answer to `{"t":"read","key":…}`, taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// The height the gateway says it read at.
    pub height: u64,
    /// The leaf, if the gateway gave one.
    pub leaf: Option<Vec<u8>>,
    /// The proof's bytes; empty if the gateway gave none.
    pub proof: Vec<u8>,
}

impl Reply {
    /// The read of `key` in `reply`; an error if it is not a read of that key with a height.
    pub fn parse(reply: &Json, key: &[u8]) -> Result<Reply, String> {
        if reply.get("t").and_then(Json::as_str) != Some("read") {
            return Err(format!(
                "not a read: {}",
                reply
                    .get("code")
                    .or(reply.get("t"))
                    .and_then(Json::as_str)
                    .unwrap_or("?")
            ));
        }
        if reply
            .get("key")
            .and_then(Json::as_str)
            .and_then(parse_hex)
            .as_deref()
            != Some(key)
        {
            return Err("the answer is for another leaf".into());
        }
        let height = reply
            .get("height")
            .and_then(Json::as_int)
            .filter(|h| *h >= 0)
            .ok_or("the answer has no height")? as u64;
        let leaf = match reply.get("leaf") {
            None | Some(Json::Null) => None,
            Some(l) => Some(
                l.as_str()
                    .and_then(parse_hex)
                    .ok_or("the leaf is not hex")?,
            ),
        };
        let proof = match reply.get("proof") {
            None | Some(Json::Null) => Vec::new(),
            Some(p) => p
                .as_str()
                .and_then(parse_hex)
                .ok_or("the proof is not hex")?,
        };
        Ok(Reply {
            height,
            leaf,
            proof,
        })
    }

    /// This reply held against the light client.
    pub fn check(&self, light: &Light, key: &[u8]) -> Read {
        check(light, self.height, key, self.leaf.as_deref(), &self.proof)
    }
}

/// Take a block message as a gateway streams it (`{"t":"block", "block", "certificate"?,
/// "handoff"?}`, subscribed with `full`): the handoff first, if any, then the block with its
/// certificate. A handoff that does not follow is not the block's fault: the block's own
/// certificate decides whether the client holds the key for it.
pub fn follow(light: &mut Light, message: &Json) -> Result<Seen, LightError> {
    if let Some(handoff) = message
        .get("handoff")
        .and_then(Json::as_str)
        .and_then(parse_hex)
    {
        let _ = light.handoff(&handoff);
    }
    let block = message
        .get("block")
        .and_then(Json::as_str)
        .and_then(parse_hex)
        .ok_or(LightError::NotABlock)?;
    let certificate = message
        .get("certificate")
        .and_then(Json::as_str)
        .and_then(parse_hex);
    light.block(&block, certificate.as_deref())
}

/// Take a gateway's answer to `{"t":"handoffs","from":1}`: every handoff it lists, in order.
/// Returns the term the client then holds.
pub fn handoffs(light: &mut Light, reply: &Json) -> Result<u64, LightError> {
    for h in reply.get("list").and_then(Json::as_arr).unwrap_or(&[]) {
        let bytes = h
            .as_str()
            .and_then(parse_hex)
            .ok_or(LightError::NotAHandoff)?;
        light.handoff(&bytes)?;
    }
    Ok(light.term())
}

/// A leaf proven fresh, with the height it was proven at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct At<T> {
    /// The leaf, decoded; none when the proof shows there is none.
    pub leaf: Option<T>,
    /// The height it was proven at.
    pub height: u64,
}

/// A proven read decoded as an hour's leaf; none if the bytes are not one.
pub fn hour_at(leaf: Option<Vec<u8>>, height: u64) -> Option<At<Hour>> {
    Some(At {
        leaf: match leaf {
            Some(b) => Some(Hour::decode(&b)?),
            None => None,
        },
        height,
    })
}

/// A proven read decoded as an account's claims; none if the bytes are not one.
pub fn claims_at(leaf: Option<Vec<u8>>, height: u64) -> Option<At<Claims>> {
    Some(At {
        leaf: match leaf {
            Some(b) => Some(Claims::decode(&b)?),
            None => None,
        },
        height,
    })
}

/// What a miner may conclude about one of its past hours from one look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HourView {
    /// Nothing: a read failed, was stale, or the two were not of one state. Ask again.
    Unknown(String),
    /// The hour is not final: its leaf is there and not done. `claims` is the proven claims leaf.
    Open {
        /// The hour's leaf.
        hour: Hour,
        /// The account's claims of the hour, if it has any.
        claims: Option<Claims>,
    },
    /// The hour's leaf is gone or done, but it is not yet believed final: too early by the
    /// clock, or not yet seen so twice far enough apart. Look again.
    Settling {
        /// The account's claims of the hour, if it has any.
        claims: Option<Claims>,
    },
    /// Final: the hour's check is in the kernel. `passed` is whether this account's passed.
    Final {
        /// The account passed the hour's check.
        passed: bool,
        /// The account's claims of the hour, if any were still there.
        claims: Option<Claims>,
    },
}

/// The rule for when an hour is final, with what it has seen so far. The same rule as the
/// browser miner's (`client/src/webminer/loop.ts`, `review`).
#[derive(Clone, Debug, Default)]
pub struct Finality {
    /// Hours seen final once: the height and the outcome, waiting to be seen so again.
    seen: BTreeMap<u64, (u64, bool)>,
}

impl Finality {
    /// One look at `hour_number`: its hour leaf and the account's claims leaf, each proven
    /// fresh, or none where the read failed; the time; when the kernel can have taken the hour's
    /// check (`genesis + (hour + creditAfter) * hourMs`); and whether the miner already saw it
    /// pass.
    pub fn look(
        &mut self,
        hour_number: u64,
        hour: Option<At<Hour>>,
        claims: Option<At<Claims>>,
        now_ms: u64,
        final_from_ms: u64,
        seen_passed: bool,
    ) -> HourView {
        let (Some(hour), Some(claims)) = (hour, claims) else {
            return HourView::Unknown("a leaf could not be read with a fresh proof".into());
        };
        if hour.height.abs_diff(claims.height) > SAME_STATE_BLOCKS {
            return HourView::Unknown(format!(
                "the hour was read at {} and the claims at {}: not one state",
                hour.height, claims.height
            ));
        }
        let at = hour.height.min(claims.height);
        let claims = claims.leaf;
        match hour.leaf {
            Some(h) if !h.done => {
                self.seen.remove(&hour_number);
                HourView::Open { hour: h, claims }
            }
            _ => {
                // No hour leaf, or a done one, is a final hour only once the kernel can have
                // taken its check, and only when seen so again at a later height.
                if now_ms < final_from_ms {
                    return HourView::Settling { claims };
                }
                let passed = claims.as_ref().is_some_and(|c| c.passed) || seen_passed;
                match self.seen.get(&hour_number) {
                    Some(&(height, p)) if p == passed && at >= height + CONFIRM_BLOCKS => {
                        self.seen.remove(&hour_number);
                        HourView::Final { passed, claims }
                    }
                    Some(&(_, p)) if p == passed => HourView::Settling { claims },
                    _ => {
                        self.seen.insert(hour_number, (at, passed));
                        HourView::Settling { claims }
                    }
                }
            }
        }
    }

    /// Forget an hour (it was decided, or is too old to matter).
    pub fn forget(&mut self, hour_number: u64) {
        self.seen.remove(&hour_number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An hour's leaf, not closed, no beacon, no accounts, no minutes: `Hour::encode`'s bytes.
    fn hour(done: bool) -> Hour {
        let mut bytes = vec![0, 0, done as u8];
        bytes.extend_from_slice(&[0; 8]);
        Hour::decode(&bytes).unwrap()
    }

    fn claims(passed: bool) -> Claims {
        Claims {
            marks: 0b101,
            commitments: vec![[1; 32], [2; 32]],
            passed,
        }
    }

    fn at<T>(leaf: Option<T>, height: u64) -> Option<At<T>> {
        Some(At { leaf, height })
    }

    #[test]
    fn a_read_more_than_fifty_blocks_behind_is_stale() {
        assert!(!stale(Some(1000), 1000));
        assert!(!stale(Some(1000), 1000 - STALE_BLOCKS));
        assert!(stale(Some(1000), 1000 - STALE_BLOCKS - 1));
        assert!(!stale(None, 5));
    }

    #[test]
    fn an_hour_is_final_only_under_the_three_conditions() {
        let mut f = Finality::default();
        let (now, from) = (10_000, 9_000);
        // A failed read on either side decides nothing.
        assert!(matches!(
            f.look(4, None, at(Some(claims(true)), 100), now, from, false),
            HourView::Unknown(_)
        ));
        assert!(matches!(
            f.look(4, at(None, 100), None, now, from, false),
            HourView::Unknown(_)
        ));
        // Two reads more than ten blocks apart are not one state.
        assert!(matches!(
            f.look(
                4,
                at(None, 100),
                at(Some(claims(true)), 111),
                now,
                from,
                false
            ),
            HourView::Unknown(_)
        ));
        // Gone before the kernel can have taken its check: not final, however often it is seen.
        for h in [100, 110, 200] {
            assert!(matches!(
                f.look(
                    4,
                    at(None, h),
                    at(Some(claims(true)), h),
                    from - 1,
                    from,
                    false
                ),
                HourView::Settling { .. }
            ));
        }
        // After that time, the first sighting is only a sighting.
        assert!(matches!(
            f.look(
                4,
                at(None, 300),
                at(Some(claims(true)), 301),
                now,
                from,
                false
            ),
            HourView::Settling { .. }
        ));
        // Seen so again fewer than five blocks later: still not.
        assert!(matches!(
            f.look(
                4,
                at(None, 304),
                at(Some(claims(true)), 304),
                now,
                from,
                false
            ),
            HourView::Settling { .. }
        ));
        // Five blocks or more after the first, the same: final, passed.
        assert_eq!(
            f.look(
                4,
                at(None, 305),
                at(Some(claims(true)), 306),
                now,
                from,
                false
            ),
            HourView::Final {
                passed: true,
                claims: Some(claims(true))
            }
        );
    }

    #[test]
    fn a_second_look_that_disagrees_starts_again() {
        let mut f = Finality::default();
        let (now, from) = (10_000, 9_000);
        // Seen final and not passed, then seen final and passed: the count starts again.
        let _ = f.look(7, at(None, 100), at(None, 100), now, from, false);
        assert!(matches!(
            f.look(
                7,
                at(None, 110),
                at(Some(claims(true)), 110),
                now,
                from,
                false
            ),
            HourView::Settling { .. }
        ));
        assert!(matches!(
            f.look(
                7,
                at(None, 114),
                at(Some(claims(true)), 114),
                now,
                from,
                false
            ),
            HourView::Settling { .. }
        ));
        // The hour's leaf seen open again in between resets it entirely.
        assert!(matches!(
            f.look(
                7,
                at(Some(hour(false)), 115),
                at(Some(claims(false)), 115),
                now,
                from,
                false
            ),
            HourView::Open { .. }
        ));
        assert!(matches!(
            f.look(
                7,
                at(Some(hour(true)), 120),
                at(Some(claims(true)), 120),
                now,
                from,
                false
            ),
            HourView::Settling { .. }
        ));
        assert!(matches!(
            f.look(
                7,
                at(Some(hour(true)), 125),
                at(Some(claims(true)), 125),
                now,
                from,
                false
            ),
            HourView::Final { passed: true, .. }
        ));
    }

    #[test]
    fn a_reply_is_taken_apart_only_for_its_own_key() {
        let reply = |key: &str| {
            Json::parse(&format!(
                "{{\"t\":\"read\",\"key\":\"{key}\",\"height\":9,\"leaf\":null,\"proof\":\"0x00\"}}"
            ))
            .unwrap()
        };
        let r = Reply::parse(&reply("0x4d6f"), b"Mo").unwrap();
        assert_eq!((r.height, r.leaf, r.proof), (9, None, vec![0]));
        assert!(Reply::parse(&reply("0x4d70"), b"Mo").is_err());
        let refused = Json::parse("{\"t\":\"refused\",\"code\":\"gateway/quota\"}").unwrap();
        assert!(Reply::parse(&refused, b"Mo")
            .unwrap_err()
            .contains("gateway/quota"));
    }
}
