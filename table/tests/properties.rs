//! Property tests of the table layer on the money kernel: random play never leaves a buy-in held
//! for ever, never leaves a table open, and never breaks the kernel's invariants.
mod common;
use common::*;
use mine_core::Action;
use mine_kernel::{Lobby, TxBody, MINE};
use mine_table::{Delay, Event, PlayCall};
use proptest::prelude::*;

const SPOTS: [&str; 6] = ["low", "high", "dozen-1", "dozen-2", "column-3", "nowhere"];

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]

    #[test]
    fn random_play_settles_every_heat_and_releases_every_buy_in(script in proptest::collection::vec(any::<u8>(), 3_000..6_000)) {
        let mut sim = Sim::new(24, |_| {});
        let total = |sim: &Sim| mine_kernel::invariants::total_mine(&sim.kernel);
        let start = total(&sim) + sim.kernel.supply.burned;
        let mut bytes = script.iter().copied();
        let mut next = move || bytes.next();
        let mut settled = 0u32;
        let mut seen = Vec::new();
        'script: loop {
            let mut sends = Vec::new();
            let Some(count) = next() else { break };
            for _ in 0..count % 6 {
                let (Some(kind), Some(who), Some(arg)) = (next(), next(), next()) else { break 'script };
                let key = user(who as u32 % 24);
                match kind % 10 {
                    0..=2 => sends.push(sim.enter(key, arg % 3)),
                    3 => sends.push(Send::Kernel(key, TxBody::Leave { lobby: Lobby { tier: arg % 3, room: 0 } })),
                    4..=6 => {
                        if let Some(table) = sim.tables.table_of(&key) {
                            sim.seq += 1;
                            let action = Action::new("bet").with_str("target", SPOTS[arg as usize % 6]).with_int("amount", 200 * (1 + arg as i64 % 4));
                            sends.push(Send::Play(key, PlayCall::Act { table, seq: sim.seq, action: action.to_json().canonical() }));
                        }
                    }
                    7 | 8 => {
                        if let Some(table) = sim.tables.table_of(&key) {
                            let round = sim.tables.table(table).unwrap().summary().get("round").and_then(|r| r.as_int()).unwrap() as u32;
                            sends.push(sim.open(key, table, round.saturating_sub((arg % 4 == 0) as u32)));
                        }
                    }
                    _ => {
                        if let Some((table, round, input)) = sim.tables.delays_wanted().into_iter().next() {
                            sends.push(Send::Delay(table, round, DELAY.eval(&input)));
                        }
                    }
                }
            }
            let dt = match next().unwrap_or(0) {
                0..=200 => 200,
                201..=240 => 2_000,
                241..=253 => 20_000,
                _ => 400,
            };
            let view = sim.view + 1 + u64::from(next().unwrap_or(0) % 16 == 0);
            seen.extend(sim.block_at_view(dt, view, sends));
        }
        // Whatever was left: every seat opens, every delay is answered, and time passes.
        for _ in 0..3_500 {
            let mut sends = Vec::new();
            for (table, round, input) in sim.tables.delays_wanted() {
                sends.push(Send::Delay(table, round, DELAY.eval(&input)));
            }
            let open: Vec<(u64, u32, Vec<mine_kernel::AccountId>)> = sim
                .tables
                .tables()
                .filter_map(|t| match t.stage {
                    mine_table::Stage::Opening { round, .. } => Some((t.id, round, t.seats.iter().map(|s| s.key).collect())),
                    _ => None,
                })
                .collect();
            for (table, round, keys) in open {
                for key in keys {
                    sends.push(sim.open(key, table, round));
                }
            }
            seen.extend(sim.block(200, sends));
            if sim.kernel.holds.is_empty() && sim.kernel.tables.is_empty() {
                break;
            }
        }
        for e in &seen {
            if let Event::Settled { split, .. } = e {
                settled += 1;
                // Each pool is a whole number of MINE, and the seats receive 98% of it less the
                // dust that sharing a place between tied seats leaves: under two units a seat,
                // which the kernel burns.
                let paid: u128 = split.iter().sum();
                let pool = (paid * 100).div_ceil(98).div_ceil(MINE) * MINE;
                let dust = pool * 98 / 100 - paid;
                prop_assert!(pool >= 2 * MINE && dust <= 2 * split.len() as u128, "paid {paid} of a pool of {pool}");
            }
        }
        prop_assert!(sim.kernel.holds.is_empty(), "a buy-in is still held: {:?}", sim.kernel.holds.keys().collect::<Vec<_>>());
        prop_assert!(sim.kernel.tables.is_empty());
        prop_assert_eq!(sim.tables.tables().count(), 0);
        prop_assert_eq!(sim.tables.leaf_keys().iter().filter(|k| k[0] == b'l' || k[0] == b't').count(), 0);
        // Nothing was made or lost: what exists and what was burned is what there was.
        prop_assert_eq!(total(&sim) + sim.kernel.supply.burned, start);
        prop_assert_eq!(sim.tables.stats.settled as u32, settled);
    }
}
