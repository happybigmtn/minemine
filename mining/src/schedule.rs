//! How much MINE mining may mint (GDD 9.1, "The schedule"; invariant 2 of GDD 10.7).
//!
//! The miners' pool for an hour is the first era's pool halved once for every era gone
//! by. Each minute has a sixtieth of it, rounded down. A minute's pool is divided equally
//! among the accounts that did its piece, rounded down. What rounding leaves is never
//! minted, and a minute nobody mined mints nothing, so the mined total can only fall
//! short of twice the first pool times the era's length: 450 million MINE.

use crate::params::{Params, MINUTES};

/// The miners' pool for `hour`.
pub fn hour_pool(p: &Params, hour: u64) -> u128 {
    let era = hour.checked_div(p.halving_hours).unwrap_or(0);
    if era >= 128 {
        0
    } else {
        p.first_hour_pool >> era
    }
}

/// The pool of each minute of `hour`: a sixtieth of the hour's, rounded down.
pub fn minute_pool(p: &Params, hour: u64) -> u128 {
    hour_pool(p, hour) / MINUTES as u128
}

/// One account's share of a minute's pool among `miners` accounts, rounded down. Zero if
/// nobody mined.
pub fn share(pool: u128, miners: u64) -> u128 {
    pool.checked_div(miners as u128).unwrap_or(0)
}

/// What no amount of mining can exceed: twice the first hour's pool times the era's
/// length.
pub fn cap(p: &Params) -> u128 {
    2 * p.first_hour_pool * p.halving_hours as u128
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::MINE;

    fn params() -> Params {
        Params::recommended([0; 32], 0)
    }

    #[test]
    fn the_settled_schedule() {
        let p = params();
        assert_eq!(hour_pool(&p, 0), 15_000 * MINE);
        assert_eq!(minute_pool(&p, 0), 250 * MINE);
        assert_eq!(hour_pool(&p, 14_999), 15_000 * MINE);
        assert_eq!(hour_pool(&p, 15_000), 7_500 * MINE);
        assert_eq!(minute_pool(&p, 15_000), 125 * MINE);
        assert_eq!(minute_pool(&p, 30_000), 62 * MINE + MINE / 2);
        assert_eq!(cap(&p), 450_000_000 * MINE);
        // A day of the first era, and the GDD's figures for 180 days and one year.
        assert_eq!(24 * hour_pool(&p, 0), 360_000 * MINE);
        let mined_by = |days: u64| (0..days * 24).map(|h| hour_pool(&p, h)).sum::<u128>();
        assert_eq!(mined_by(180), 64_800_000 * MINE);
        assert_eq!(mined_by(365), 131_400_000 * MINE);
        assert_eq!(mined_by(625), 225_000_000 * MINE);
    }

    #[test]
    fn every_hour_ever_sums_to_less_than_the_cap() {
        let p = params();
        // Each era mints its pool 15,000 times; the pool reaches zero within 128 eras.
        let mut total = 0u128;
        for era in 0..200u64 {
            let pool = hour_pool(&p, era * p.halving_hours);
            assert_eq!(pool, hour_pool(&p, (era + 1) * p.halving_hours - 1));
            total += pool / MINUTES as u128 * MINUTES as u128 * p.halving_hours as u128;
        }
        assert!(total < cap(&p));
        // The shortfall is rounding only: under one MINE in 450 million.
        assert!(cap(&p) - total < MINE);
        assert_eq!(hour_pool(&p, u64::MAX), 0);
    }

    #[test]
    fn shares_never_add_up_to_more_than_the_pool() {
        let pool = 250 * MINE;
        assert_eq!(share(pool, 0), 0);
        assert_eq!(share(pool, 1), pool);
        assert_eq!(share(pool, 1000), MINE / 4);
        for miners in 1..2000u64 {
            assert!(share(pool, miners) * miners as u128 <= pool);
            assert!(pool - share(pool, miners) * (miners as u128) < miners as u128);
        }
    }

    #[test]
    fn a_schedule_that_never_halves_is_allowed() {
        let p = Params {
            halving_hours: 0,
            ..params()
        };
        assert_eq!(hour_pool(&p, 1_000_000), p.first_hour_pool);
    }
}
