//! The kernel invariants of GDD 10.7 over long random sequences of blocks. Every block of every
//! sequence is checked by `invariants::check_block`, which is the same check debug builds run
//! inside `apply`. The properties below add what is stated across a whole sequence or against a
//! second run.

use mine_kernel::invariants::{check_state, issued_mine, total_embers, total_mine};
use mine_kernel::testkit::{play, quick_params, quick_params_ember, Reached};
use mine_kernel::{apply, Effect, Params, State};
use proptest::collection::vec;
use proptest::prelude::*;

fn scripts(most: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..most)
}

fn settled() -> Params {
    Params::settled(mine_kernel::testkit::keys(), 1_000_000)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// Invariants 1 to 15 as far as the kernel states them, on the shortened parameters, which
    /// pass through the prologue, the window, the last batch and the end of a lock.
    #[test]
    fn every_invariant_holds_after_every_block(data in scripts(90_000)) {
        let played = play(quick_params(), &data, 20_000, |_, _, _, _| {});
        prop_assert!(played.is_ok(), "{:?}", played.err());
    }

    /// The same on the chain of versions 0.3 to 0.8, with the Ember and no forward: the rules a
    /// later lane deletes stay under their checks until it does.
    #[test]
    fn every_invariant_holds_with_the_ember(data in scripts(60_000)) {
        let played = play(quick_params_ember(), &data, 20_000, |_, _, _, _| {});
        prop_assert!(played.is_ok(), "{:?}", played.err());
    }

    /// The same on the parameters exactly as the design settles them.
    #[test]
    fn every_invariant_holds_on_the_settled_parameters(data in scripts(40_000)) {
        let played = play(settled(), &data, 20_000, |_, _, _, _| {});
        prop_assert!(played.is_ok(), "{:?}", played.err());
    }

    /// Supply is exactly what the mint rule issued less what was burned, at every block, and MINE
    /// in existence never passes one billion. Stated here apart from `check_block` so that it does
    /// not rest on that function alone.
    #[test]
    fn supply_is_what_the_mint_rule_issued_less_what_was_burned(data in scripts(12_000)) {
        let mut worst = Ok(());
        let played = play(quick_params(), &data, 2_000, |_, _, after, _| {
            let all = after.params.all_mine;
            if total_mine(after) != issued_mine(after) || total_mine(after) > all || total_embers(after) > after.supply.embers {
                worst = Err((after.height, total_mine(after), issued_mine(after)));
            }
        });
        prop_assert!(played.is_ok(), "{:?}", played.err());
        prop_assert!(worst.is_ok(), "{:?}", worst);
    }

    /// `apply` is a function: the same state and block give the same state and effects, and the
    /// state it was given is not changed.
    #[test]
    fn apply_is_a_pure_function(data in scripts(4_000)) {
        let mut failed = None;
        let played = play(quick_params(), &data, 400, |before, inputs, after, effects| {
            let kept = before.clone();
            let (again, effects_again) = apply(before, inputs);
            if &again != after || effects_again != effects || &kept != before {
                failed = Some(inputs.height);
            }
        });
        prop_assert!(played.is_ok(), "{:?}", played.err());
        prop_assert!(failed.is_none(), "block {:?} was not reproducible", failed);
    }

    /// A refused item changes nothing but its signer's nonce and allowance: a block of items that
    /// are all refused for a reason that comes before the nonce leaves every balance where it was.
    #[test]
    fn a_block_that_is_refused_whole_changes_nothing(data in scripts(4_000)) {
        let mut failed = None;
        let played = play(quick_params(), &data, 400, |before, inputs, after, effects| {
            if matches!(effects, [Effect::BlockRefused(_)]) && before != after {
                failed = Some(inputs.height);
            }
        });
        prop_assert!(played.is_ok(), "{:?}", played.err());
        prop_assert!(failed.is_none());
    }
}

