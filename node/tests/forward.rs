//! The forward on the node: its leaves are the kernel's state and are under the root, a trade
//! travels as bytes and back, and the bank's trade is drawn from the block's own seed at a
//! height nobody chooses (`docs/build/FORWARD-BUILD.md`, sections 5 and 6).
use mine_kernel::{AccountId, Side, TxBody, MINE};
use mine_node::{
    codec::{Reader, Writer},
    exec::{bank_draw, forward_key, position_key, settled_key},
    kcodec,
    local::Local,
    sim::Sim,
    types::seed_id,
    types::Call,
};
use mine_table::SeedId;

fn local() -> Local {
    Local {
        validators: 4,
        players: 4,
        base_port: 0,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
    }
}

fn buy(mine: u128) -> Call {
    Call::Kernel(TxBody::FwdOpen {
        side: Side::Buy,
        mine,
        least: 0,
    })
}

#[test]
fn a_test_network_stages_the_forward_and_its_leaves_are_the_kernels_state() {
    let mut sim = Sim::new(local());
    let p = sim.chain.kernel.params.clone();
    // Staged: a day of ten minutes, a contract of three days, the bank every 125 blocks.
    assert_eq!(
        p.forward,
        mine_kernel::ForwardParams {
            open_ms: sim.local.start_ms,
            cap_gross_payout_at_twice_margin: false,
            ..mine_kernel::ForwardParams::staged()
        }
    );
    // The first contract's life is whole: it began with the network, not five hours before.
    let f = &sim.chain.kernel.forward;
    assert_eq!(f.prices.len(), 0);
    assert_eq!(sim.chain.kernel.forward_days_left(), 432);
    let a = sim.local.player_key(0);
    let account = AccountId(mine_node::types::key_of(
        &commonware_cryptography::Signer::public_key(&a),
    ));
    let txs = sim.sign(vec![(&a, buy(10 * MINE))]);
    let out = sim.block(200, txs);
    assert!(out.receipts.iter().all(|r| r.ok), "{:?}", out.receipts);
    // After the network's first block the contract's life is still whole: its first day is the
    // day of that block, and no day has closed.
    let f = &sim.chain.kernel.forward;
    assert!(f.started && f.opened_day == f.day && f.prices.is_empty());
    assert_eq!(sim.chain.kernel.forward_days_left(), 432);
    // The forward's leaf reads back as the kernel's forward, and the position's as the position.
    let k = &sim.chain.kernel;
    let leaf = sim.chain.leaf(&forward_key()).expect("the forward's leaf");
    assert_eq!(
        kcodec::read_forward(&leaf),
        Some((k.forward.clone(), k.rewards))
    );
    let leaf = sim
        .chain
        .leaf(&position_key(&account.0))
        .expect("the position's leaf");
    let pos = kcodec::read_position(&leaf).unwrap();
    assert_eq!(Some(&pos), k.positions.get(&account));
    assert!(pos.buy > 0 && pos.sell == 0 && pos.contract == 1);
    assert_eq!(sim.chain.leaf(&settled_key(1)), None);
    // Both are proven under the root the block carries, and the root is the rebuilt one.
    for key in [forward_key(), position_key(&account.0)] {
        let (leaf, proof) = sim.chain.prove(&key);
        assert!(leaf.is_some());
        assert_eq!(
            proof.verify(&sim.chain.root(), &key, leaf.as_deref()),
            Ok(())
        );
    }
    assert_eq!(sim.chain.root(), sim.chain.rebuilt_root());
}

#[test]
fn the_forwards_transactions_are_their_bytes_and_back() {
    for body in [
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: 7 * MINE,
            least: 3,
        },
        TxBody::FwdOpen {
            side: Side::Sell,
            mine: u128::MAX,
            least: u128::MAX,
        },
        TxBody::FwdClose {
            side: Side::Sell,
            shares: 12_345,
            least: 9,
        },
        TxBody::FwdClaim,
        TxBody::FwdPayOut {
            account: AccountId([7; 32]),
        },
    ] {
        let mut w = Writer::default();
        kcodec::tx_body(&mut w, &body);
        let mut r = Reader::new(&w.0);
        assert_eq!(kcodec::read_tx_body(&mut r), Some(body));
        assert!(r.done());
    }
}

fn view(term: u64, view: u64) -> SeedId {
    SeedId { term, view }
}

#[test]
fn the_banks_draw_names_the_chain_the_contract_the_period_and_the_parents_view() {
    let (chain, seed) = ([7u8; 32], [9u8; 32]);
    let draw = bank_draw(&chain, 1, 5, view(1, 40), Some(&seed));
    assert_ne!(draw, [0; 32]);
    assert_ne!(draw, seed);
    // Another chain, contract, period, view or seed is another draw.
    assert_ne!(draw, bank_draw(&[8; 32], 1, 5, view(1, 40), Some(&seed)));
    assert_ne!(draw, bank_draw(&chain, 2, 5, view(1, 40), Some(&seed)));
    assert_ne!(draw, bank_draw(&chain, 1, 6, view(1, 40), Some(&seed)));
    assert_ne!(draw, bank_draw(&chain, 1, 5, view(2, 40), Some(&seed)));
    assert_ne!(draw, bank_draw(&chain, 1, 5, view(1, 41), Some(&seed)));
    assert_ne!(draw, bank_draw(&chain, 1, 5, view(1, 40), Some(&[10; 32])));
    assert_eq!(draw, bank_draw(&chain, 1, 5, view(1, 40), Some(&seed)));
    // With no seed there is no draw, and the kernel's bank does not trade on none.
    assert_eq!(bank_draw(&chain, 1, 5, view(1, 40), None), [0; 32]);
}

