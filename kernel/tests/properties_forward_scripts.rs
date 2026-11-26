//! The forward under scripts that reach what the general generator does not: accounts rich
//! enough to carry the price through steps of the floor, holding one side through a step and
//! then opening the other, closing in parts, claiming for themselves and for each other, the
//! bank, settlements and relistings. Every block passes `invariants::check_block` (`Chain`),
//! and no script may stop the kernel.
//!
//! The first finding of the review of 2026-11-13 was on exactly such a path (a Sell held
//! through a step, then a Buy): `the_scripts_reach_...` holds that these scripts walk it.

mod common;

use common::*;
use mine_kernel::invariants::total_mine;
use mine_kernel::{
    AccountId, Amount, BlockInputs, Effect, Params, RuleAccount, Side, TxBody, MINE,
};
use proptest::collection::vec;
use proptest::prelude::*;

const M: Amount = 1_000_000 * MINE;
const TRADERS: u8 = 4;

/// A staged forward that steps and settles inside a script: a day of an hour, a window of four
/// days, a contract of forty, the bank every three blocks.
fn params() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    p.full_crowd = 4;
    p.mining_daily_cap = 0;
    p.forward.day_ms = HOUR;
    p.forward.life_days = 40;
    p.forward.window_days = 4;
    p.forward.depth_days = 5;
    p.forward.bank_blocks = 3;
    p
}

/// What a script walked.
#[derive(Default, Debug)]
struct Walked {
    blocks: u32,
    trades: u32,
    closes: u32,
    paid: u32,
    steps: u32,
    settled: u32,
    refused: u32,
    faults: u32,
    /// Opens of one side by a position that had held only the other side through a step.
    other_side_after_a_step: u32,
}

