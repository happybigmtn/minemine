//! The hourly beacon: a value nobody can know before the hour's mining claims are closed,
//! not even a quorum of validators.
//!
//! # How it is made
//!
//! 1. Every mining claim carries 32 bytes its account chose (GDD 9.1: "a secret number").
//!    The claims for an hour close at the end of the following hour, and their root is
//!    then fixed.
//! 2. The beacon's seed is a hash of that root, the previous beacon, the hour's number and
//!    the chain's seed carried by the block that closed the claims ([`BeaconInput`]).
//! 3. The seed is put through one long delay ([`compute`]). The beacon is the hash of the
//!    delay's output ([`check`]).
//!
//! # Who computes it, and what if nobody does
//!
//! Anybody can: the seed is public from the block that closes the claims. It is a duty of
//! each validator's standby machine, and nobody is paid for being first, because there is
//! one right answer and a copy is as good as the original. The first valid output and
//! proof to reach a block is the beacon; a later one is refused as already known.
//!
//! If nobody posts it, **everything that draws on it waits, and nothing else stops.**
//! There is no fallback value, and there must not be one: if a late beacon were replaced
//! by something else, the first machine to finish could look at its output and choose
//! between the two by posting or not. Mining goes on, on the last beacon that landed. The
//! hour whose claims it checks is credited late. The bank trades when a beacon lands, so
//! it does not trade while none does. Each beacon's seed includes the one before, so they
//! land in order.
//!
//! # What can and cannot be biased
//!
//! | Who | Can | Cannot |
//! |---|---|---|
//! | A machine that finishes first and says nothing | Delay the beacon until the next machine finishes | Change it |
//! | A miner with `k` accounts | Choose which of them claim, so choose among `2^k` roots | Learn what any root gives before the claims close: the seed also holds the chain's seed of the closing block, which no group smaller than a quorum knows, and other accounts' bytes |
//! | A quorum of validators | Know the chain's seed ahead; leave claims out of blocks to shape the root | Know what a root gives without running the delay on it. To choose among `k` roots it must run `k` delays, side by side on `k` cores, and for the length of one delay either stop accepting claims before the close or hold the closing block back. Miners whose claims were left out see it |
//! | Whoever can square much faster than the processors measured | Shorten every interval above in proportion | |
//! | Anyone | | Use a fallback: there is none |
//!
//! # What draws on it
//!
//! Each user takes its own stream of numbers from the beacon under its own label
//! ([`Draw`]), so one user's draws say nothing about another's.
//!
//! | User | Label | The draw |
//! |---|---|---|
//! | The lot that checks mining claims | [`CLAIM_LOT`] | Three of an account's marked minutes (`draupnir-mining`) |
//! | The lot for a turn in a full mining lane | [`MINING_TURN`] | A ticket for each account (`draupnir-mining`) |
//! | The bank's hourly trade (GDD 9.5) | [`BANK_MOOD`], [`BANK_DIRECTION`] | [`bank_step`] |
//! | The hour a day's Embers are paid (GDD 9.5) | [`EMBER_HOUR`] | [`ember_hour`] |
//! | The validators' weekly lot (GDD 10.3) | [`VALIDATOR_LOT`] | [`validator_ticket`] |
//! | A season's rotation of games (GDD 10.6) | [`ROTATION`] | [`rotation`] |

use crate::hash::{tagged, Hash, Stream};
use crate::vdf::{hash_to_group, vdf, Elem, ProofPlan, Proved, VdfError};

/// Label of the lot that picks which of an account's claimed minutes must be proven.
pub const CLAIM_LOT: &str = "claim-lot";
/// Label of the lot for a turn to claim when the mining lane is full.
pub const MINING_TURN: &str = "mining-turn";
/// Label of the bank's mood draw.
pub const BANK_MOOD: &str = "bank-mood";
/// Label of the bank's direction draw.
pub const BANK_DIRECTION: &str = "bank-direction";
/// Label of the draw of the hour at which a day's Embers are paid.
pub const EMBER_HOUR: &str = "ember-hour";
/// Label of the validators' lot.
pub const VALIDATOR_LOT: &str = "validator-lot";
/// Label of a season's rotation.
pub const ROTATION: &str = "rotation";

