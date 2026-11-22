//! What mining costs a validator (`docs/build/MINING-CHAIN.md`, section 6): the bytes and
//! the checking of a claim and of an answer, a block full of claims, the block that fixes a
//! minute's list, and the blocks that close an hour and make it final. Ignored by default
//! because it builds states of ten thousand accounts; run it with
//! `cargo test --release -p mine-node --test mining_cost -- --ignored --nocapture`.
use commonware_cryptography::{ed25519, Signer as _};
use draupnir_mining::{entropy::beacon, miner::HourWork, minute, piece};
use mine_node::{
    exec::{Chain, Unchecked},
    local::Local,
    mining::{Clock, Opened},
    sim::{Sim, TxOnly},
    types::{key_of, Block, Call, Tx},
};
use std::time::Instant;

const PIECE: u64 = 2_000;
const BEACON: u64 = 2_000;

fn world(players: usize, piece: u64) -> Sim {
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
    genesis.node.piece_squarings = piece;
    genesis.node.beacon_squarings = BEACON;
    genesis.node.claims_per_block = 100_000;
    genesis.node.claims_per_minute = 100_000;
    genesis.node.answers_per_block = 1_000;
    let chain = genesis.build().expect("the genesis builds");
    Sim::on(local, chain)
}

/// The fastest of three executions of a block on a state, in milliseconds.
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

/// Builds, times and adopts the next block. Returns (execution alone, with signatures).
fn timed(sim: &mut Sim, dt: u64, txs: Vec<Tx>) -> (f64, f64) {
    let (block, _, outcome) = sim.build(dt, 1, txs.clone()).expect("the block is valid");
    assert!(outcome.receipts.iter().all(|r| r.ok), "a call was refused");
    let times = (
        execute_ms(&sim.chain, &block, false),
        execute_ms(&sim.chain, &block, true),
    );
    sim.try_block(dt, 1, txs).expect("the block is valid");
    times
}

fn minute_now(sim: &Sim) -> u64 {
    Clock::of(&sim.chain.kernel.params).minute_at(sim.time_ms)
}

fn claims(sim: &Sim, keys: &[ed25519::PrivateKey], minute: u64) -> Vec<Tx> {
    keys.iter()
        .enumerate()
        .map(|(i, key)| {
            let mut commitment = [0u8; 32];
            commitment[..8].copy_from_slice(&(i as u64 ^ minute << 32).to_be_bytes());
            Tx::sign(
                &sim.chain.config.chain_id,
                key,
                0,
                Call::Claim { minute, commitment },
            )
        })
        .collect()
}

