//! The invariants of mining, over random hours.
//!
//! - A share cannot be earned without the work.
//! - Splitting work across accounts gains nothing, and costs the work again.
//! - No hour credits more than the schedule allows; each minute's pool is divided
//!   equally; a minute nobody mined mints nothing; the treasury is credited the same.
//!   (Invariants 2, 3 and 15 of GDD 10.7.)
//!
//! "Claiming more than was done expects less" is computed exactly in `src/odds.rs`, and
//! "the same input never serves two accounts" is in `src/piece.rs`; this file also checks
//! the latter through the whole machine.

mod common;

use std::collections::BTreeMap;

use common::*;
use draupnir_mining::entropy::hash::tagged;
use draupnir_mining::miner::HourWork;
use draupnir_mining::params::MINE;
use draupnir_mining::piece;
use draupnir_mining::schedule;
use draupnir_mining::state::MiningError;
use proptest::prelude::*;

/// What one account does in an hour: the minutes it really works, and the minutes it
/// marks without working, filling their leaves with something else.
#[derive(Clone, Debug)]
struct Plan {
    done: Vec<u8>,
    faked: Vec<u8>,
    /// What a faked leaf holds: 0 a piece done on an unrelated input, 1 another
    /// account's true output for that minute, 2 this account's true output for another
    /// minute.
    fake_kind: u8,
    /// Whether it sends its check at all.
    answers: bool,
}

fn plan() -> impl Strategy<Value = Plan> {
    (
        prop::collection::vec(any::<bool>(), 60),
        prop::collection::vec(0u8..4, 60),
        0u8..3,
        prop::bool::weighted(0.9),
    )
        .prop_map(|(work, fake, fake_kind, answers)| {
            let mut done = Vec::new();
            let mut faked = Vec::new();
            for m in 0..60u8 {
                if work[m as usize] {
                    done.push(m);
                } else if fake[m as usize] == 0 {
                    faked.push(m);
                }
            }
            Plan {
                done,
                faked,
                fake_kind,
                answers,
            }
        })
}

/// The device of an account following a plan: true outputs where it worked, something
/// else where it only marked.
fn device(w: &World, i: u32, plan: &Plan) -> HourWork {
    let who = account(i);
    let mut work = w.work(&who, 0, &plan.done);
    for &m in &plan.faked {
        let stand_in = match plan.fake_kind {
            0 => tagged("test/unrelated", &[&i.to_be_bytes(), &[m]]),
            1 => w.m.piece_input(m as u64, &account(i + 1000)).unwrap(),
            _ => w.m.piece_input(((m + 1) % 60) as u64, &who).unwrap(),
        };
        work.record(m, piece::work(&stand_in, PIECE));
    }
    work
}