/// Everything a beacon's seed is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeaconInput {
    /// The chain's identifier: the hash of its genesis.
    pub chain: Hash,
    /// The mining hour whose claims this beacon is made from.
    pub hour: u64,
    /// The beacon before this one ([`genesis`] for the first).
    pub previous: Hash,
    /// The root of the hour's claims, fixed when they closed.
    pub claims_root: Hash,
    /// The chain's seed carried by the block that closed the claims: the first block of
    /// the second hour after the one mined.
    pub closing_seed: Hash,
}

impl BeaconInput {
    /// The 32 bytes that go through the delay:
    /// `tagged("draupnir/beacon/seed/v1", [chain, hour as u64, previous, claims_root, closing_seed])`.
    pub fn seed(&self) -> Hash {
        tagged(
            "draupnir/beacon/seed/v1",
            &[
                &self.chain,
                &self.hour.to_be_bytes(),
                &self.previous,
                &self.claims_root,
                &self.closing_seed,
            ],
        )
    }
}

/// The beacon that stands before the first hour's: `tagged("draupnir/beacon/genesis/v1", [chain])`.
pub fn genesis(chain: &Hash) -> Hash {
    tagged("draupnir/beacon/genesis/v1", &[chain])
}

/// Runs the beacon's delay of `squarings` on a seed and proves it, keeping at most
/// `memory` bytes of intermediate values. This is the standby machine's job.
pub fn compute(seed: &Hash, squarings: u64, memory: u64) -> Proved {
    vdf().prove(
        &hash_to_group(seed),
        squarings,
        ProofPlan::for_memory(squarings, memory),
    )
}

/// Checks a posted output and proof against a seed, and gives the beacon:
/// `tagged("draupnir/beacon/value/v1", [output])`.
pub fn check(seed: &Hash, squarings: u64, output: &Elem, proof: &Elem) -> Result<Hash, VdfError> {
    vdf().verify(&hash_to_group(seed), squarings, output, proof)?;
    Ok(tagged("draupnir/beacon/value/v1", &[output.as_bytes()]))
}

/// A stream of uniform numbers taken from a beacon for one purpose.
///
/// The stream's seed is `tagged("draupnir/beacon/draw/v1", [beacon, label, context])` and
/// its blocks are those of [`Stream`] under the tag `draupnir/beacon/stream/v1`.
#[derive(Clone, Debug)]
pub struct Draw(Stream);

impl Draw {
    /// The stream for `label`, with whatever `context` tells one draw from another under
    /// that label (an account, a day, an operator).
    pub fn new(beacon: &Hash, label: &str, context: &[u8]) -> Self {
        let seed = tagged(
            "draupnir/beacon/draw/v1",
            &[beacon, label.as_bytes(), context],
        );
        Draw(Stream::new("draupnir/beacon/stream/v1", &seed))
    }

    /// The first 32 bytes' worth of the stream as one digest: a ticket to compare.
    pub fn ticket(beacon: &Hash, label: &str, context: &[u8]) -> Hash {
        tagged(
            "draupnir/beacon/ticket/v1",
            &[beacon, label.as_bytes(), context],
        )
    }

    /// A uniform integer in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.0.below(n)
    }

    /// True with probability `num / den`.
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.0.chance(num, den)
    }

    /// True with probability `num / den`, for amounts of money.
    pub fn chance_u128(&mut self, num: u128, den: u128) -> bool {
        self.0.chance_u128(num, den)
    }

    /// `k` different integers from `0..n`, in the order drawn; all of them if `k >= n`.
    pub fn distinct(&mut self, n: u64, k: u64) -> Vec<u64> {
        // A partial shuffle: position i takes a uniform one of the items not yet taken.
        let mut items: Vec<u64> = (0..n).collect();
        let take = k.min(n) as usize;
        for i in 0..take {
            let j = i + self.below(n - i as u64) as usize;
            items.swap(i, j);
        }
        items.truncate(take);
        items
    }
}