/// `accounts` accounts claim every minute of an hour, in blocks of `per_block` claims.
fn an_hour_of_claims(accounts: usize, per_block: usize) {
    let mut sim = world(accounts + 100, PIECE);
    let keys: Vec<_> = (100..100 + accounts)
        .map(|i| sim.local.player_key(i))
        .collect();
    let clock = Clock::of(&sim.chain.kernel.params);
    sim.block(1_000, Vec::new());
    let hour = clock.hour_of(minute_now(&sim));
    let mut per_claim = Vec::new();
    let mut per_claim_signed = Vec::new();
    let mut closing = Vec::new();
    let mut bytes = 0;
    // Three minutes are timed; the rest of the hour is filled so that its close is an
    // hour's close.
    for m in 0..clock.minutes {
        let minute = hour * clock.minutes + m;
        if minute_now(&sim) < minute {
            // The first block of the minute is the closing block of the one before it when
            // it comes the grace after: here it is made to.
            let dt = clock.end_of(minute - 1) + 5_000 - sim.time_ms;
            let (alone, _) = timed(&mut sim, dt, Vec::new());
            closing.push(alone);
        }
        let txs = claims(&sim, &keys, minute);
        bytes = txs[0].encode().len();
        for chunk in txs.chunks(per_block) {
            if m >= 3 {
                sim.try_block(200, 1, chunk.to_vec())
                    .expect("the block is valid");
                continue;
            }
            let (alone, signed) = timed(&mut sim, 200, chunk.to_vec());
            per_claim.push(alone * 1e3 / chunk.len() as f64);
            per_claim_signed.push(signed * 1e3 / chunk.len() as f64);
        }
    }
    // The hour's last minute closes: its list, the root of the hour's claims.
    let dt = clock.end_of(hour * clock.minutes + clock.minutes - 1) + 5_000 - sim.time_ms;
    let (hour_close, _) = timed(&mut sim, dt, Vec::new());
    // Its beacon, and then the block that makes it final and the blocks that prune it.
    let due = sim.chain.mining.due(&sim.chain.config.chain_id).unwrap();
    let made = beacon::compute(&due.seed, BEACON, 1 << 16);
    let call = Call::Beacon {
        hour: due.hour,
        output: Box::new(made.y),
        proof: Box::new(made.proof),
    };
    let tx = sim.sign(vec![(&keys[0], call)]);
    let (beacon_ms, _) = timed(&mut sim, 200, tx);
    while clock.hour_at(sim.time_ms + 600_000) < hour + clock.credit_after {
        let calls = match sim.chain.mining.due(&sim.chain.config.chain_id) {
            None => Vec::new(),
            Some(due) => {
                let made = beacon::compute(&due.seed, BEACON, 1 << 16);
                vec![(
                    &keys[0],
                    Call::Beacon {
                        hour: due.hour,
                        output: Box::new(made.y),
                        proof: Box::new(made.proof),
                    },
                )]
            }
        };
        let txs = sim.sign(calls);
        sim.block(600_000, txs);
    }
    let (final_ms, _) = timed(&mut sim, 600_000, Vec::new());
    let mut prune = Vec::new();
    while sim.chain.mining.hours.contains_key(&hour) {
        prune.push(timed(&mut sim, 200, Vec::new()).0);
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let worst = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    println!(
        "{accounts} accounts a minute, {per_block} claims a block, {} minutes an hour:",
        clock.minutes
    );
    println!("  a claim: {bytes} bytes");
    println!(
        "  a claim executed: {:.1} us; with its signature checked: {:.1} us",
        mean(&per_claim),
        mean(&per_claim_signed)
    );
    println!(
        "  a block of {per_block} claims: {:.1} ms; with signatures: {:.1} ms",
        mean(&per_claim) * per_block as f64 / 1e3,
        mean(&per_claim_signed) * per_block as f64 / 1e3
    );
    println!(
        "  the block that fixes a minute's list of {accounts}: mean {:.1} ms, worst {:.1} ms",
        mean(&closing),
        worst(&closing)
    );
    println!("  the block that closes the hour's claims: {hour_close:.1} ms");
    println!("  the block the beacon lands in: {beacon_ms:.1} ms");
    println!("  the block that makes the hour final (nobody answered): {final_ms:.1} ms");
    println!(
        "  pruning the hour: {} blocks, mean {:.1} ms, worst {:.1} ms",
        prune.len(),
        mean(&prune),
        worst(&prune)
    );
    println!(
        "  the state: {} leaves, a snapshot of {} kB",
        sim.chain.leaf_count(),
        sim.chain.state_bytes().len() / 1024
    );
}

/// `accounts` accounts do real pieces of `piece` squarings for three minutes, the hour's
/// beacon lands, and their answers are checked.
fn answers(accounts: usize, piece_squarings: u64) {
    let mut sim = world(accounts + 100, piece_squarings);
    let keys: Vec<_> = (100..100 + accounts)
        .map(|i| sim.local.player_key(i))
        .collect();
    let clock = Clock::of(&sim.chain.kernel.params);
    let chain_id = sim.chain.config.chain_id;
    sim.block(1_000, Vec::new());
    let hour = clock.hour_of(minute_now(&sim));
    let input = |sim: &Sim, minute: u64, key: &ed25519::PrivateKey| {
        let o: Opened = sim.chain.mining.opened[&minute];
        piece::input(
            &chain_id,
            &o.seed,
            &o.beacon,
            minute,
            &key_of(&key.public_key()),
        )
    };
    let mut work: Vec<HourWork> = keys.iter().map(|_| HourWork::new(hour)).collect();
    let mut piece_ms = Vec::new();
    for m in 0..3u64 {
        let minute = hour * clock.minutes + m;
        if minute_now(&sim) < minute {
            let dt = clock.end_of(minute - 1) - sim.time_ms;
            sim.block(dt, Vec::new());
        }
        let calls: Vec<_> = keys
            .iter()
            .zip(&mut work)
            .map(|(key, work)| {
                let began = Instant::now();
                let result = piece::work(&input(&sim, minute, key), piece_squarings);
                piece_ms.push(began.elapsed().as_secs_f64() * 1e3);
                work.record(m as u8, result);
                let commitment = minute::commitment(&result);
                (key, Call::Claim { minute, commitment })
            })
            .collect();
        let txs = sim.sign(calls);
        assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    }
    let dt = clock.end_of(hour * clock.minutes + clock.minutes - 1) + 5_000 - sim.time_ms;
    sim.block(dt, Vec::new());
    // A block fixes two minutes' lists at most; three are waiting, and then the hour closes.
    while sim.chain.mining.due(&chain_id).is_none() {
        sim.block(200, Vec::new());
    }
    let due = sim.chain.mining.due(&chain_id).unwrap();
    let made = beacon::compute(&due.seed, BEACON, 1 << 16);
    let call = Call::Beacon {
        hour,
        output: Box::new(made.y),
        proof: Box::new(made.proof),
    };
    let tx = sim.sign(vec![(&keys[0], call)]);
    assert!(sim.block(200, tx).receipts.iter().all(|r| r.ok));
    let mut prove_ms = Vec::new();
    let calls: Vec<_> = keys
        .iter()
        .zip(&work)
        .map(|(key, work)| {
            let account = key_of(&key.public_key());
            let lot = sim
                .chain
                .mining
                .lot_of(&sim.chain.config.node, hour, &account)
                .unwrap();
            let proven = work
                .prove_lot(&lot, |m| {
                    let began = Instant::now();
                    let minute = hour * clock.minutes + m as u64;
                    let p = piece::work_with_proof(
                        &input(&sim, minute, key),
                        piece_squarings,
                        16 << 20,
                    );
                    prove_ms.push(began.elapsed().as_secs_f64() * 1e3);
                    p
                })
                .unwrap();
            (
                key,
                Call::Answer {
                    hour,
                    account,
                    proven,
                },
            )
        })
        .collect();
    let txs = sim.sign(calls);
    let bytes = txs[0].encode().len();
    // The check a validator makes before it takes an answer into its mempool is the same
    // check execution makes.
    let began = Instant::now();
    for tx in &txs {
        assert!(sim.chain.admits(&tx.signer, &tx.call).is_ok());
    }
    let admit = began.elapsed().as_secs_f64() * 1e3 / txs.len() as f64;
    let (alone, signed) = timed(&mut sim, 200, txs);
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    println!("{accounts} answers of three minutes each, a piece of {piece_squarings} squarings:");
    println!("  an answer: {bytes} bytes");
    println!(
        "  the piece: {:.1} ms; the piece again with its proof: {:.1} ms",
        mean(&piece_ms),
        mean(&prove_ms)
    );
    println!(
        "  an answer checked (three proofs): {:.2} ms at the mempool; {:.2} ms in a block of {accounts}, {:.2} ms with signatures",
        admit,
        alone / accounts as f64,
        signed / accounts as f64
    );
}

#[test]
#[ignore]
fn what_claims_cost_a_block() {
    an_hour_of_claims(1_000, 200);
    an_hour_of_claims(10_000, 200);
    an_hour_of_claims(10_000, 2_000);
}

#[test]
#[ignore]
fn what_answers_cost_a_block() {
    answers(16, PIECE);
    answers(64, 180_000);
    answers(1, 4_950_000);
}
