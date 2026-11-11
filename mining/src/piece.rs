//! A minute's piece of work.
//!
//! # The input
//!
//! ```text
//! input = tagged("draupnir/mine/piece/v1",
//!                [chain, minute seed, beacon, minute as u64 big-endian, account])
//! ```
//!
//! - **chain**: the chain's identifier.
//! - **minute seed**: the chain's seed carried by the block that opened the minute, which
//!   is the first block whose time falls in it. Nobody short of a quorum of validators
//!   knows it before that block.
//! - **beacon**: the last beacon to land before that block. Not even a quorum knows a
//!   beacon before its hour's claims have closed, so a quorum can prepare work at most
//!   for the hours one beacon covers.
//! - **minute**: the minute's number, counted from genesis.
//! - **account**: the account the share is for. Two accounts never have the same input,
//!   so one piece of work never serves two.
//!
//! The piece is the delay function on that input: `output = hash_to_group(input)` squared
//! `piece_squarings` times.

use draupnir_entropy::hash::{tagged, Hash};
use draupnir_entropy::merkle;
use draupnir_entropy::vdf::{hash_to_group, vdf, Elem, ProofPlan, Proved, VdfError};

use crate::params::MINUTES;
use crate::Account;

/// The input of one account's piece for one minute. See the module documentation.
pub fn input(
    chain: &Hash,
    minute_seed: &Hash,
    beacon: &Hash,
    minute: u64,
    account: &Account,
) -> Hash {
    tagged(
        "draupnir/mine/piece/v1",
        &[chain, minute_seed, beacon, &minute.to_be_bytes(), account],
    )
}

/// Does the piece: the work a share is earned by.
pub fn work(input: &Hash, squarings: u64) -> Elem {
    vdf().evaluate(&hash_to_group(input), squarings)
}

/// Does the piece and proves it, keeping at most `memory` bytes of intermediate values.
/// A device runs this for the pieces its lot picked.
pub fn work_with_proof(input: &Hash, squarings: u64, memory: u64) -> Proved {
    vdf().prove(
        &hash_to_group(input),
        squarings,
        ProofPlan::for_memory(squarings, memory),
    )
}

/// Checks a piece's output by its proof.
pub fn verify(input: &Hash, squarings: u64, output: &Elem, proof: &Elem) -> Result<(), VdfError> {
    vdf().verify(&hash_to_group(input), squarings, output, proof)
}

/// The leaf of the hour's tree for a minute that was done: the minute's place in the hour
/// (0 to 59) and then the output's 256 bytes.
pub fn done_leaf(minute_in_hour: u8, output: &Elem) -> Hash {
    let mut data = Vec::with_capacity(257);
    data.push(minute_in_hour);
    data.extend_from_slice(output.as_bytes());
    merkle::leaf(&data)
}

/// The leaf for a minute that was not done: the minute's place in the hour alone.
pub fn empty_leaf(minute_in_hour: u8) -> Hash {
    merkle::leaf(&[minute_in_hour])
}

/// The sixty leaves of an hour's tree from the outputs a device holds.
pub fn leaves(outputs: &[Option<Elem>; MINUTES as usize]) -> Vec<Hash> {
    outputs
        .iter()
        .enumerate()
        .map(|(i, o)| match o {
            Some(y) => done_leaf(i as u8, y),
            None => empty_leaf(i as u8),
        })
        .collect()
}

/// The root a claim commits to: the tree over the hour's sixty leaves.
pub fn outputs_root(outputs: &[Option<Elem>; MINUTES as usize]) -> Hash {
    merkle::root(&leaves(outputs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_input_binds_every_field() {
        let base = input(&[1; 32], &[2; 32], &[3; 32], 4, &[5; 32]);
        let others = [
            input(&[9; 32], &[2; 32], &[3; 32], 4, &[5; 32]),
            input(&[1; 32], &[9; 32], &[3; 32], 4, &[5; 32]),
            input(&[1; 32], &[2; 32], &[9; 32], 4, &[5; 32]),
            input(&[1; 32], &[2; 32], &[3; 32], 5, &[5; 32]),
            input(&[1; 32], &[2; 32], &[3; 32], 4, &[9; 32]),
        ];
        assert!(others.iter().all(|o| *o != base));
    }

    proptest! {
        /// The same input never serves two accounts, nor two minutes.
        #[test]
        fn no_two_accounts_or_minutes_share_an_input(
            seed: [u8; 32], beacon: [u8; 32],
            a: [u8; 32], b: [u8; 32], m in 0u64..1_000_000, n in 0u64..1_000_000,
        ) {
            prop_assume!(a != b || m != n);
            prop_assert_ne!(input(&[0; 32], &seed, &beacon, m, &a), input(&[0; 32], &seed, &beacon, n, &b));
        }

        /// One account's proven piece is refused for another account, and for another
        /// minute of the same account.
        #[test]
        fn a_piece_proves_for_its_own_account_and_minute_only(a: [u8; 32], b: [u8; 32], m in 0u64..1000) {
            prop_assume!(a != b);
            let mine = input(&[0; 32], &[1; 32], &[2; 32], m, &a);
            let p = work_with_proof(&mine, 200, 1 << 16);
            prop_assert_eq!(work(&mine, 200), p.y);
            prop_assert!(verify(&mine, 200, &p.y, &p.proof).is_ok());
            let theirs = input(&[0; 32], &[1; 32], &[2; 32], m, &b);
            prop_assert_eq!(verify(&theirs, 200, &p.y, &p.proof), Err(VdfError::Mismatch));
            let next = input(&[0; 32], &[1; 32], &[2; 32], m + 1, &a);
            prop_assert_eq!(verify(&next, 200, &p.y, &p.proof), Err(VdfError::Mismatch));
        }
    }

    #[test]
    fn leaves_tell_done_from_not_done_and_one_minute_from_another() {
        let y = work(&[7; 32], 10);
        assert_ne!(done_leaf(0, &y), done_leaf(1, &y));
        assert_ne!(done_leaf(0, &y), empty_leaf(0));
        assert_ne!(empty_leaf(0), empty_leaf(1));
        let mut outputs = [None; MINUTES as usize];
        let none = outputs_root(&outputs);
        outputs[59] = Some(y);
        assert_ne!(outputs_root(&outputs), none);
    }
}