/// The bank's draw for one hour (GDD 9.5, "The rule, in eight lines").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankStep {
    /// Whether the mood flips this hour: one chance in eight.
    pub flips_mood: bool,
    /// Whether the bank buys MINE this hour; otherwise it sells MINE.
    pub buys_mine: bool,
}

/// The bank's step for the hour whose beacon this is.
///
/// The mood flips with one chance in eight. The bank buys MINE with a chance equal to the
/// share of its holdings that is Embers: `ember_value / total_value`, both in one unit at
/// the pool's price, as the kernel computes them. A bank that holds nothing does not buy.
pub fn bank_step(beacon: &Hash, ember_value: u128, total_value: u128) -> BankStep {
    let flips_mood = Draw::new(beacon, BANK_MOOD, &[]).chance(1, 8);
    let buys_mine = total_value > 0
        && Draw::new(beacon, BANK_DIRECTION, &[])
            .chance_u128(ember_value.min(total_value), total_value);
    BankStep {
        flips_mood,
        buys_mine,
    }
}

/// The hour of day `day`, from 0 to 23, at which that day's Embers are paid, drawn from
/// the last beacon to land before the day began.
pub fn ember_hour(beacon: &Hash, day: u64) -> u8 {
    Draw::new(beacon, EMBER_HOUR, &day.to_be_bytes()).below(24) as u8
}

/// An operator's ticket in the validators' lot. The lowest tickets win the places drawn.
pub fn validator_ticket(beacon: &Hash, operator: &[u8]) -> Hash {
    Draw::ticket(beacon, VALIDATOR_LOT, operator)
}