/// The generator is only worth its name if long scripts reach every rule. This fixes that: over a
/// few hundred seeded scripts, each kind of event happens many times.
#[test]
fn the_generator_reaches_every_rule() {
    let mut all = Reached::default();
    let mut seed = 0x9e3779b97f4a7c15u64;
    // 800 scripts, half on each chain: with session keys and the forward among the generator's
    // transactions each script plays a little less of everything else.
    for script in 0..800 {
        let data: Vec<u8> = (0..90_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        // Half on the forward's chain and half on the Ember's.
        let params = if script % 2 == 0 {
            quick_params()
        } else {
            quick_params_ember()
        };
        let (state, reached) =
            play(params, &data, 20_000, |_, _, _, _| {}).unwrap_or_else(|f| panic!("{f:?}"));
        check_state(&state).unwrap();
        all.blocks += reached.blocks;
        all.refused += reached.refused;
        all.mined += reached.mined;
        all.tables_paid += reached.tables_paid;
        all.tables_returned += reached.tables_returned;
        all.batches += reached.batches;
        all.bank_trades += reached.bank_trades;
        all.days_paid += reached.days_paid;
        all.instructed += reached.instructed;
        all.last_batches += reached.last_batches;
        all.minutes_landed += reached.minutes_landed;
        all.voided += reached.voided;
        all.ladder_moves += reached.ladder_moves;
        all.pool_paid += reached.pool_paid;
        all.session_txs += reached.session_txs;
        all.session_refused += reached.session_refused;
        all.owner_txs += reached.owner_txs;
        all.many_owners += reached.many_owners;
        all.fwd_trades += reached.fwd_trades;
        all.fwd_closes += reached.fwd_closes;
        all.fwd_bank_trades += reached.fwd_bank_trades;
        all.fwd_steps += reached.fwd_steps;
        all.fwd_settled += reached.fwd_settled;
        all.fwd_paid += reached.fwd_paid;
    }
    println!("{all:?}");
    assert!(
        all.minutes_landed > 1_000
            && all.voided > 100
            && all.ladder_moves > 100
            // Fewer than before owners were generated (132 then, 77 now): one account in
            // eight is named by a passkey and buys in only through a session key.
            && all.pool_paid > 50,
        "{all:?}"
    );
    assert!(
        all.mined > 1_000 && all.tables_paid > 300 && all.tables_returned > 100,
        "{all:?}"
    );
    assert!(
        all.batches > 1_000 && all.bank_trades > 1_000 && all.days_paid > 300,
        "{all:?}"
    );
    assert!(
        all.instructed > 300 && all.last_batches > 100 && all.refused > 10_000,
        "{all:?}"
    );
    assert!(
        all.session_txs > 1_000 && all.session_refused > 1_000,
        "{all:?}"
    );
    assert!(all.owner_txs > 1_000 && all.many_owners > 1_000, "{all:?}");
    // Steps of the floor need a price held for two windows, which these scripts' small accounts
    // do not do: `properties_forward_scripts.rs` reaches them, with accounts that can.
    assert!(
        all.fwd_trades > 1_000
            && all.fwd_closes > 50
            && all.fwd_bank_trades > 1_000
            && all.fwd_settled > 100
            && all.fwd_paid > 100,
        "{all:?}"
    );
}

#[test]
fn genesis_is_the_first_block_of_the_design() {
    // GDD 9.1, D-304 + D-307 + D-497: of the one billion, 100M LP/Treasury/Bots
    // (40M EDGE house, 35M PERP house, 10M passive NDF AMM, 5M spot AMM liquidity in
    // RuleAccount::Liquidity, 5M rule-bound MM guard in RuleAccount::MarketMaker, 3M treasury
    // in RuleAccount::HeldBack, 2M bots in RuleAccount::Bots), 300M investors', 300M team's,
    // 150M loss-claim/community-play reserves, and 1M one-time starter faucet reserve in
    // RuleAccount::Faucet (PRRP-69: 100,000 × 10 MINE); the remaining 149M is mineable by work. No Ember exists.
    let m = 1_000_000 * mine_kernel::MINE;
    let s = State::genesis(settled()).unwrap();
    check_state(&s).unwrap();
    assert_eq!(total_mine(&s), 850 * m + 1_000_000 * mine_kernel::MINE);
    assert_eq!(
        s.rule_balance(mine_kernel::RuleAccount::Faucet),
        1_000_000 * mine_kernel::MINE
    );
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.biz_pools[&mine_kernel::PERP_BUSINESS_ID].backing, 0);
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::Liquidity), 0);
    assert_eq!(
        s.rule_balance(mine_kernel::RuleAccount::GraduationTreasury),
        80 * m
    );
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::MarketMaker), 5 * m);
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::HeldBack), 3 * m);
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::Bots), 2 * m);
    let spot_pools_gen: u128 = s.spot_pools.values().map(|p| p.mine_reserve).sum();
    assert_eq!(spot_pools_gen, 0);
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::LossClaim), 50 * m);
    assert_eq!(
        s.rule_balance(mine_kernel::RuleAccount::Season1Points),
        100 * m
    );
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::Investors), 300 * m);
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::Team), 300 * m);
    assert_eq!(total_embers(&s), 0);
    assert_eq!(
        (s.pool.mine, s.pool.embers, s.bank.embers, s.incentives),
        (0, 0, 0, 0)
    );
    assert_eq!(s.rule_balance(mine_kernel::RuleAccount::MarketReserve), m);
    // The maker's 7 million: 350,000 in the pot as the first pool's sets, the rest held.
    let f = &s.forward;
    assert_eq!(
        (f.maker + f.pot, f.pot, f.bank.mine, s.rewards),
        (
            7_000_000 * mine_kernel::MINE,
            350_000 * mine_kernel::MINE,
            1_000_000 * mine_kernel::MINE,
            1_000_000 * mine_kernel::MINE,
        )
    );
    assert!(s.accounts.values().all(|a| a.mine == 0 && a.embers == 0));
}

#[test]
fn genesis_with_the_ember_is_the_first_block_of_versions_before_0_9() {
    let s = State::genesis(Params::with_ember(mine_kernel::testkit::keys(), 1_000_000)).unwrap();
    check_state(&s).unwrap();
    assert_eq!(total_mine(&s), 140_000_000 * mine_kernel::MINE);
    assert_eq!(s.pool.mine, 100_000_000 * mine_kernel::MINE);
    assert_eq!(total_embers(&s), 200_000 * mine_kernel::EMBER);
    assert_eq!(
        (s.pool.embers, s.bank.embers, s.incentives),
        (
            100_000 * mine_kernel::EMBER,
            20_000 * mine_kernel::EMBER,
            80_000 * mine_kernel::EMBER
        )
    );
    assert_eq!(s.forward.contract, 0);
    assert!(s.accounts.values().all(|a| a.mine == 0 && a.embers == 0));
}
