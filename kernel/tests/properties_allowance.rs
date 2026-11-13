//! The allowance over any split of a balance (`State::allowance_of`; `docs/build/KEYS.md`, "The
//! allowance"): many accounts get what one would, and a base each.

mod common;

use common::*;
use mine_kernel::{state::Account, Amount, Stake, State, MINE};
use proptest::prelude::*;

/// A state with accounts `1..=parts.len()`, each holding its part as ordinary MINE, or as a
/// stake of what was ordinary MINE where `staked` says so.
fn split(parts: &[Amount], staked: &[bool]) -> State {
    let mut s = State::genesis(settled()).unwrap();
    for (i, part) in parts.iter().enumerate() {
        let id = u(i as u8 + 1);
        if staked.get(i).copied().unwrap_or(false) {
            s.accounts.insert(id, Account::default());
            s.stakes.insert(
                id,
                Stake {
                    staked: *part,
                    ..Stake::default()
                },
            );
        } else {
            s.accounts.insert(
                id,
                Account {
                    mine: *part,
                    ..Account::default()
                },
            );
        }
    }
    s
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2_000, failure_persistence: None, ..ProptestConfig::default() })]

    /// For any balance and any way of splitting it across up to forty accounts, as ordinary or
    /// staked MINE: the accounts' allowances together are at most a base each and what the
    /// whole balance adds; and, while the whole balance is under one account's ceiling, at most
    /// what the one account would have and a base for each account. Splitting buys bases, and
    /// nothing else.
    #[test]
    fn splitting_a_balance_across_accounts_buys_only_a_base_each(
        cuts in proptest::collection::vec((0u64..2_000_000, any::<bool>()), 1..40),
        milli in 0u64..1_000,
    ) {
        // Parts of up to two thousand MINE and a fraction, in units a thousandth of a MINE.
        let unit = MINE / 1_000;
        let parts: Vec<Amount> = cuts.iter().map(|(c, _)| Amount::from(*c) * unit + Amount::from(milli)).collect();
        let staked: Vec<bool> = cuts.iter().map(|(_, s)| *s).collect();
        let whole: Amount = parts.iter().sum();
        let s = split(&parts, &staked);
        let p = &s.params;
        let n = parts.len() as u128;
        let together: u128 = (1..=parts.len()).map(|i| u128::from(s.allowance_of(&u(i as u8)))).sum();
        let one = u128::from(split(&[whole], &[false]).allowance_of(&u(1)));
        let base = u128::from(p.general_allowance);
        prop_assert!(together <= n * base + whole / p.allowance_step);
        if whole / p.allowance_step <= u128::from(p.allowance_extra_most) {
            prop_assert!(together <= one + n * base, "{together} > {one} + {n} * {base}");
            // And no less than the one account's: splitting loses only what rounding takes.
            prop_assert!(together + n >= one + (n - 1) * base);
        }
        // No account passes its own ceiling.
        for i in 1..=parts.len() {
            prop_assert!(s.allowance_of(&u(i as u8)) <= p.general_allowance + p.allowance_extra_most);
        }
    }
}
