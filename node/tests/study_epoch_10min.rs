//! Node-level verification and `--release` benchmark comparing 10-minute, 20-minute,
//! and 60-minute mining epochs (`docs/build/MINE-EPOCH-STUDY.md`).
//!
//! Run unit test:
//!   cargo test -p mine-node --test study_epoch_10min
//! Run real scale benchmark (host `g`, release):
//!   cargo test --release -p mine-node --test study_epoch_10min -- --ignored --nocapture

use commonware_cryptography::{ed25519, Signer as _};
use draupnir_mining::{entropy::beacon, miner::HourWork, minute, piece};
use mine_kernel::{AccountId, Effect, Params};
use mine_node::{
    describe::NodeRules,
    exec::{Chain, Note, Unchecked},
    local::Local,
    mining::{Clock, Opened},
    sim::{Sim, TxOnly},
    types::{key_of, Block, Call, Tx},
};
use std::time::Instant;

const TEST_PIECE: u64 = 136;
const TEST_BEACON: u64 = 150;
const MINUTE_MS: u64 = 60_000;

fn build_sim(
    players: usize,
    epoch_minutes: u32,
    checks: u32,
    piece_sq: u64,
    beacon_sq: u64,
) -> Sim {
    let local = Local {
        validators: 4,
        players,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    };
    let mut genesis = local.genesis();
    let keys = genesis.params.keys.clone();
    let mut p = match epoch_minutes {
        10 => Params::settled_10min(keys, local.start_ms - 5 * 600_000),
        20 => Params::settled(keys, local.start_ms - 5 * 1_200_000),
        60 => Params::settled_hourly(keys, local.start_ms - 5 * 3_600_000),
        other => panic!("unsupported profile {other}"),
    };
    // Preserve Local's staged forward alignment; clear hourly bootstrap items since
    // tests and benchmarks create fresh accounts via live claims/checks.
    p.forward = genesis.params.forward;
    genesis.params = p;
    genesis.bootstrap.clear();
    let mut n = match epoch_minutes {
        10 => NodeRules::settled_10min(),
        20 => NodeRules::settled(),
        60 => NodeRules::settled_hourly(),
        _ => unreachable!(),
    };
    n.checks = checks;
    n.piece_squarings = piece_sq;
    n.beacon_squarings = beacon_sq;
    genesis.node = n;
    let chain = genesis.build().expect("genesis builds");
    Sim::on(local, chain)
}

