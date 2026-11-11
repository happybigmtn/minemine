//! The hourly claim, the lot, and the check.
//!
//! # The claim
//!
//! Once for each hour it mined in, an account sends 80 bytes:
//!
//! ```text
//! hour (u64 big-endian) | marks (u64 big-endian) | outputs root (32) | entropy (32)
//! ```
//!
//! - **marks**: bit `i` (the least significant is bit 0) is set if the account did the
//!   piece of the hour's minute `i`. Bits 60 to 63 are zero.
//! - **outputs root**: the root of the tree over the hour's sixty leaves
//!   ([`piece::outputs_root`](crate::piece::outputs_root)). It commits the account to
//!   every output before it knows which will be asked for.
//! - **entropy**: 32 bytes the account chose. Together with every other account's they
//!   are what the hour's beacon is made from, so they should come from the device's
//!   random source. Nothing checks that.
//!
//! # The lot
//!
//! When the hour's beacon lands, it picks `checks` of the account's marked minutes, all
//! of them if it marked fewer ([`lot`]). The draw is under the label
//! [`CLAIM_LOT`](draupnir_entropy::beacon::CLAIM_LOT) with the account and the claim's
//! digest as its context, so it cannot be known before the beacon and is different for
//! every claim.
//!
//! # The check
//!
//! For each picked minute, in the lot's order: the output, its proof, and the path from
//! its leaf to the claim's root ([`Check`]). Anyone may send an account's check, since
//! everything in it is bound to that account. A claim whose check has not been accepted
//! when its hour is credited earns nothing for the whole hour.

use draupnir_entropy::beacon::{Draw, CLAIM_LOT};
use draupnir_entropy::hash::{tagged, Hash};
use draupnir_entropy::vdf::Elem;

use crate::params::MINUTES;
use crate::Account;

/// The bits of `marks` that may be set: one for each minute of the hour.
pub const MARKS_MASK: u64 = (1 << MINUTES) - 1;

/// An account's claim for one hour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim {
    /// The hour mined, counted from genesis.
    pub hour: u64,
    /// One bit for each minute of the hour whose piece was done.
    pub marks: u64,
    /// The root of the tree of the hour's outputs.
    pub outputs_root: Hash,
    /// 32 bytes of the account's choosing: its part of the hour's beacon.
    pub entropy: Hash,
}

/// Why bytes are not a claim or a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The bytes end early or run on.
    Length,
    /// An output or a proof is not a group element in its one encoding.
    Element,
    /// A count or a minute is out of range.
    Range,
}

impl core::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            DecodeError::Length => "wrong length",
            DecodeError::Element => "an element is not in its one encoding",
            DecodeError::Range => "a count or a minute is out of range",
        })
    }
}

impl std::error::Error for DecodeError {}

impl Claim {
    /// The size of an encoded claim.
    pub const BYTES: usize = 80;

    /// The claim's 80 bytes.
    pub fn encode(&self) -> [u8; Self::BYTES] {
        let mut out = [0u8; Self::BYTES];
        out[..8].copy_from_slice(&self.hour.to_be_bytes());
        out[8..16].copy_from_slice(&self.marks.to_be_bytes());
        out[16..48].copy_from_slice(&self.outputs_root);
        out[48..].copy_from_slice(&self.entropy);
        out
    }

    /// A claim from its 80 bytes. Any 80 bytes decode; the rules on marks are the state
    /// machine's to refuse, so that a refusal can say why.
    pub fn decode(b: &[u8]) -> Result<Self, DecodeError> {
        let b: &[u8; Self::BYTES] = b.try_into().map_err(|_| DecodeError::Length)?;
        let word = |at: usize| u64::from_be_bytes(b[at..at + 8].try_into().expect("eight bytes"));
        let hash = |at: usize| -> Hash { b[at..at + 32].try_into().expect("thirty-two bytes") };
        Ok(Claim {
            hour: word(0),
            marks: word(8),
            outputs_root: hash(16),
            entropy: hash(48),
        })
    }

    /// The claim's leaf in the hour's tree of claims, which is also what the lot is bound
    /// to: `tagged("draupnir/mine/claim/v1", [account, the 80 bytes])`.
    pub fn digest(&self, account: &Account) -> Hash {
        tagged("draupnir/mine/claim/v1", &[account, &self.encode()])
    }

    /// The marked minutes' places in the hour, ascending.
    pub fn minutes(&self) -> Vec<u8> {
        (0..MINUTES as u8)
            .filter(|i| self.marks >> i & 1 == 1)
            .collect()
    }

    /// How many minutes are marked.
    pub fn count(&self) -> u32 {
        (self.marks & MARKS_MASK).count_ones()
    }
}

