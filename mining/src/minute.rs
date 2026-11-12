//! Mining by the minute, as the chain carries it (`docs/build/MINING-CHAIN.md`).
//!
//! [`crate::claim`] is one claim an hour with a tree of the hour's outputs. On the chain an
//! account claims each minute as it finishes the minute's piece, with a commitment to the
//! piece's output, so that a minute's list of accounts is known seconds after the minute and
//! not an hour after it (GDD 9.1, decisions 68 and 80). The check is as before: the hour's
//! beacon picks a few of the account's claimed minutes and those are proven.
//!
//! Everything here is a pure function of its arguments. The node holds the state.

use draupnir_entropy::beacon::{Draw, CLAIM_LOT};
use draupnir_entropy::hash::{tagged, Hash};
use draupnir_entropy::merkle;
use draupnir_entropy::vdf::{Elem, VdfError};

use crate::piece;
use crate::Account;

/// What a claim commits to: the hash of the piece's output. An account that claims before it
/// has the output cannot later find an output that matches.
pub fn commitment(output: &Elem) -> Hash {
    tagged("draupnir/mine/commit/v1", &[output.as_bytes()])
}

/// The minutes of an hour that `marks` has set, ascending: bit `i` is the hour's minute `i`.
pub fn minutes_of(marks: u64) -> Vec<u8> {
    (0..64u8).filter(|i| marks >> i & 1 == 1).collect()
}

/// The minutes of an account's hour that must be proven, in the order the answer gives them.
///
/// `Draw::new(beacon, CLAIM_LOT, account | hour | marks).distinct(claimed, checks)` picks
/// positions in the ascending list of the minutes the account claimed: `checks` of them, or
/// all if it claimed fewer. The marks are fixed when the hour's claims close and the beacon is
/// made after that, so nobody chooses a claim knowing its lot.
pub fn lot(beacon: &Hash, account: &Account, hour: u64, marks: u64, checks: u8) -> Vec<u8> {
    let claimed = minutes_of(marks);
    let mut context = Vec::with_capacity(48);
    context.extend_from_slice(account);
    context.extend_from_slice(&hour.to_be_bytes());
    context.extend_from_slice(&marks.to_be_bytes());
    Draw::new(beacon, CLAIM_LOT, &context)
        .distinct(claimed.len() as u64, checks as u64)
        .into_iter()
        .map(|i| claimed[i as usize])
        .collect()
}

/// One picked minute, proven: the piece's output and the delay's proof of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proven {
    /// The minute's place in its hour.
    pub minute: u8,
    /// The piece's output.
    pub output: Elem,
    /// The proof that the output is the delay of the piece's input.
    pub proof: Elem,
}

impl Proven {
    /// The bytes of one proven minute: the minute, the output, the proof.
    pub const BYTES: usize = 1 + 256 + 256;
}

/// Why a proven minute is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unproven {
    /// The output is not the one the claim committed to.
    Commitment,
    /// The proof does not show the output to be the delay of the piece's input.
    Proof(VdfError),
}

/// Checks one proven minute: the output is what the account's claim committed to, and the
/// proof shows it to be `squarings` squarings of the piece's input. The commitment is checked
/// first: it costs one hash, and the proof about a hundred and thirty squarings.
pub fn check(
    input: &Hash,
    squarings: u64,
    committed: &Hash,
    proven: &Proven,
) -> Result<(), Unproven> {
    if commitment(&proven.output) != *committed {
        return Err(Unproven::Commitment);
    }
    piece::verify(input, squarings, &proven.output, &proven.proof).map_err(Unproven::Proof)
}

/// The leaf of one account in the tree of an hour's claims: the account, the minutes it
/// claimed as bits, and its commitments in the order of those minutes.
pub fn claims_leaf(account: &Account, marks: u64, commitments: &[Hash]) -> Hash {
    let mut data = Vec::with_capacity(40 + 32 * commitments.len());
    data.extend_from_slice(account);
    data.extend_from_slice(&marks.to_be_bytes());
    for c in commitments {
        data.extend_from_slice(c);
    }
    merkle::leaf(&data)
}