#[test]
fn ten_min_epoch_full_lifecycle_with_checks_2_and_verified_state_roots() {
    let mut sim = build_sim(20, 10, 2, TEST_PIECE, TEST_BEACON);
    sim.check_root = true;

    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let clock = Clock::of(&sim.chain.kernel.params);
    assert_eq!(clock.minutes, 10);
    assert_eq!(clock.credit_after, 2);
    assert_eq!(sim.chain.config.node.checks, 2);
    assert_eq!(sim.chain.config.node.proving_ms, 5 * MINUTE_MS);

    let chain_id = sim.chain.config.chain_id;
    sim.block(1_000, Vec::new());
    let ep0 = clock.hour_at(sim.time_ms);

    let mut works: Vec<HourWork> = keys.iter().map(|_| HourWork::new(ep0)).collect();
    // Mine all 10 minutes of epoch ep0 (3 honest miners + 1 cheater who skips minute 9).
    for m in 0..10u64 {
        let minute = ep0 * 10 + m;
        let cur = clock.minute_at(sim.time_ms);
        if cur < minute {
            let dt = clock.end_of(minute - 1) + 5_000 - sim.time_ms;
            sim.block(dt, Vec::new());
        }
        let opened: Opened = sim.chain.mining.opened[&minute];
        let mut calls = Vec::new();
        for (idx, key) in keys.iter().enumerate() {
            let acct = key_of(&key.public_key());
            let input = piece::input(&chain_id, &opened.seed, &opened.beacon, minute, &acct);
            let commitment = if idx == 3 && m == 9 {
                // Cheater commits to garbage on minute 9.
                [0xAAu8; 32]
            } else {
                let res = piece::work(&input, TEST_PIECE);
                works[idx].record(m as u8, res);
                minute::commitment(&res)
            };
            calls.push((key, Call::Claim { minute, commitment }));
        }
        let txs = sim.sign(calls);
        let out = sim.block(200, txs);
        assert!(out.receipts.iter().all(|r| r.ok));
    }

    // Close minute 9 (+5s grace): epoch ep0 claims close and beacon becomes due.
    let dt = clock.end_of(ep0 * 10 + 9) + 5_000 - sim.time_ms;
    sim.block(dt, Vec::new());
    let due = sim
        .chain
        .mining
        .due(&chain_id)
        .expect("beacon due at 10m05s");
    assert_eq!(due.hour, ep0);

    // Land beacon 90 seconds after close (realistic 36M Rust beacon delay).
    let made = beacon::compute(&due.seed, TEST_BEACON, 1 << 16);
    let btx = sim.sign(vec![(
        &keys[0],
        Call::Beacon {
            hour: due.hour,
            output: Box::new(made.y),
            proof: Box::new(made.proof),
        },
    )]);
    let out = sim.block(90_000, btx);
    assert!(out.receipts[0].ok);

    // Honest miners 0..3 answer their lot of 2 minutes!
    let mut answer_calls = Vec::new();
    for (idx, key) in keys[0..3].iter().enumerate() {
        let acct = key_of(&key.public_key());
        let lot = sim
            .chain
            .mining
            .lot_of(&sim.chain.config.node, ep0, &acct)
            .expect("lot drawn");
        assert_eq!(lot.len(), 2, "10-min profile picks exactly 2 checks");
        let proven = works[idx]
            .prove_lot(&lot, |m_in_ep| {
                let minute = ep0 * 10 + m_in_ep as u64;
                let opened = sim.chain.mining.opened[&minute];
                let input = piece::input(&chain_id, &opened.seed, &opened.beacon, minute, &acct);
                piece::work_with_proof(&input, TEST_PIECE, 1 << 16)
            })
            .expect("honest miner proves lot");
        answer_calls.push((
            key,
            Call::Answer {
                hour: ep0,
                account: acct,
                proven,
            },
        ));
    }
    let ans_txs = sim.sign(answer_calls);
    let ans_bytes = ans_txs[0].encode().len();
    assert!(
        ans_bytes <= 1_200,
        "2-proof answer should be <= 1,200 bytes (got {ans_bytes})"
    );
    let out = sim.block(10_000, ans_txs);
    assert!(out.receipts.iter().all(|r| r.ok));

    // At epoch ep0 + 1 + 5 min (before ep0 + 2 = 20 min), ep0 is NOT final yet (`credit_after=2`).
    let mid_t = sim.chain.kernel.params.genesis_ms + (ep0 + 1) * 10 * MINUTE_MS + 7 * MINUTE_MS;
    if mid_t > sim.time_ms {
        let out = sim.block(mid_t - sim.time_ms, Vec::new());
        assert!(
            !out.notes
                .iter()
                .any(|n| matches!(n, Note::Kernel(Effect::Mined { epoch, .. }) if *epoch == ep0)),
            "must not finalize before credit_after_epochs"
        );
    }

    // At epoch ep0 + 2 (exactly 10 minutes after epoch end, 20 min after epoch start), ep0 finalizes!
    let fin_t = sim.chain.kernel.params.genesis_ms + (ep0 + 2) * 10 * MINUTE_MS;
    let out = sim.block(fin_t - sim.time_ms, Vec::new());
    let denom = 4u128.max(u128::from(sim.chain.kernel.params.full_crowd));
    let p = &sim.chain.kernel.params;
    let per_min_cap = if p.mining_daily_cap > 0 {
        p.mining_daily_cap / (u128::from(p.day_epochs) * u128::from(p.minutes))
    } else {
        u128::MAX
    };
    let expected_each_miner = 10 * (p.minute_pool(ep0) / denom).min(per_min_cap);
    assert!(out.notes.iter().any(|n| matches!(
        n,
        Note::Kernel(Effect::Mined {
            epoch,
            miners,
            ..
        }) if *epoch == ep0 && *miners == 3 * expected_each_miner
    )));
    for key in &keys[0..3] {
        let id = AccountId(key_of(&key.public_key()));
        assert_eq!(sim.chain.kernel.accounts[&id].checked, expected_each_miner);
        assert_eq!(sim.chain.kernel.accounts[&id].mine, expected_each_miner);
    }
    // Cheater (who didn't answer) was voided and holds 0 mined MINE.
    let cheater_id = AccountId(key_of(&keys[3].public_key()));
    assert_eq!(
        sim.chain
            .kernel
            .accounts
            .get(&cheater_id)
            .map_or(0, |a| a.mine),
        0
    );
}