/// The minutes of a claim that must be proven, as places in the hour, in the order the
/// check must give them.
///
/// `Draw::new(beacon, CLAIM_LOT, account | claim digest).distinct(marked, checks)` picks
/// positions in the ascending list of marked minutes.
pub fn lot(beacon: &Hash, account: &Account, claim: &Claim, checks: u8) -> Vec<u8> {
    let marked = claim.minutes();
    let mut context = Vec::with_capacity(64);
    context.extend_from_slice(account);
    context.extend_from_slice(&claim.digest(account));
    Draw::new(beacon, CLAIM_LOT, &context)
        .distinct(marked.len() as u64, checks as u64)
        .into_iter()
        .map(|i| marked[i as usize])
        .collect()
}

/// One picked minute, proven.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    /// The minute's place in the hour, 0 to 59.
    pub minute: u8,
    /// The piece's output.
    pub output: Elem,
    /// The proof that the output is the input squared the stated number of times.
    pub proof: Elem,
    /// The path from the minute's leaf to the claim's outputs root: six digests, except
    /// for minutes 56 to 59, whose paths are five long, because sixty is not a power of
    /// two.
    pub path: Vec<Hash>,
}

/// An account's answer to its lot for one hour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// The hour mined.
    pub hour: u64,
    /// The picked minutes, in the lot's order.
    pub openings: Vec<Opening>,
}

/// The longest path the tree of sixty leaves has.
const MAX_PATH: usize = 6;

