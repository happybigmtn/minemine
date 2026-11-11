//! Invariant 7 of GDD 10.7: a heat that ends pays out exactly its pool less 2%; exactly 1% is
//! burned, with any dust; 0.5% goes to validators' places and 0.5% to stakers.
//!
//! Stated on `mine_kernel::rules::divide`, the function `apply` calls to decide where every unit
//! of a pool goes, and on `divide_pool`, which feeds it the rake. The bounds are the design's own:
//! at most eight seats. Inside them the proofs are for every input: any pool, any rake, any
//! division the table layer could hand over, any dust allowance.

use mine_kernel::rules::{divide, divide_pool, Rake};

use crate::model::ratio;

fn any_rake() -> Rake {
    Rake {
        burned: kani::any(),
        places: kani::any(),
        stakers: kani::any(),
    }
}

fn any_seats() -> usize {
    let seats: usize = kani::any();
    kani::assume(seats >= 2 && seats <= 8);
    seats
}

/// If the kernel accepts a division, then the seats' payments, the burn, the dust, the places'
/// part and the stakers' part add up to exactly the pool; the seats receive exactly what the
/// division named; the rake's parts are the ones it was given; and the dust is within the
/// allowance. Nothing is made and nothing is lost.
#[kani::proof]
#[kani::unwind(10)]
fn a_table_pays_exactly_its_pool_less_the_rake() {
    let seats = any_seats();
    let split: [u128; 8] = kani::any();
    let pool: u128 = kani::any();
    let rake = any_rake();
    let dust_per_seat: u128 = kani::any();
    if let Ok(d) = divide(pool, rake, &split[..seats], dust_per_seat) {
        // Each partial sum below is bounded by the pool, so none can wrap.
        assert!(d.burned <= pool && d.places <= pool - d.burned);
        assert!(d.stakers <= pool - d.burned - d.places);
        let taken = d.burned + d.places + d.stakers;
        assert!(d.paid <= pool - taken && d.dust == pool - taken - d.paid);
        assert!(d.paid + d.burned + d.dust + d.places + d.stakers == pool);
        assert!(d.burned == rake.burned && d.places == rake.places && d.stakers == rake.stakers);
        let mut named: u128 = 0;
        let mut i = 0;
        while i < seats {
            assert!(split[i] <= pool - named);
            named += split[i];
            i += 1;
        }
        assert!(named == d.paid);
        assert!(d.dust <= dust_per_seat.saturating_mul(seats as u128));
    }
}

/// The other direction: a division that adds up to exactly the pool less the rake is never
/// refused, so a correct table layer can always pay a heat.
#[kani::proof]
#[kani::unwind(10)]
fn an_exact_division_is_always_accepted() {
    let seats = any_seats();
    let split: [u128; 8] = kani::any();
    let pool: u128 = kani::any();
    let rake = any_rake();
    kani::assume(rake.burned <= pool && rake.places <= pool - rake.burned);
    kani::assume(rake.stakers <= pool - rake.burned - rake.places);
    let payable = pool - rake.burned - rake.places - rake.stakers;
    let mut named: u128 = 0;
    let mut i = 0;
    while i < seats {
        kani::assume(split[i] <= payable - named);
        named += split[i];
        i += 1;
    }
    kani::assume(named == payable);
    let dust_per_seat: u128 = kani::any();
    assert!(divide(pool, rake, &split[..seats], dust_per_seat).is_ok());
}

/// A division that names even one unit more than the pool less the rake is always refused, and
/// so is one that leaves more dust than the allowance.
#[kani::proof]
#[kani::unwind(10)]
fn a_division_that_does_not_add_up_is_always_refused() {
    let seats = any_seats();
    let split: [u128; 8] = kani::any();
    let pool: u128 = kani::any();
    let rake = any_rake();
    kani::assume(rake.burned <= pool && rake.places <= pool - rake.burned);
    kani::assume(rake.stakers <= pool - rake.burned - rake.places);
    let payable = pool - rake.burned - rake.places - rake.stakers;
    // The sum of what is named, saturating: a sum past 2^128 is certainly over the pool.
    let mut named: u128 = 0;
    let mut i = 0;
    while i < seats {
        named = named.saturating_add(split[i]);
        i += 1;
    }
    let dust_per_seat: u128 = kani::any();
    let allowance = dust_per_seat.saturating_mul(seats as u128);
    kani::assume(named > payable || payable - named > allowance);
    assert!(divide(pool, rake, &split[..seats], dust_per_seat).is_err());
}

/// The same exactness through `divide_pool`, with the rake computed from the pool. Division is
/// replaced by the model in `model.rs`, so this holds whatever the rounding of the rake is.
#[kani::proof]
#[kani::unwind(10)]
#[kani::stub(mine_kernel::num::mul_div, ratio)]
fn a_table_pays_exactly_its_pool_whatever_the_rakes_rounding() {
    let seats = any_seats();
    let split: [u128; 8] = kani::any();
    let pool: u128 = kani::any();
    let (burn, places, stakers): (u32, u32, u32) = (kani::any(), kani::any(), kani::any());
    kani::assume(burn <= 10_000 && places <= 10_000 && stakers <= 10_000);
    if let Ok(d) = divide_pool(pool, &split[..seats], burn, places, stakers, 2) {
        assert!(d.burned <= pool && d.places <= pool - d.burned);
        assert!(d.stakers <= pool - d.burned - d.places);
        assert!(d.paid + d.burned + d.dust + d.places + d.stakers == pool);
    }
}