#[test]
fn twenty_min_default_full_lifecycle_with_checks_2_and_verified_state_roots() {
    let mut sim = build_sim(20, 20, 2, TEST_PIECE, TEST_BEACON);
    sim.check_root = true;

    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let clock = Clock::of(&sim.chain.kernel.params);
    assert_eq!(clock.minutes, 20);
    assert_eq!(clock.credit_after, 2);
    assert_eq!(sim.chain.config.node.checks, 2);
    assert_eq!(sim.chain.config.node.proving_ms, 10 * MINUTE_MS);
    assert_eq!(sim.chain.config.node.answers_per_block, 24);
    assert_eq!(sim.chain.kernel.params.house.hour_ms, 3_600_000);
    assert_eq!(sim.chain.kernel.params.fleet_stop_days, 30);

    let chain_id = sim.chain.config.chain_id;
    sim.block(1_000, Vec::new());
    let ep0 = clock.hour_at(sim.time_ms);

    let mut works: Vec<HourWork> = keys.iter().map(|_| HourWork::new(ep0)).collect();
    // Mine all 20 minutes of settled epoch ep0 (3 honest miners + 1 cheater who skips minute 19).
    for m in 0..20u64 {
        let minute = ep0 * 20 + m;
        let cur = clock.minute_at(sim.time_ms);
        if cur < minute {
            let dt = clock.end_of(minute - 1) + 5_000 - sim.time_ms;
            sim.block(dt, Vec::new());
        }
        let opened: Opened = sim.chain.mining.opened[&minute];
        let mut calls = Vec::new();
        for (idx, key) in keys.iter().enumerate() {
            let acct = key_of(&key.public_key());
            let input = piece::input(&chain_id, &opened.seed, &opened.beacon, minute, &acct);
            let commitment = if idx == 3 && m == 19 {
                [0xBBu8; 32]
            } else {
                let res = piece::work(&input, TEST_PIECE);
                works[idx].record(m as u8, res);
                minute::commitment(&res)
            };
            calls.push((key, Call::Claim { minute, commitment }));
        }
        let txs = sim.sign(calls);
        let out = sim.block(200, txs);
        assert!(out.receipts.iter().all(|r| r.ok));
    }

    // Close minute 19 (+5s grace): beacon becomes due at 20m05s.
    let dt = clock.end_of(ep0 * 20 + 19) + 5_000 - sim.time_ms;
    sim.block(dt, Vec::new());
    let due = sim
        .chain
        .mining
        .due(&chain_id)
        .expect("beacon due at 20m05s");
    assert_eq!(due.hour, ep0);

    let made = beacon::compute(&due.seed, TEST_BEACON, 1 << 16);
    let btx = sim.sign(vec![(
        &keys[0],
        Call::Beacon {
            hour: due.hour,
            output: Box::new(made.y),
            proof: Box::new(made.proof),
        },
    )]);
    assert!(sim.block(90_000, btx).receipts[0].ok);

    // Honest miners 0..3 answer their lot of 2 minutes.
    let mut answer_calls = Vec::new();
    for (idx, key) in keys[0..3].iter().enumerate() {
        let acct = key_of(&key.public_key());
        let lot = sim
            .chain
            .mining
            .lot_of(&sim.chain.config.node, ep0, &acct)
            .expect("lot drawn");
        assert_eq!(
            lot.len(),
            2,
            "20-min settled default picks exactly 2 checks"
        );
        let proven = works[idx]
            .prove_lot(&lot, |m_in_ep| {
                let minute = ep0 * 20 + m_in_ep as u64;
                let opened = sim.chain.mining.opened[&minute];
                let input = piece::input(&chain_id, &opened.seed, &opened.beacon, minute, &acct);
                piece::work_with_proof(&input, TEST_PIECE, 1 << 16)
            })
            .expect("honest miner proves lot");
        answer_calls.push((
            key,
            Call::Answer {
                hour: ep0,
                account: acct,
                proven,
            },
        ));
    }
    let ans_txs = sim.sign(answer_calls);
    assert!(sim.block(10_000, ans_txs).receipts.iter().all(|r| r.ok));

    // At ep0 + 2 (40 min from epoch start, 20 min after epoch end), ep0 finalizes!
    let fin_t = sim.chain.kernel.params.genesis_ms + (ep0 + 2) * 20 * MINUTE_MS;
    let out = sim.block(fin_t - sim.time_ms, Vec::new());
    let denom = 4u128.max(u128::from(sim.chain.kernel.params.full_crowd));
    let p = &sim.chain.kernel.params;
    let per_min_cap = if p.mining_daily_cap > 0 {
        p.mining_daily_cap / (u128::from(p.day_epochs) * u128::from(p.minutes))
    } else {
        u128::MAX
    };
    let expected_each_miner = 20 * (p.minute_pool(ep0) / denom).min(per_min_cap);
    assert!(out.notes.iter().any(|n| matches!(
        n,
        Note::Kernel(Effect::Mined {
            epoch,
            miners,
            ..
        }) if *epoch == ep0 && *miners == 3 * expected_each_miner
    )));
    for key in &keys[0..3] {
        let id = AccountId(key_of(&key.public_key()));
        assert_eq!(sim.chain.kernel.accounts[&id].checked, expected_each_miner);
        assert_eq!(sim.chain.kernel.accounts[&id].mine, expected_each_miner);
    }
    let cheater_id = AccountId(key_of(&keys[3].public_key()));
    assert_eq!(
        sim.chain
            .kernel
            .accounts
            .get(&cheater_id)
            .map_or(0, |a| a.mine),
        0
    );
}

