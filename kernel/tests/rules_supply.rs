//! Supply and issuance as settled (GDD 9.1, "Where all MINE comes from" and "The schedule"; 9.9;
//! 10.7, invariants 1, 2 and 15): one billion MINE, a tenth created in the Ember's pool at the
//! first block, 450 million mined by work on the schedule, and the treasury credited one for one
//! only against MINE mined by work.

mod common;

use common::*;
use mine_kernel::invariants::{issued_mine, total_mine};
use mine_kernel::testkit::{play, quick_params};
use mine_kernel::{Params, MINE};

const MILLION: u128 = 1_000_000 * MINE;

#[test]
fn all_mine_is_one_billion_a_tenth_in_the_pool_and_two_equal_parts_of_450_million() {
    let p = settled();
    assert_eq!(p.all_mine, 1_000 * MILLION);
    assert_eq!(p.pool_mine, 100 * MILLION);
    assert_eq!(p.mined_cap, 450 * MILLION);
    assert_eq!(p.pool_mine + p.mined_cap + p.mined_cap, p.all_mine);
    assert_eq!(MINE, 1_000_000_000_000_000_000);
}

#[test]
fn genesis_refuses_parts_that_do_not_add_up_to_all_mine() {
    let check = |change: fn(&mut Params)| {
        let mut p = settled();
        change(&mut p);
        p.check()
    };
    assert!(check(|_| {}).is_ok());
    assert!(check(|p| p.all_mine += 1).is_err());
    assert!(check(|p| p.pool_mine -= 1).is_err());
    assert!(check(|p| p.mined_cap += 1).is_err());
    // A schedule that would mine more than its part.
    assert!(check(|p| p.epoch_pool += 1).is_err());
}

#[test]
fn the_first_block_holds_100_million_in_the_embers_pool_and_no_mine_anywhere_else() {
    let c = Chain::settled();
    assert_eq!(c.s.pool.mine, 100 * MILLION);
    assert_eq!(total_mine(&c.s), 100 * MILLION);
    assert_eq!(issued_mine(&c.s), 100 * MILLION);
    assert_eq!((c.s.supply.mined, c.s.supply.treasury_credit), (0, 0));
    // The pool's MINE has no counterpart in the treasury (GDD 9.5, "The pool and the treasury").
    assert_eq!(c.mine_of(treasury()), 0);
    assert!(c.s.accounts.values().all(|a| a.mine == 0 && a.bound == 0));
    assert!(c.s.rule.iter().all(|balance| *balance == 0));
}

#[test]
fn the_schedule_is_15_000_mine_an_hour_halving_every_15_000_hours_and_sums_to_450_million() {
    let p = settled();
    assert_eq!(p.minute_pool(0) * 60, 15_000 * MINE);
    assert_eq!(p.minute_pool(14_999) * 60, 15_000 * MINE);
    assert_eq!(p.minute_pool(15_000) * 60, 7_500 * MINE);
    assert_eq!(p.minute_pool(30_000) * 60, 3_750 * MINE);
    // Every era's hours at that era's pool: the sum approaches 450 million and never passes it.
    let mut sum = 0u128;
    for era in 0..200u64 {
        sum += p.minute_pool(era * 15_000) * 60 * 15_000;
    }
    assert!(sum <= p.mined_cap);
    assert!(p.mined_cap - sum < MINE);
    // After n eras 450 million x (1 - 1 / 2^n) has been mined.
    let two_eras: u128 = (0..2u64)
        .map(|era| p.minute_pool(era * 15_000) * 60 * 15_000)
        .sum();
    assert_eq!(two_eras, 337_500_000 * MINE);
}

#[test]
fn the_treasury_is_credited_one_for_one_with_mine_mined_by_work_and_with_nothing_else() {
    let mut c = Chain::settled();
    c.mine(&[(u(1), ALL_MINUTES), (u(2), minutes(0, 30))]);
    assert_eq!(c.s.supply.mined, 15_000 * MINE);
    assert_eq!(c.s.supply.treasury_credit, c.s.supply.mined);
    assert_eq!(issued_mine(&c.s), 100 * MILLION + 30_000 * MINE);
    assert_eq!(total_mine(&c.s), issued_mine(&c.s));
    // An hour nobody mined credits the treasury nothing.
    c.mine(&[]);
    assert_eq!(c.s.supply.treasury_credit, 15_000 * MINE);
}

#[test]
fn supply_is_conserved_after_every_block_of_a_long_script() {
    // A fixed script through every rule: `play` runs `check_block` after each block, and the sum
    // over every place MINE can be is compared with what was issued here as well.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let data: Vec<u8> = (0..120_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect();
    let mut blocks = 0u32;
    let played = play(quick_params(), &data, 20_000, |_, _, after, _| {
        blocks += 1;
        assert_eq!(total_mine(after), issued_mine(after));
        assert!(issued_mine(after) <= after.params.all_mine);
        assert_eq!(after.supply.treasury_credit, after.supply.mined);
    });
    assert!(played.is_ok(), "{:?}", played.err());
    assert!(blocks > 1_000, "the script was too short: {blocks} blocks");
}
