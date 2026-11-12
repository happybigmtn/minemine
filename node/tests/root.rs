//! The cost of a block against the size of the state: what "the state root is incremental"
//! buys, and what the kernel's plain maps still cost. Ignored by default because it builds a
//! state of a hundred thousand accounts; run it with
//! `cargo test --release -p mine-node --test root -- --ignored --nocapture`.
use commonware_cryptography::Signer as _;
use mine_kernel::{AccountId, Asset, TxBody, MINE};
use mine_node::{
    local::Local,
    sim::Sim,
    types::{key_of, Call},
};
use std::time::Instant;

fn measure(players: usize) -> (u64, f64, f64, f64) {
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
    let mut sim = Sim::new(local);
    let keys: Vec<_> = (0..8).map(|i| sim.local.player_key(i)).collect();
    sim.block(200, Vec::new());
    // Blocks of eight transfers: sixteen account leaves change, of however many there are.
    let blocks = 20;
    let began = Instant::now();
    for _ in 0..blocks {
        let calls = keys
            .iter()
            .enumerate()
            .map(|(i, k)| {
                (
                    k,
                    Call::Kernel(TxBody::Transfer {
                        to: AccountId(key_of(&keys[(i + 1) % 8].public_key())),
                        asset: Asset::Mine,
                        amount: MINE,
                        tag: 0,
                    }),
                )
            })
            .collect();
        let txs = sim.sign(calls);
        sim.block(200, txs);
    }
    let block_ms = began.elapsed().as_secs_f64() * 1000.0 / blocks as f64;
    let began = Instant::now();
    let cloned = sim.chain.clone();
    let clone_ms = began.elapsed().as_secs_f64() * 1000.0;
    let began = Instant::now();
    let rebuilt = cloned.rebuilt_root();
    let rebuild_ms = began.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(rebuilt, sim.chain.root());
    (sim.chain.leaf_count(), block_ms, clone_ms, rebuild_ms)
}

#[test]
#[ignore = "builds a state of a hundred thousand accounts"]
fn a_blocks_cost_against_the_size_of_the_state() {
    println!("accounts | leaves | a block of 8 transfers, built and executed (ms) | of which copying the state (ms) | rehashing every leaf, as the old node did (ms)");
    for players in [1_000, 10_000, 100_000] {
        let (leaves, block_ms, clone_ms, rebuild_ms) = measure(players);
        println!("{players} | {leaves} | {block_ms:.2} | {clone_ms:.2} | {rebuild_ms:.1}");
    }
}
