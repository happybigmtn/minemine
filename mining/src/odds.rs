//! What claiming more than was done is worth, computed exactly (GDD 9.1: "Claiming what
//! was not done never pays").
//!
//! An account commits to `claimed` minutes of which only `done` leaves hold a true
//! output. The lot picks `min(checks, claimed)` of the claimed minutes, each set equally
//! likely. The claim stands only if every picked minute is a true one, and then it earns
//! `claimed` shares; otherwise it earns none.

/// The number of ways to choose `k` of `n`.
pub fn choose(n: u64, k: u64) -> u128 {
    if k > n {
        return 0;
    }
    let mut acc = 1u128;
    for i in 0..k {
        // The running product of i + 1 consecutive integers divides exactly.
        acc = acc * (n - i) as u128 / (i + 1) as u128;
    }
    acc
}

/// The chance, as a fraction (ways the lot passes, all ways), that a claim of `claimed`
/// minutes with `done` true ones passes `checks` checks.
pub fn pass_chance(done: u64, claimed: u64, checks: u64) -> (u128, u128) {
    let k = checks.min(claimed);
    (choose(done.min(claimed), k), choose(claimed, k))
}

/// The expected shares of such a claim, as a fraction (numerator, denominator).
pub fn expected_shares(done: u64, claimed: u64, checks: u64) -> (u128, u128) {
    let (pass, all) = pass_chance(done, claimed, checks);
    (claimed as u128 * pass, all)
}

/// Whether claiming `claimed` with `done` true pieces expects strictly less than
/// claiming the `done` honestly, which earns `done` shares for certain.
pub fn overclaim_loses(done: u64, claimed: u64, checks: u64) -> bool {
    let (num, den) = expected_shares(done, claimed, checks);
    num < done as u128 * den
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_is_pascals_triangle() {
        assert_eq!(choose(60, 3), 34_220);
        assert_eq!(choose(48, 3), 17_296);
        assert_eq!(choose(5, 0), 1);
        assert_eq!(choose(3, 5), 0);
        for n in 1..=60u64 {
            for k in 1..=n {
                assert_eq!(choose(n, k), choose(n - 1, k - 1) + choose(n - 1, k));
            }
        }
    }

    /// The study's example: sixty claimed, forty-eight done, three checks.
    #[test]
    fn sixty_claimed_with_forty_eight_done() {
        let (pass, all) = pass_chance(48, 60, 3);
        assert_eq!((pass, all), (17_296, 34_220));
        // It passes 50.5% of the time and so expects 30.3 shares where honesty gives 48.
        let (num, den) = expected_shares(48, 60, 3);
        assert_eq!(num * 1000 / den, 30_326);
        assert!(overclaim_loses(48, 60, 3));
    }

    /// Every case there is: for every number of checks from two to five, every number of
    /// true pieces and every larger claim, the false claim expects strictly less than the
    /// honest one. With one check it expects exactly the same, and with none it expects
    /// more: two checks are the fewest that make a false claim a loss.
    #[test]
    fn claiming_more_than_was_done_always_expects_less() {
        for checks in 2..=5u64 {
            for done in 1..=60u64 {
                for claimed in done + 1..=60 {
                    assert!(
                        overclaim_loses(done, claimed, checks),
                        "{done} done, {claimed} claimed, {checks} checks"
                    );
                }
            }
        }
        for done in 1..=60u64 {
            for claimed in done + 1..=60 {
                let (num, den) = expected_shares(done, claimed, 1);
                assert_eq!(
                    num,
                    done as u128 * den,
                    "one check: a false claim breaks even"
                );
                let (num, den) = expected_shares(done, claimed, 0);
                assert!(num > done as u128 * den, "no checks: a false claim pays");
            }
        }
        // With nothing done a false claim earns nothing at all, under any check.
        for checks in 1..=5u64 {
            for claimed in 1..=60u64 {
                assert_eq!(expected_shares(0, claimed, checks).0, 0);
            }
        }
    }

    /// The honest claim is certain.
    #[test]
    fn an_honest_claim_always_passes() {
        for done in 1..=60u64 {
            let (pass, all) = pass_chance(done, done, 3);
            assert_eq!(pass, all);
            assert_eq!(expected_shares(done, done, 3), (done as u128 * all, all));
        }
    }

    /// The best a false claim can do, for the specification's table: the largest ratio of
    /// expected shares to honest shares over every false claim, with three checks.
    #[test]
    fn the_best_false_claim_with_three_checks() {
        let mut best = (0u128, 1u128, 0u64, 0u64);
        for done in 1..=60u64 {
            for claimed in done + 1..=60 {
                let (num, den) = expected_shares(done, claimed, 3);
                // Compare num / (den * done) with best.0 / best.1.
                if num * best.1 > best.0 * den * done as u128 {
                    best = (num, den * done as u128, done, claimed);
                }
            }
        }
        // Fifty-nine done and sixty claimed: it expects 96.6% of what honesty earns, for
        // 98.3% of the work. Skipping one piece in sixty saves 1.7% of the work and costs
        // 3.4% of the shares.
        assert_eq!((best.2, best.3), (59, 60));
        assert_eq!(best.0 * 10_000 / best.1, 9_661);
    }
}
