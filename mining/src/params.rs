//! The parameters of genesis that mining reads. Every number the GDD tags as a hypothesis
//! is a field here, not a constant.

use draupnir_entropy::hash::Hash;

use crate::lane::LaneParams;

/// Milliseconds in a minute, the share period.
pub const MINUTE_MS: u64 = 60_000;
/// Minutes in a mining epoch. The epoch is one hour and that is not a parameter: the
/// claim's marks are one bit a minute in a 64-bit word.
pub const MINUTES: u64 = 60;
/// Milliseconds in a mining epoch.
pub const HOUR_MS: u64 = MINUTE_MS * MINUTES;
/// One MINE in its smallest unit: 18 decimals, as the node's `MINE` constant has it.
pub const MINE: u128 = 1_000_000_000_000_000_000;

/// What genesis fixes for mining.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// The chain's identifier, mixed into every input so that work done for one chain
    /// (a test network, say) is worth nothing on another.
    pub chain: Hash,
    /// The time of the chain's first block, in milliseconds. Minute 0 begins here.
    pub genesis_ms: u64,
    /// Squarings in a minute's piece of work. GDD 9.1: about 0.9 million [H].
    pub piece_squarings: u64,
    /// Squarings in the hourly beacon's delay.
    pub beacon_squarings: u64,
    /// How many of an account's claimed minutes the lot picks to be proven. GDD 9.1: three.
    pub checks: u8,
    /// The miners' pool for each hour of the first era. GDD 9.1: 15,000 MINE.
    pub first_hour_pool: u128,
    /// Hours in an era; the pool halves at the end of each. GDD 9.1: 15,000.
    pub halving_hours: u64,
    /// The least time, in minutes, between a beacon landing and the close at which its
    /// hour is credited: the time accounts have to answer their lot. Not in the GDD.
    pub proving_minutes: u64,
    /// The mining lane's room.
    pub lane: LaneParams,
}

impl Params {
    /// The GDD's settled schedule with this lane's recommended values for what the GDD
    /// leaves to measurement. See `docs/build/MINING.md` for where each comes from.
    pub fn recommended(chain: Hash, genesis_ms: u64) -> Self {
        Params {
            chain,
            genesis_ms,
            piece_squarings: 100_000,
            beacon_squarings: 40_000_000,
            checks: 3,
            first_hour_pool: 15_000 * MINE,
            halving_hours: 15_000,
            proving_minutes: 30,
            lane: LaneParams::recommended(),
        }
    }

    /// The minute a time falls in, counted from genesis. `None` before genesis.
    pub fn minute_of(&self, time_ms: u64) -> Option<u64> {
        time_ms.checked_sub(self.genesis_ms).map(|d| d / MINUTE_MS)
    }

    /// The first minute of an hour.
    pub fn first_minute(hour: u64) -> u64 {
        hour.saturating_mul(MINUTES)
    }
}