/// The best check a device can send: for each picked minute, the proof of whatever it
/// really computed for that leaf.
fn best_answer(w: &World, i: u32, plan: &Plan, work: &HourWork) -> Result<(), MiningError> {
    let who = account(i);
    let lot = w.m.lot_of(0, &who).expect("the beacon has landed");
    let check = work
        .answer(&lot, |m| {
            let input = if plan.done.contains(&m) {
                w.m.piece_input(m as u64, &who).unwrap()
            } else {
                match plan.fake_kind {
                    0 => tagged("test/unrelated", &[&i.to_be_bytes(), &[m]]),
                    1 => w.m.piece_input(m as u64, &account(i + 1000)).unwrap(),
                    _ => w.m.piece_input(((m + 1) % 60) as u64, &who).unwrap(),
                }
            };
            piece::work_with_proof(&input, PIECE, 1 << 16)
        })
        .expect("every marked leaf holds something");
    let mut m = w.m.clone();
    m.check(&who, &check)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// An hour of up to six accounts, honest and not. Whoever is paid did the pieces its
    /// lot picked; whoever marked a minute it did not do and was asked for it is paid
    /// nothing; and the money adds up.
    #[test]
    fn a_share_is_not_earned_without_the_work(plans in prop::collection::vec(plan(), 1..6)) {
        let mut w = World::new(params());
        w.to_minute(59);
        let mut devices = Vec::new();
        for (i, plan) in plans.iter().enumerate() {
            let work = device(&w, i as u32, plan);
            if let Some(claim) = work.claim(entropy(i as u64)) {
                w.m.claim(&account(i as u32), &claim).unwrap();
                devices.push((i as u32, plan.clone(), work));
            }
        }
        w.to_minute(120);
        w.land_beacon();

        let mut proven: BTreeMap<u32, &Plan> = BTreeMap::new();
        for (i, plan, work) in &devices {
            let lot = w.m.lot_of(0, &account(*i)).unwrap();
            let asked_for_a_fake = lot.iter().any(|m| plan.faked.contains(m));
            let result = best_answer(&w, *i, plan, work);
            if asked_for_a_fake {
                // The work was not done, and nothing it can send is accepted.
                prop_assert_eq!(result, Err(MiningError::BadProof));
            } else {
                prop_assert_eq!(result, Ok(()));
                if plan.answers {
                    let who = account(*i);
                    let check = w.answer(&who, work);
                    // Its lot fell on true pieces only, so the honest answer serves.
                    w.m.check(&who, &check.unwrap()).unwrap();
                    proven.insert(*i, plan);
                }
            }
        }
        w.to_minute(180);

        // What each proven account marked, true or not, is what it is paid for: the lot
        // is the only check there is.
        let pool = schedule::minute_pool(w.m.params(), 0);
        let marked = |p: &Plan, m: u8| p.done.contains(&m) || p.faked.contains(&m);
        let mut expected_total = 0u128;
        for (i, plan) in &proven {
            let mut due = 0u128;
            for m in 0..60u8 {
                if marked(plan, m) {
                    let miners = proven.values().filter(|p| marked(p, m)).count() as u64;
                    due += schedule::share(pool, miners);
                }
            }
            prop_assert_eq!(w.credit_of(0, &account(*i)), due);
            expected_total += due;
        }
        let (credits, mined, treasury, voided) = w.credited(0).unwrap();
        // Nobody else is paid; the treasury gets the same; the count of voided claims is
        // everyone who claimed and was not proven.
        prop_assert_eq!(credits.len(), proven.len());
        prop_assert_eq!(mined, expected_total);
        prop_assert_eq!(treasury, mined);
        prop_assert_eq!(voided as usize, devices.len() - proven.len());
        // Invariant 2: at most the schedule's amount, in sixty equal parts, and nothing
        // for a minute with no valid claim.
        prop_assert!(mined <= schedule::hour_pool(w.m.params(), 0));
        for m in 0..60u8 {
            let miners = proven.values().filter(|p| marked(p, m)).count() as u128;
            prop_assert!(schedule::share(pool, miners as u64) * miners <= pool);
        }
        let mined_minutes = (0..60u8).filter(|&m| proven.values().any(|p| marked(p, m))).count() as u128;
        prop_assert!(mined <= mined_minutes * pool);
        prop_assert!(mined + 6 * mined_minutes >= mined_minutes * pool, "only dust is lost");
        prop_assert_eq!(w.m.mined(), mined);
    }

    /// One owner does the same minutes with `k` accounts beside `others` honest ones. Its
    /// MINE for each piece of work never rises with `k`, and its total never reaches `k`
    /// times what one account earns: every account costs its own work, and each one more
    /// thins the share of the rest.
    #[test]
    fn splitting_across_accounts_gains_nothing_and_costs_the_work_again(
        minutes in prop::collection::btree_set(0u8..60, 1..12),
        others in 0u32..4,
        k in 2u32..5,
    ) {
        let minutes: Vec<u8> = minutes.into_iter().collect();
        let owner_total = |accounts: u32| {
            let mut w = World::new(params());
            w.to_minute(59);
            let mut works = Vec::new();
            for i in 0..others {
                works.push((1000 + i, w.mine(&account(1000 + i), 0, &minutes)));
            }
            for i in 0..accounts {
                works.push((i, w.mine(&account(i), 0, &minutes)));
            }
            w.to_minute(120);
            w.land_beacon();
            for (i, work) in &works {
                w.prove(&account(*i), work).unwrap();
            }
            w.to_minute(180);
            (0..accounts).map(|i| w.credit_of(0, &account(i))).sum::<u128>()
        };
        let one = owner_total(1);
        let many = owner_total(k);
        let pieces = minutes.len() as u128;
        // Work done: `pieces` with one account, `k * pieces` with k. MINE for each piece:
        prop_assert!(many / (k as u128 * pieces) <= one / pieces);
        // Exactly: pool / (others + k) against pool / (others + 1) for each minute.
        let pool = 250 * MINE;
        prop_assert_eq!(one, pieces * (pool / (others as u128 + 1)));
        prop_assert_eq!(many, pieces * k as u128 * (pool / (others + k) as u128));
        prop_assert!(many < k as u128 * one, "k accounts earn less than k times one account");
    }

    /// The owner's second account cannot use the first one's work: the same outputs
    /// claimed for another account are refused at the check.
    #[test]
    fn one_piece_of_work_never_serves_two_accounts(minutes in prop::collection::btree_set(0u8..60, 1..10)) {
        let minutes: Vec<u8> = minutes.into_iter().collect();
        let mut w = World::new(params());
        w.to_minute(59);
        let (first, second) = (account(1), account(2));
        let work = w.mine(&first, 0, &minutes);
        // The second account claims the very same outputs.
        w.m.claim(&second, &work.claim(entropy(2)).unwrap()).unwrap();
        w.to_minute(120);
        w.land_beacon();
        prop_assert_eq!(w.prove(&first, &work), Ok(()));
        // Whatever it sends, the outputs are not its pieces. With the first account's
        // proofs:
        let lot = w.m.lot_of(0, &second).unwrap();
        let copied = work.answer(&lot, |m| {
            piece::work_with_proof(&w.m.piece_input(m as u64, &first).unwrap(), PIECE, 1 << 16)
        }).unwrap();
        prop_assert_eq!(w.m.check(&second, &copied), Err(MiningError::BadProof));
        // And with honest proofs of its own pieces, which are not what it committed to:
        prop_assert_eq!(w.prove(&second, &work), Err(MiningError::WrongPieces));
        w.to_minute(180);
        prop_assert_eq!(w.credit_of(0, &second), 0);
        prop_assert_eq!(w.credit_of(0, &first), minutes.len() as u128 * 250 * MINE);
    }

    /// Over many hours of random mining the mined total is the sum of what was credited,
    /// stays under the schedule, and every account is paid at most one share a minute.
    #[test]
    fn the_mined_total_follows_the_schedule(
        hours in prop::collection::vec(prop::collection::vec(prop::collection::btree_set(0u8..60, 0..6), 0..4), 1..5),
    ) {
        let mut w = World::new(draupnir_mining::params::Params { halving_hours: 2, ..params() });
        let mut pending: Vec<(u64, u32, HourWork)> = Vec::new();
        for (h, accounts) in hours.iter().enumerate() {
            let h = h as u64;
            w.to_minute(h * 60 + 59);
            for (i, minutes) in accounts.iter().enumerate() {
                let minutes: Vec<u8> = minutes.iter().copied().collect();
                if !minutes.is_empty() {
                    pending.push((h, i as u32, w.mine(&account(i as u32), h, &minutes)));
                }
            }
        }
        let last = hours.len() as u64 + 3;
        for h in hours.len() as u64..=last {
            w.to_minute(h * 60);
            while w.m.beacon_due().is_some() {
                w.land_beacon();
            }
            for (hour, i, work) in &pending {
                if w.m.lot_of(*hour, &account(*i)).is_some() {
                    let _ = w.prove(&account(*i), work);
                }
            }
        }
        let mut total = 0u128;
        for h in 0..hours.len() as u64 {
            let (credits, mined, treasury, voided) = w.credited(h).expect("every hour is credited");
            prop_assert_eq!(voided, 0);
            prop_assert_eq!(treasury, mined);
            prop_assert!(mined <= schedule::hour_pool(w.m.params(), h));
            let pool = schedule::minute_pool(w.m.params(), h);
            for (who, amount) in &credits {
                let (_, _, work) = pending.iter().find(|(hh, i, _)| *hh == h && account(*i) == *who).unwrap();
                prop_assert!(*amount <= work.done() as u128 * pool, "at most one share a minute");
            }
            total += mined;
        }
        prop_assert_eq!(w.m.mined(), total);
        prop_assert!(total <= schedule::cap(w.m.params()));
    }
}