fn play(data: &[u8]) -> Walked {
    let mut c = Chain::new(params());
    let traders: Vec<(AccountId, u32)> = (1..=TRADERS).map(|n| (u(n), 1)).collect();
    c.fund(&traders);
    for n in 1..=TRADERS {
        c.s.rule[RuleAccount::Team.index()] -= 6 * M;
        c.s.accounts.get_mut(&u(n)).unwrap().mine += 6 * M;
    }
    let total = total_mine(&c.s);
    let mut walked = Walked::default();
    let mut bytes = data.iter().copied();
    let mut next = || bytes.next();
    while let Some(op) = next() {
        let who = u(1 + next().unwrap_or(0) % TRADERS);
        let arg = next().unwrap_or(0);
        let side = if arg & 1 == 0 { Side::Buy } else { Side::Sell };
        let pos = c.s.positions.get(&who).copied();
        let mut dt = 200;
        let mut seed = [0u8; 32];
        let body = match op % 16 {
            0..=4 => {
                let mine = match arg >> 1 & 7 {
                    0 => MINE / 5,
                    1 => 10 * MINE,
                    2 => 1_000 * MINE,
                    3 => 50_000 * MINE,
                    4 | 5 => 400_000 * MINE,
                    _ => 1_500_000 * MINE,
                };
                // A position that held one side only through a step, opening the other.
                let f = &c.s.forward;
                if let Some(pos) = pos {
                    let stale = pos.contract == f.contract && f.open && pos.set > f.set;
                    let other = (pos.buy == 0 && side == Side::Buy)
                        || (pos.sell == 0 && side == Side::Sell);
                    if stale && other {
                        walked.other_side_after_a_step += 1;
                    }
                }
                Some(TxBody::FwdOpen {
                    side,
                    mine,
                    least: 0,
                })
            }
            5..=7 => pos.map(|pos| {
                let (side, has) = if pos.buy > 0 {
                    (Side::Buy, pos.buy)
                } else {
                    (Side::Sell, pos.sell)
                };
                let shares = match arg % 3 {
                    0 => has,
                    1 => has / 2 + 1,
                    _ => has / 10 + 1,
                };
                TxBody::FwdClose {
                    side,
                    shares: shares.min(has),
                    least: 0,
                }
            }),
            8 => Some(TxBody::FwdClaim),
            9 => Some(TxBody::FwdPayOut {
                account: u(1 + arg % TRADERS),
            }),
            10..=12 => {
                // The first block of the next day, or of a day a few on.
                let p = &c.s.params;
                let days = 1 + u64::from(arg % 3);
                dt = (c.s.forward.day + days) * p.forward.day_ms + p.genesis_ms - c.s.time_ms;
                None
            }
            13 => None,
            _ => {
                // A block with a draw: the bank trades if it is its block.
                seed[0] = arg;
                seed[16] = next().unwrap_or(1);
                seed[15] = arg.wrapping_mul(37) | 1;
                None
            }
        };
        let items = body.map(|body| c.tx(who, body)).into_iter().collect();
        let fx = c.apply(&BlockInputs {
            height: c.s.height + 1,
            time_ms: c.s.time_ms + dt,
            beacon: None,
            seed,
            items,
        });
        walked.blocks += 1;
        for e in &fx {
            match e {
                Effect::FwdTraded {
                    account: Some(_),
                    opened: true,
                    ..
                } => walked.trades += 1,
                Effect::FwdTraded {
                    account: Some(_),
                    opened: false,
                    ..
                } => walked.closes += 1,
                Effect::FwdPaid { .. } => walked.paid += 1,
                Effect::FwdStepped { .. } => walked.steps += 1,
                Effect::FwdSettled { .. } => walked.settled += 1,
                Effect::Refused { why, .. } => {
                    walked.refused += 1;
                    assert_ne!(
                        *why,
                        mine_kernel::Refusal::FwdFault,
                        "a sound state refused a step as a fault"
                    );
                }
                Effect::FwdFaulted { .. } => walked.faults += 1,
                _ => {}
            }
        }
        // No MINE is made or lost outside declared fee burns, whatever the script did.
        assert_eq!(total_mine(&c.s) + c.s.supply.burned, total);
    }
    // At the end everyone is paid what they are owed, and what the forward still owes for
    // steps is exactly nothing.
    for n in 1..=TRADERS {
        if c.s.positions.contains_key(&u(n)) {
            c.run(u(n), TxBody::FwdClaim);
        }
    }
    assert_eq!(c.s.forward.owed, 0);
    assert_eq!(
        walked.faults, 0,
        "a part of the clock could not be carried out on a sound state"
    );
    assert_eq!(total_mine(&c.s) + c.s.supply.burned, total);
    walked
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// Whatever rich accounts do to the forward, block by block: every invariant holds, nothing
    /// stops the kernel, no step of a sound state is refused as a fault, and MINE is conserved.
    #[test]
    fn the_forward_holds_under_any_script_of_rich_accounts(data in vec(any::<u8>(), 0..2_400)) {
        play(&data);
    }
}

/// The property is only worth its name if the scripts reach the paths that matter: steps of the
/// floor, settlements, and above all a position that held one side through a step and then
/// opened the other.
#[test]
fn the_scripts_reach_steps_settlements_and_the_other_side_after_a_step() {
    let mut all = Walked::default();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..300 {
        let data: Vec<u8> = (0..2_400)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let w = play(&data);
        all.blocks += w.blocks;
        all.trades += w.trades;
        all.closes += w.closes;
        all.paid += w.paid;
        all.steps += w.steps;
        all.settled += w.settled;
        all.refused += w.refused;
        all.other_side_after_a_step += w.other_side_after_a_step;
    }
    println!("{all:?}");
    assert!(
        all.trades > 20_000 && all.closes > 5_000 && all.paid > 1_000,
        "{all:?}"
    );
    assert!(all.steps > 100 && all.settled > 500, "{all:?}");
    assert!(all.other_side_after_a_step > 50, "{all:?}");
}