fn execute_ms(chain: &Chain, block: &Block, signatures: bool) -> f64 {
    (0..3)
        .map(|_| {
            let began = Instant::now();
            let done = if signatures {
                chain.execute(block, &TxOnly(chain.config.chain_id))
            } else {
                chain.execute(block, &Unchecked)
            };
            let took = began.elapsed().as_secs_f64() * 1e3;
            assert!(done.is_ok());
            took
        })
        .fold(f64::MAX, f64::min)
}

fn timed(sim: &mut Sim, dt: u64, txs: Vec<Tx>) -> (f64, f64) {
    let (block, _, outcome) = sim.build(dt, 1, txs.clone()).expect("valid block");
    assert!(outcome.receipts.iter().all(|r| r.ok), "call refused");
    let times = (
        execute_ms(&sim.chain, &block, false),
        execute_ms(&sim.chain, &block, true),
    );
    sim.try_block(dt, 1, txs).expect("valid block");
    times
}

fn bench_profile(accounts: usize, epoch_minutes: u32, checks: u32) {
    let mut sim = build_sim(accounts + 100, epoch_minutes, checks, 2_000, 2_000);
    sim.check_kernel = false;
    sim.chain.config = std::sync::Arc::new({
        let mut c = (*sim.chain.config).clone();
        c.node.claims_per_block = 100_000;
        c.node.claims_per_minute = 100_000;
        c.node.newcomer_claims_per_minute = 100_000;
        c.node.answers_per_block = 1_000;
        c
    });
    let keys: Vec<ed25519::PrivateKey> = (100..100 + accounts)
        .map(|i| sim.local.player_key(i))
        .collect();
    let clock = Clock::of(&sim.chain.kernel.params);
    let chain_id = sim.chain.config.chain_id;

    sim.block(1_000, Vec::new());
    let ep = clock.hour_at(sim.time_ms);

    let mut minute_close_ms = Vec::new();
    for m in 0..clock.minutes {
        let minute = ep * clock.minutes + m;
        if clock.minute_at(sim.time_ms) < minute {
            let dt = clock.end_of(minute - 1) + 5_000 - sim.time_ms;
            let (alone, _) = timed(&mut sim, dt, Vec::new());
            minute_close_ms.push(alone);
        }
        let txs: Vec<Tx> = keys
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let mut commitment = [0u8; 32];
                commitment[..8].copy_from_slice(&(i as u64 ^ (minute << 32)).to_be_bytes());
                Tx::sign(&chain_id, key, 0, Call::Claim { minute, commitment })
            })
            .collect();
        for chunk in txs.chunks(2_000) {
            let out = sim.try_block(200, 1, chunk.to_vec()).expect("claims valid");
            assert!(
                out.receipts.iter().all(|r| r.ok),
                "claim refused: {:?}",
                out.receipts.iter().find(|r| !r.ok)
            );
        }
    }

    let dt = clock.end_of(ep * clock.minutes + clock.minutes - 1) + 5_000 - sim.time_ms;
    let (epoch_close_ms, _) = timed(&mut sim, dt, Vec::new());

    // Measure peak live state right after epoch closes (1 full epoch of claims + shares in state).
    let leaves_at_close = sim.chain.leaf_count();
    let snap_kb_at_close = sim.chain.state_bytes().len() / 1024;

    let due = sim.chain.mining.due(&chain_id).unwrap();
    let made = beacon::compute(&due.seed, 2_000, 1 << 16);
    let btx = sim.sign(vec![(
        &keys[0],
        Call::Beacon {
            hour: due.hour,
            output: Box::new(made.y),
            proof: Box::new(made.proof),
        },
    )]);
    let (beacon_ms, _) = timed(&mut sim, 200, btx);

    // Advance to finality (ep + credit_after) and time finalize + prune.
    let target_t = sim.chain.kernel.params.genesis_ms
        + (ep + clock.credit_after) * sim.chain.kernel.params.epoch_ms;
    let step_ms = sim.chain.kernel.params.epoch_ms / 2;
    while sim.time_ms + step_ms < target_t {
        sim.block(step_ms, Vec::new());
    }
    let dt_final = target_t.saturating_sub(sim.time_ms).max(200);
    let (final_ms, _) = timed(&mut sim, dt_final, Vec::new());
    let mut prune_ms = Vec::new();
    while sim.chain.mining.hours.contains_key(&ep) {
        prune_ms.push(timed(&mut sim, 200, Vec::new()).0);
    }

    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let worst = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    println!(
        "PROFILE epoch={}m checks={} accounts={}: min_close={:.1}ms(max {:.1}) epoch_close={:.1}ms beacon={:.1}ms final={:.1}ms prune={}x{:.1}ms leaves={} snap={}kB",
        epoch_minutes,
        checks,
        accounts,
        mean(&minute_close_ms),
        worst(&minute_close_ms),
        epoch_close_ms,
        beacon_ms,
        final_ms,
        prune_ms.len(),
        mean(&prune_ms),
        leaves_at_close,
        snap_kb_at_close,
    );
}

