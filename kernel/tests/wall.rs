//! Invariant 5, the wall: nothing the table layer or a game returns can change a balance, except
//! by dividing the pool of its own table.
//!
//! Stated as a frame: take any reachable state with an open table, and apply two blocks to it that
//! differ only in one `Settle` (or `Fault`) for that table. The two results may differ in that
//! table, in the accounts behind its seats and where those accounts' own standing instructions
//! send winnings, in the burn, the places' pot, the stakers' revenue and the bots' account, and
//! in nothing else: no other account, table, held buy-in, stake, delegation, or the pool.

use mine_kernel::num::part;
use mine_kernel::testkit::{play, quick_params};
use mine_kernel::{apply, BlockInputs, Effect, Item, Payee, RuleAccount, State, TableInput};
use proptest::collection::vec;
use proptest::prelude::*;
use std::collections::BTreeSet;

/// What may differ between the run with the division and the run without it.
fn outside_the_wall(
    without: &State,
    with: &State,
    table: mine_kernel::TableId,
) -> Result<(), String> {
    let seated = &without.tables[&table];
    let mut touched = BTreeSet::new();
    let mut bots = false;
    for seat in &seated.seats {
        match seat.payee {
            Payee::Account(id) => {
                touched.insert(id);
            }
            Payee::Session(key) | Payee::Mandate(key) => {
                touched.insert(key);
                touched.insert(without.sessions[&key].owner);
            }
            Payee::Bots => bots = true,
        }
    }
    // An account's own instruction may send part of its winnings on (GDD 9.13, an allowance).
    for id in touched.clone() {
        if let Some(to) = without
            .accounts
            .get(&id)
            .and_then(|a| a.instructions.win_send_to)
        {
            touched.insert(to);
        }
    }
    for id in without.accounts.keys().chain(with.accounts.keys()) {
        if !touched.contains(id) && without.accounts.get(id) != with.accounts.get(id) {
            return Err(format!("account {id:?} changed"));
        }
    }
    for id in without.stakes.keys().chain(with.stakes.keys()) {
        if !touched.contains(id) && without.stakes.get(id) != with.stakes.get(id) {
            return Err(format!("stake of {id:?} changed"));
        }
    }
    for key in without.sessions.keys().chain(with.sessions.keys()) {
        if !touched.contains(key) && without.sessions.get(key) != with.sessions.get(key) {
            return Err(format!("delegation {key:?} changed"));
        }
    }
    for (id, other) in &without.tables {
        if *id != table && with.tables.get(id) != Some(other) {
            return Err(format!("table {id:?} changed"));
        }
    }
    if with.tables.len() + 1 != without.tables.len() || without.holds != with.holds {
        return Err("tables or held buy-ins changed".into());
    }
    for account in RuleAccount::ALL {
        let may = account == RuleAccount::Places || (bots && account == RuleAccount::Bots);
        if !may && without.rule_balance(account) != with.rule_balance(account) {
            return Err(format!("{account:?} changed"));
        }
    }
    if without.pool != with.pool
        || without.bank != with.bank
        || without.incentives != with.incentives
    {
        return Err("the pool, the bank or the unpaid Embers changed".into());
    }
    if without.supply.mined != with.supply.mined
        || without.supply.embers_destroyed != with.supply.embers_destroyed
    {
        return Err("mining or the Embers changed".into());
    }
    if without.waiting != with.waiting
        || without.suspended != with.suspended
            && with.suspended.len() != without.suspended.len() + 1
    {
        return Err("waiting swaps or suspensions changed".into());
    }
    Ok(())
}

/// Runs the frame check at up to forty states along one script. Returns how many it checked.
fn frame_checks(data: &[u8], pick: u16, fault: bool) -> Result<u32, String> {
    let mut checked = 0u32;
    let mut failed = None;
    let played = play(quick_params(), data, 3_000, |before, _, _, _| {
        if before.tables.is_empty() || failed.is_some() || checked >= 40 {
            return;
        }
        // `Settle`/`Fault` resolve only refundable tables; a non-refundable table's (poker's)
        // way out is `SettlePot`, emitted by its own resolution — not a driver input here.
        let refundable: Vec<_> = before
            .tables
            .iter()
            .filter(|(_, t)| t.refundable)
            .collect();
        if refundable.is_empty() {
            return;
        }
        let (id, table) = refundable[pick as usize % refundable.len()];
        let p = &before.params;
        let payable = table.pool
            - part(table.pool, p.rake_burn_bps)
            - part(table.pool, p.rake_places_bps)
            - part(table.pool, p.rake_stakers_bps);
        // Everything to one seat: the most lopsided division the table layer could make.
        let mut split = vec![0; table.seats.len()];
        split[pick as usize % table.seats.len()] = payable;
        let input = if fault {
            TableInput::Fault {
                table: *id,
                standings: Some(split),
            }
        } else {
            TableInput::Settle { table: *id, split }
        };
        let quiet = BlockInputs {
            height: before.height + 1,
            time_ms: before.time_ms,
            beacon: None,
            seed: [0; 32],
            items: vec![],
        };
        let loud = BlockInputs {
            items: vec![Item::Table(input)],
            ..quiet.clone()
        };
        let (without, effects_without) = apply(before, &quiet);
        let (with, effects_with) = apply(before, &loud);
        // A batch or a day's payment in the same block moves other accounts by their own
        // rules; the frame is stated on blocks where the division is all that happens.
        let busy = |fx: &[Effect]| {
            fx.iter().any(|e| {
                matches!(
                    e,
                    Effect::BatchCleared { .. }
                        | Effect::DayPaid { .. }
                        | Effect::TableReturned { .. }
                )
            })
        };
        if busy(&effects_without) || busy(&effects_with) {
            return;
        }
        if !effects_with
            .iter()
            .any(|e| matches!(e, Effect::TablePaid { .. }))
        {
            failed = Some(format!("an exact division was refused: {effects_with:?}"));
            return;
        }
        checked += 1;
        if let Err(why) = outside_the_wall(&without, &with, *id) {
            failed = Some(why);
        }
    });
    played.map_err(|f| format!("{f:?}"))?;
    match failed {
        Some(why) => Err(why),
        None => Ok(checked),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, failure_persistence: None,
        ..ProptestConfig::default() })]

    #[test]
    fn a_division_changes_only_its_own_table(data in vec(any::<u8>(), 0..30_000), pick in any::<u16>(), fault in any::<bool>()) {
        let checked = frame_checks(&data, pick, fault);
        prop_assert!(checked.is_ok(), "{:?}", checked);
    }
}

/// The property above is empty if no script ever has an open table to divide. This counts.
#[test]
fn the_frame_is_checked_at_many_states() {
    let (mut seed, mut checked) = (0x243f6a8885a308d3u64, 0);
    for round in 0..120u16 {
        let data: Vec<u8> = (0..40_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        checked += frame_checks(&data, round.wrapping_mul(7919), round % 3 == 0).unwrap();
    }
    println!("frame checked at {checked} states");
    assert!(checked > 500, "only {checked} states had a table to divide");
}

/// The wall is first of all a matter of types: what the table layer can hand the kernel names a
/// table and amounts by seat, and has no field that could hold an account to pay. This test fails
/// to compile if `TableInput::Settle` grows one.
#[test]
fn a_division_cannot_name_an_account() {
    let input = TableInput::Settle {
        table: mine_kernel::TableId(1),
        split: vec![1, 2, 3],
    };
    let TableInput::Settle { table: _, split } = input else {
        unreachable!()
    };
    let _: Vec<u128> = split;
}