#[test]
fn the_draw_of_a_trading_block_is_of_a_seed_that_did_not_exist_when_its_parents_order_was_fixed() {
    let every = mine_kernel::ForwardParams::staged().bank_blocks;
    let mut sim = Sim::new(local());
    // Up to the block before the bank's: its parent.
    while (sim.chain.head.height + 2) % every != 1 {
        sim.block(200, vec![]);
    }
    sim.block(200, vec![]);
    let parent = sim.last.clone().unwrap();
    let parent_view = view(parent.term, parent.view);
    assert_eq!((parent.height + 1) % every, 1);
    // The parent, as proposed and as executed, holds no seed of its own view: neither the
    // block's bytes nor the state it leaves. Its order was fixed with that seed nowhere.
    assert!(parent.seeds.iter().all(|s| seed_id(s) != parent_view));
    assert!(!sim.chain.seeds.contains_key(&parent_view));
    let before = sim.chain.kernel.forward.bank;
    // The trading block carries it, and the bank's trade is drawn from it and nothing later.
    let (block, next, _) = sim.build(200, 1, vec![]).unwrap();
    assert!(block.seeds.iter().any(|s| seed_id(s) == parent_view));
    let seed = next.seeds[&parent_view];
    let draw = bank_draw(
        &sim.chain.config.chain_id,
        sim.chain.kernel.forward.contract,
        block.height / every,
        parent_view,
        Some(&seed),
    );
    let mut by_hand = sim.chain.kernel.clone();
    mine_kernel::apply_in_place(
        &mut by_hand,
        &mine_kernel::BlockInputs {
            height: block.height,
            time_ms: block.timestamp,
            beacon: None,
            seed: draw,
            items: vec![],
        },
    );
    assert_ne!(next.kernel.forward.bank, before);
    assert_eq!(next.kernel.forward.bank, by_hand.forward.bank);
    // No re-roll: the same height proposed three views later, by another leader, after two
    // skipped views whose seeds it also carries, draws the same trade.
    let (late, skipped, _) = sim.build(200, 3, vec![]).unwrap();
    assert_ne!(late.leader, block.leader);
    assert_eq!(late.seeds.len(), block.seeds.len() + 2);
    assert_eq!(skipped.kernel.forward.bank, next.kernel.forward.bank);
}

/// The bank's state after `blocks` blocks, each `dt` after the last, with a player's trade in
/// the blocks `trades` names.
fn run(blocks: u64, dt: impl Fn(u64) -> u64, trades: &[u64]) -> (Vec<(u64, u128, u128)>, Sim) {
    let mut sim = Sim::new(local());
    let a = sim.local.player_key(0);
    let mut seen = Vec::new();
    for n in 0..blocks {
        let txs = if trades.contains(&n) {
            sim.sign(vec![(&a, buy(50 * MINE))])
        } else {
            Vec::new()
        };
        let before = sim.chain.kernel.forward.bank;
        sim.block(dt(n), txs);
        let bank = sim.chain.kernel.forward.bank;
        if bank != before {
            seen.push((sim.chain.head.height, bank.buy, bank.sell));
        }
    }
    (seen, sim)
}

#[test]
fn the_bank_trades_at_fixed_heights_whatever_times_the_leaders_set_and_a_replay_gives_the_same() {
    let every = mine_kernel::ForwardParams::staged().bank_blocks;
    // Three periods, with every block as close to its parent as it may be.
    let (base, sim) = run(3 * every + 2, |_| 200, &[]);
    assert_eq!(base.len(), 3, "{base:?}");
    assert!(base.iter().all(|(height, _, _)| height % every == 1));
    // The same heights again: the same trades, to the unit, and the same state root.
    let (again, sim_again) = run(3 * every + 2, |_| 200, &[]);
    assert_eq!(base, again);
    assert_eq!(sim.chain.root(), sim_again.chain.root());
    // Leaders that set other times, late and early, around the bank's blocks and elsewhere,
    // inside one of the forward's days: the same blocks trade and the same trades are made.
    let (timed, _) = run(
        3 * every + 2,
        |n| if n % every < 3 { 900 } else { 201 + n % 7 },
        &[],
    );
    assert_eq!(base, timed);
    // Transactions in the bank's own block change nothing of its trade there: it is carried
    // out first. (Its later trades meet another pool, as they would after any trade.)
    let (carried, _) = run(every + 2, |_| 200, &[every]);
    assert_eq!(carried[0], base[0]);
}