impl Check {
    /// The check's bytes:
    ///
    /// ```text
    /// hour (u64 big-endian) | count (u8) | count times:
    ///     minute (u8) | output (256) | proof (256) | path length (u8) | path (32 each)
    /// ```
    ///
    /// Three openings with paths of six come to 2,127 bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(9 + self.openings.len() * 706);
        out.extend_from_slice(&self.hour.to_be_bytes());
        out.push(self.openings.len() as u8);
        for o in &self.openings {
            out.push(o.minute);
            out.extend_from_slice(o.output.as_bytes());
            out.extend_from_slice(o.proof.as_bytes());
            out.push(o.path.len() as u8);
            for h in &o.path {
                out.extend_from_slice(h);
            }
        }
        out
    }

    /// A check from its bytes. Refuses anything that does not encode back to itself.
    pub fn decode(b: &[u8]) -> Result<Self, DecodeError> {
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8], DecodeError> {
            let s = b.get(at..at + n).ok_or(DecodeError::Length)?;
            at += n;
            Ok(s)
        };
        let hour = u64::from_be_bytes(take(8)?.try_into().expect("eight bytes"));
        let count = take(1)?[0] as usize;
        if count > MINUTES as usize {
            return Err(DecodeError::Range);
        }
        let mut openings = Vec::with_capacity(count);
        for _ in 0..count {
            let minute = take(1)?[0];
            if minute as u64 >= MINUTES {
                return Err(DecodeError::Range);
            }
            let output = Elem::from_slice(take(256)?).map_err(|_| DecodeError::Element)?;
            let proof = Elem::from_slice(take(256)?).map_err(|_| DecodeError::Element)?;
            let len = take(1)?[0] as usize;
            if len > MAX_PATH {
                return Err(DecodeError::Range);
            }
            let mut path = Vec::with_capacity(len);
            for _ in 0..len {
                path.push(take(32)?.try_into().expect("thirty-two bytes"));
            }
            openings.push(Opening {
                minute,
                output,
                proof,
                path,
            });
        }
        if at != b.len() {
            return Err(DecodeError::Length);
        }
        Ok(Check { hour, openings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::piece;
    use proptest::prelude::*;

    fn claim(marks: u64) -> Claim {
        Claim {
            hour: 7,
            marks,
            outputs_root: [1; 32],
            entropy: [2; 32],
        }
    }

    proptest! {
        #[test]
        fn a_claim_round_trips(hour: u64, marks: u64, root: [u8; 32], entropy: [u8; 32]) {
            let c = Claim { hour, marks, outputs_root: root, entropy };
            prop_assert_eq!(Claim::decode(&c.encode()), Ok(c));
        }

        /// The lot picks marked minutes only, each once, three of them or all there are.
        #[test]
        fn the_lot_picks_marked_minutes(beacon: [u8; 32], account: [u8; 32], marks in 0u64..=MARKS_MASK, checks in 0u8..6) {
            let c = claim(marks);
            let picks = lot(&beacon, &account, &c, checks);
            prop_assert_eq!(picks.len() as u32, c.count().min(checks as u32));
            let set: std::collections::BTreeSet<_> = picks.iter().collect();
            prop_assert_eq!(set.len(), picks.len());
            prop_assert!(picks.iter().all(|&m| marks >> m & 1 == 1));
            prop_assert_eq!(&picks, &lot(&beacon, &account, &c, checks));
        }
    }

    #[test]
    fn a_claim_is_eighty_bytes_and_nothing_else_decodes() {
        assert_eq!(claim(1).encode().len(), 80);
        assert_eq!(Claim::decode(&[0; 79]), Err(DecodeError::Length));
        assert_eq!(Claim::decode(&[0; 81]), Err(DecodeError::Length));
    }

    #[test]
    fn the_lot_changes_with_the_beacon_the_account_and_the_claim() {
        // Over many beacons the same claim is asked for different minutes; and at one
        // beacon, another account or another root is asked differently at least sometimes.
        let c = claim(MARKS_MASK);
        let lots: std::collections::BTreeSet<Vec<u8>> =
            (0..50u8).map(|b| lot(&[b; 32], &[1; 32], &c, 3)).collect();
        assert!(lots.len() > 45);
        let by_account = (0..50u8)
            .filter(|&b| lot(&[b; 32], &[1; 32], &c, 3) != lot(&[b; 32], &[2; 32], &c, 3))
            .count();
        let other = Claim {
            entropy: [3; 32],
            ..c
        };
        let by_claim = (0..50u8)
            .filter(|&b| lot(&[b; 32], &[1; 32], &c, 3) != lot(&[b; 32], &[1; 32], &other, 3))
            .count();
        assert!(by_account > 45 && by_claim > 45);
    }

    /// The lot is uniform over the sets it could pick: with forty-eight true leaves among
    /// sixty claimed, it avoids all twelve false ones 17,296 times in 34,220.
    #[test]
    fn the_lot_passes_a_false_claim_as_often_as_the_odds_say() {
        let c = claim(MARKS_MASK);
        let trials = 20_000u32;
        let mut passed = 0u32;
        for i in 0..trials {
            let beacon = tagged("test/beacon", &[&i.to_be_bytes()]);
            // Minutes 48 to 59 are the false ones.
            passed += lot(&beacon, &[4; 32], &c, 3).iter().all(|&m| m < 48) as u32;
        }
        // 10,109 expected with a standard deviation of 71.
        assert!((9_750..10_470).contains(&passed), "{passed}");
    }

    fn check() -> Check {
        let mut outputs = [None; MINUTES as usize];
        let p = piece::work_with_proof(&[9; 32], 150, 1 << 16);
        outputs[3] = Some(p.y);
        outputs[58] = Some(p.y);
        let leaves = piece::leaves(&outputs);
        let opening = |m: u8| Opening {
            minute: m,
            output: p.y,
            proof: p.proof,
            path: draupnir_entropy::merkle::path(&leaves, m as usize).unwrap(),
        };
        Check {
            hour: 9,
            openings: vec![opening(3), opening(58)],
        }
    }

    #[test]
    fn a_check_round_trips_and_has_the_stated_size() {
        let c = check();
        assert_eq!((c.openings[0].path.len(), c.openings[1].path.len()), (6, 5));
        let bytes = c.encode();
        assert_eq!(
            bytes.len(),
            9 + (1 + 512 + 1 + 6 * 32) + (1 + 512 + 1 + 5 * 32)
        );
        assert_eq!(Check::decode(&bytes), Ok(c.clone()));
        let three = Check {
            hour: 1,
            openings: vec![c.openings[0].clone(); 3],
        };
        assert_eq!(three.encode().len(), 2_127);
    }

    #[test]
    fn a_check_refuses_bytes_that_are_not_one() {
        let bytes = check().encode();
        assert_eq!(
            Check::decode(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Length)
        );
        let mut long = bytes.clone();
        long.push(0);
        assert_eq!(Check::decode(&long), Err(DecodeError::Length));
        assert_eq!(Check::decode(&[]), Err(DecodeError::Length));
        // A count over sixty, a minute over fifty-nine, a path over six.
        let mut b = bytes.clone();
        b[8] = 61;
        assert_eq!(Check::decode(&b), Err(DecodeError::Range));
        let mut b = bytes.clone();
        b[9] = 60;
        assert_eq!(Check::decode(&b), Err(DecodeError::Range));
        let mut b = bytes.clone();
        b[9 + 1 + 512] = 7;
        assert_eq!(Check::decode(&b), Err(DecodeError::Range));
        // An output of zero, and one above half the modulus, are not elements.
        let mut b = bytes.clone();
        b[10..266].fill(0);
        assert_eq!(Check::decode(&b), Err(DecodeError::Element));
        let mut b = bytes;
        b[266..522].fill(0xff);
        assert_eq!(Check::decode(&b), Err(DecodeError::Element));
    }
}