fn bench_answers(accounts: usize, checks: u32, piece_sq: u64) {
    let mut sim = build_sim(accounts + 100, 10, checks, piece_sq, 2_000);
    sim.chain.config = std::sync::Arc::new({
        let mut c = (*sim.chain.config).clone();
        c.node.answers_per_block = 1_000;
        c
    });
    let keys: Vec<ed25519::PrivateKey> = (100..100 + accounts)
        .map(|i| sim.local.player_key(i))
        .collect();
    let clock = Clock::of(&sim.chain.kernel.params);
    let chain_id = sim.chain.config.chain_id;
    sim.block(1_000, Vec::new());
    let ep = clock.hour_at(sim.time_ms);
    let mut works: Vec<HourWork> = keys.iter().map(|_| HourWork::new(ep)).collect();
    for m in 0..checks as u64 {
        let minute = ep * clock.minutes + m;
        if clock.minute_at(sim.time_ms) < minute {
            let dt = clock.end_of(minute - 1) + 5_000 - sim.time_ms;
            sim.block(dt, Vec::new());
        }
        let opened = sim.chain.mining.opened[&minute];
        let calls: Vec<_> = keys
            .iter()
            .zip(&mut works)
            .map(|(k, w)| {
                let acct = key_of(&k.public_key());
                let input = piece::input(&chain_id, &opened.seed, &opened.beacon, minute, &acct);
                let res = piece::work(&input, piece_sq);
                w.record(m as u8, res);
                (
                    k,
                    Call::Claim {
                        minute,
                        commitment: minute::commitment(&res),
                    },
                )
            })
            .collect();
        let txs = sim.sign(calls);
        assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    }
    let dt = clock.end_of(ep * clock.minutes + clock.minutes - 1) + 5_000 - sim.time_ms;
    sim.block(dt, Vec::new());
    while sim.chain.mining.due(&chain_id).is_none() {
        sim.block(200, Vec::new());
    }
    let due = sim.chain.mining.due(&chain_id).unwrap();
    let made = beacon::compute(&due.seed, 2_000, 1 << 16);
    let btx = sim.sign(vec![(
        &keys[0],
        Call::Beacon {
            hour: ep,
            output: Box::new(made.y),
            proof: Box::new(made.proof),
        },
    )]);
    assert!(sim.block(200, btx).receipts[0].ok);
    let calls: Vec<_> = keys
        .iter()
        .zip(&works)
        .map(|(k, w)| {
            let acct = key_of(&k.public_key());
            let lot = sim
                .chain
                .mining
                .lot_of(&sim.chain.config.node, ep, &acct)
                .unwrap();
            let proven = w
                .prove_lot(&lot, |m_in| {
                    let minute = ep * clock.minutes + m_in as u64;
                    let opened = sim.chain.mining.opened[&minute];
                    let input =
                        piece::input(&chain_id, &opened.seed, &opened.beacon, minute, &acct);
                    piece::work_with_proof(&input, piece_sq, 16 << 20)
                })
                .unwrap();
            (
                k,
                Call::Answer {
                    hour: ep,
                    account: acct,
                    proven,
                },
            )
        })
        .collect();
    let txs = sim.sign(calls);
    let bytes = txs[0].encode().len();
    let (alone, signed) = timed(&mut sim, 200, txs);
    println!(
        "ANSWERS checks={} accounts={} piece_sq={}: bytes={} block_exec={:.2}ms ({:.2}ms/ans) with_sig={:.2}ms ({:.2}ms/ans)",
        checks,
        accounts,
        piece_sq,
        bytes,
        alone,
        alone / accounts as f64,
        signed,
        signed / accounts as f64
    );
}

#[test]
#[ignore]
fn benchmark_epoch_10min_vs_60min() {
    // Also check 10-min with k=3 for direct apples-to-apples comparison on answers.
    // Note: epoch_close/final/snap do not depend on checks, only answers do.
    for accounts in [1_000usize, 10_000usize] {
        bench_profile(accounts, 10, 2);
        bench_profile(accounts, 20, 2);
        bench_profile(accounts, 60, 3);
    }
    bench_answers(24, 2, 2_000);
    bench_answers(16, 3, 2_000);
    bench_answers(1, 2, 4_950_000);
    bench_answers(1, 3, 4_950_000);
}