/// The order of a season's `games`: a uniform shuffle of `0..games`.
pub fn rotation(beacon: &Hash, season: u64, games: u64) -> Vec<u64> {
    Draw::new(beacon, ROTATION, &season.to_be_bytes()).distinct(games, games)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn input(hour: u64) -> BeaconInput {
        BeaconInput {
            chain: [1; 32],
            hour,
            previous: genesis(&[1; 32]),
            claims_root: [2; 32],
            closing_seed: [3; 32],
        }
    }

    #[test]
    fn the_seed_binds_every_field() {
        let base = input(5);
        let mut all = vec![base.seed()];
        all.push(
            BeaconInput {
                chain: [9; 32],
                ..base
            }
            .seed(),
        );
        all.push(BeaconInput { hour: 6, ..base }.seed());
        all.push(
            BeaconInput {
                previous: [9; 32],
                ..base
            }
            .seed(),
        );
        all.push(
            BeaconInput {
                claims_root: [9; 32],
                ..base
            }
            .seed(),
        );
        all.push(
            BeaconInput {
                closing_seed: [9; 32],
                ..base
            }
            .seed(),
        );
        let unique: std::collections::BTreeSet<_> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
    }

    #[test]
    fn a_computed_beacon_checks_and_a_false_one_does_not() {
        let seed = input(1).seed();
        let p = compute(&seed, 300, 1 << 20);
        let value = check(&seed, 300, &p.y, &p.proof).unwrap();
        // One right answer: computing again gives the same beacon.
        let again = compute(&seed, 300, 1 << 10);
        assert_eq!(check(&seed, 300, &again.y, &again.proof).unwrap(), value);
        // Another hour's output, a shorter delay, another seed.
        let other = compute(&input(2).seed(), 300, 1 << 20);
        assert_eq!(
            check(&seed, 300, &other.y, &other.proof),
            Err(VdfError::Mismatch)
        );
        let short = compute(&seed, 299, 1 << 20);
        assert_eq!(
            check(&seed, 300, &short.y, &short.proof),
            Err(VdfError::Mismatch)
        );
        assert_eq!(
            check(&input(2).seed(), 300, &p.y, &p.proof),
            Err(VdfError::Mismatch)
        );
    }

    #[test]
    fn one_claim_changed_changes_the_beacon() {
        // The property the beacon exists for: whoever does not know every account's bytes
        // does not know the root, and so not the seed.
        let a = input(1);
        let b = BeaconInput {
            claims_root: [4; 32],
            ..a
        };
        let (pa, pb) = (
            compute(&a.seed(), 150, 1 << 16),
            compute(&b.seed(), 150, 1 << 16),
        );
        assert_ne!(pa.y, pb.y);
    }

    #[test]
    fn labels_give_independent_streams() {
        let b = [7; 32];
        let x: Vec<u64> = (0..4)
            .map(|_| Draw::new(&b, BANK_MOOD, &[]).below(1 << 40))
            .collect();
        assert!(
            x.windows(2).all(|w| w[0] == w[1]),
            "a draw is a function of its inputs"
        );
        assert_ne!(
            Draw::new(&b, BANK_MOOD, &[]).below(1 << 40),
            Draw::new(&b, BANK_DIRECTION, &[]).below(1 << 40)
        );
        assert_ne!(
            Draw::new(&b, CLAIM_LOT, &[1]).below(1 << 40),
            Draw::new(&b, CLAIM_LOT, &[2]).below(1 << 40)
        );
        assert_ne!(validator_ticket(&b, b"op-1"), validator_ticket(&b, b"op-2"));
    }

    #[test]
    fn the_bank_flips_one_hour_in_eight_and_leans_against_its_holdings() {
        let (mut flips, mut buys_quarter, mut buys_all, mut buys_none) = (0, 0, 0, 0);
        let hours = 8000u64;
        for h in 0..hours {
            let beacon = tagged("test/beacon", &[&h.to_be_bytes()]);
            let s = bank_step(&beacon, 250, 1000);
            flips += s.flips_mood as u32;
            buys_quarter += s.buys_mine as u32;
            buys_all += bank_step(&beacon, 1000, 1000).buys_mine as u32;
            buys_none += bank_step(&beacon, 0, 1000).buys_mine as u32;
            assert!(!bank_step(&beacon, 0, 0).buys_mine);
        }
        // 1,000 flips expected, standard deviation 30; 2,000 buys expected, deviation 39.
        assert!((850..1150).contains(&flips), "{flips}");
        assert!((1800..2200).contains(&buys_quarter), "{buys_quarter}");
        assert_eq!((buys_all, buys_none), (hours as u32, 0));
    }

    #[test]
    fn the_ember_hour_covers_the_day() {
        let mut seen = [0u32; 24];
        for d in 0..4800u64 {
            seen[ember_hour(&[5; 32], d) as usize] += 1;
        }
        // 200 expected in each hour, standard deviation 14.
        assert!(seen.iter().all(|&c| (120..280).contains(&c)), "{seen:?}");
    }

    proptest! {
        #[test]
        fn distinct_draws_are_distinct_and_in_range(seed: [u8; 32], n in 0u64..70, k in 0u64..10) {
            let picks = Draw::new(&seed, CLAIM_LOT, &[]).distinct(n, k);
            prop_assert_eq!(picks.len() as u64, k.min(n));
            let set: std::collections::BTreeSet<_> = picks.iter().collect();
            prop_assert_eq!(set.len(), picks.len());
            prop_assert!(picks.iter().all(|&p| p < n));
        }

        #[test]
        fn a_rotation_is_a_permutation(seed: [u8; 32], season: u64, games in 0u64..30) {
            let mut order = rotation(&seed, season, games);
            order.sort_unstable();
            prop_assert_eq!(order, (0..games).collect::<Vec<_>>());
        }
    }

    #[test]
    fn three_of_sixty_is_uniform() {
        // Each minute should be picked in 3 of 60 lots: 1,000 of 20,000.
        let mut seen = [0u32; 60];
        for i in 0..20_000u64 {
            let beacon = tagged("test/beacon", &[&i.to_be_bytes()]);
            for p in Draw::new(&beacon, CLAIM_LOT, &[]).distinct(60, 3) {
                seen[p as usize] += 1;
            }
        }
        // Standard deviation about 31.
        assert!(seen.iter().all(|&c| (850..1150).contains(&c)), "{seen:?}");
    }
}