/// The root of an hour's claims, from its accounts' leaves in account order. It is part of
/// the seed of the hour's beacon.
pub fn claims_root(leaves: &[Hash]) -> Hash {
    merkle::root(leaves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn the_lot_picks_claimed_minutes_once_each_and_all_of_a_short_claim() {
        let beacon = [3; 32];
        let marks = 0b1011_0110u64 | 1 << 59;
        let picked = lot(&beacon, &[1; 32], 7, marks, 3);
        assert_eq!(picked.len(), 3);
        assert!(picked.iter().all(|m| marks >> m & 1 == 1));
        assert_eq!(picked.iter().collect::<BTreeSet<_>>().len(), 3);
        // Two claimed minutes and three checks: both are picked.
        let short = lot(&beacon, &[1; 32], 7, 0b101, 3);
        assert_eq!(
            short.iter().copied().collect::<BTreeSet<_>>(),
            BTreeSet::from([0, 2])
        );
        assert!(lot(&beacon, &[1; 32], 7, 0, 3).is_empty());
    }

    #[test]
    fn the_lot_is_its_accounts_its_hours_and_its_beacons() {
        let all = (1u64 << 60) - 1;
        let base = lot(&[3; 32], &[1; 32], 7, all, 3);
        assert_eq!(base, lot(&[3; 32], &[1; 32], 7, all, 3));
        let others = [
            lot(&[4; 32], &[1; 32], 7, all, 3),
            lot(&[3; 32], &[2; 32], 7, all, 3),
            lot(&[3; 32], &[1; 32], 8, all, 3),
        ];
        // Three of sixty in order: 205,320 lots. Three independent draws that all equal the
        // first would be a fault in the draw, not chance.
        assert!(others.iter().any(|o| *o != base));
    }

    #[test]
    fn a_proven_minute_is_held_to_its_commitment_and_its_input() {
        let input = piece::input(&[0; 32], &[1; 32], &[2; 32], 9, &[5; 32]);
        let p = piece::work_with_proof(&input, 200, 1 << 16);
        let proven = Proven {
            minute: 9,
            output: p.y,
            proof: p.proof,
        };
        let committed = commitment(&p.y);
        assert_eq!(check(&input, 200, &committed, &proven), Ok(()));
        assert_eq!(
            check(&input, 200, &[0; 32], &proven),
            Err(Unproven::Commitment)
        );
        // The same output and proof for another account's input.
        let theirs = piece::input(&[0; 32], &[1; 32], &[2; 32], 9, &[6; 32]);
        assert_eq!(
            check(&theirs, 200, &committed, &proven),
            Err(Unproven::Proof(VdfError::Mismatch))
        );
        // A commitment to something that is not the work: the committed output has no proof.
        let other = piece::work_with_proof(&[7; 32], 200, 1 << 16);
        let forged = Proven {
            minute: 9,
            output: other.y,
            proof: other.proof,
        };
        assert_eq!(
            check(&input, 200, &commitment(&other.y), &forged),
            Err(Unproven::Proof(VdfError::Mismatch))
        );
    }

    #[test]
    fn the_claims_leaf_binds_the_account_the_minutes_and_each_commitment() {
        let base = claims_leaf(&[1; 32], 0b11, &[[2; 32], [3; 32]]);
        assert_ne!(base, claims_leaf(&[9; 32], 0b11, &[[2; 32], [3; 32]]));
        assert_ne!(base, claims_leaf(&[1; 32], 0b101, &[[2; 32], [3; 32]]));
        assert_ne!(base, claims_leaf(&[1; 32], 0b11, &[[2; 32], [4; 32]]));
        assert_ne!(claims_root(&[base]), claims_root(&[]));
    }
}
