//! Tests of execution: a block run over the kernel, the table layer and the registry, with no
//! consensus. Each test names the rule it holds.
use commonware_cryptography::{ed25519, Signer as _};
use mine_kernel::{invariants, AccountId, Asset, Lobby, TxBody, MINE};
use mine_node::{
    exec::{account_key, Note, Outcome},
    kcodec,
    local::Local,
    sim::{commit_of, secret_of, Sim, TxOnly},
    types::{key_of, Block, Call, Tx},
};
use mine_table::{link_at, Event as TableEvent, PlayCall};

fn local(validators: usize) -> Local {
    Local {
        validators,
        players: 24,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

fn sim(validators: usize) -> Sim {
    let mut sim = Sim::new(local(validators));
    sim.check_root = true;
    sim
}

fn account(key: &ed25519::PrivateKey) -> AccountId {
    AccountId(key_of(&key.public_key()))
}

fn mine_of(sim: &Sim, key: &ed25519::PrivateKey) -> u128 {
    sim.chain
        .kernel
        .accounts
        .get(&account(key))
        .map_or(0, |a| a.mine)
}

fn table_events(outcomes: &[Outcome]) -> Vec<TableEvent> {
    outcomes
        .iter()
        .flat_map(|o| o.notes.iter())
        .filter_map(|n| match n {
            Note::Table(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

fn seated(outcome: &Outcome) -> Vec<u64> {
    table_events(std::slice::from_ref(outcome))
        .iter()
        .filter_map(|e| match e {
            TableEvent::Seated { table, .. } => Some(*table),
            _ => None,
        })
        .collect()
}

/// Seat players `0..n` at a tier's public lobby and return the table.
fn seat(sim: &mut Sim, keys: &[ed25519::PrivateKey], tier: u8) -> u64 {
    let calls = keys.iter().map(|k| (k, sim.enter(k, tier, 0))).collect();
    let txs = sim.sign(calls);
    let entered = sim.block(200, txs);
    assert!(
        entered.receipts.iter().all(|r| r.ok),
        "{:?}",
        entered.receipts
    );
    for _ in 0..400 {
        let outcome = sim.block(200, Vec::new());
        if let Some(table) = seated(&outcome).first() {
            return *table;
        }
    }
    panic!("nobody was seated");
}

#[test]
fn eight_seats_play_a_heat_and_only_the_kernel_moves_money() {
    let mut sim = sim(4);
    let keys: Vec<_> = (0..8).map(|i| sim.local.player_key(i)).collect();
    let before: Vec<u128> = keys.iter().map(|k| mine_of(&sim, k)).collect();
    let total = invariants::total_mine(&sim.chain.kernel) + sim.chain.kernel.supply.burned;
    let leaves = sim.chain.leaf_count();
    let mining = sim.chain.mining.leaves().len() as u64;

    let table = seat(&mut sim, &keys, 0);
    let start = sim.chain.tables.clock;
    // The pool is in the kernel, and the table layer holds no money of its own.
    let buy_in = sim.chain.kernel.params.tiers[0];
    let pool = 8 * buy_in;
    assert_eq!(sim.chain.kernel.tables.values().next().unwrap().pool, pool);
    let seats: Vec<_> = keys.iter().map(|k| (k, 0)).collect();
    let outcomes = sim.play_out(table, &seats);

    let events = table_events(&outcomes);
    let split = events
        .iter()
        .find_map(|e| match e {
            TableEvent::Settled { split, .. } => Some(split.clone()),
            _ => None,
        })
        .expect("the heat settled");
    assert_eq!(split.iter().sum::<u128>(), pool * 98 / 100);
    let after: Vec<u128> = keys.iter().map(|k| mine_of(&sim, k)).collect();
    let net: i128 = after
        .iter()
        .zip(&before)
        .map(|(a, b)| *a as i128 - *b as i128)
        .sum();
    assert_eq!(
        net,
        -((pool * 2 / 100) as i128),
        "the seats lost exactly the rake"
    );
    // Supply: what exists and what was burned is what there was.
    assert_eq!(
        invariants::total_mine(&sim.chain.kernel) + sim.chain.kernel.supply.burned,
        total
    );
    invariants::check_state(&sim.chain.kernel).expect("the kernel's invariants hold");
    // The heat ran its designed length on the table's clock: eight spins of Roulette with
    // lanterns, each seat's seal and reveal in its window, about three minutes and a half here.
    let length = sim.chain.tables.clock - start;
    assert!(
        (190_000..=215_000).contains(&length),
        "the heat took {length} ms"
    );
    // A finished table is settled and dropped. What the heat leaves in the state is one entry
    // a seat in the day's list of who played at a public table, which the bot pool's payout
    // reads and the day's payment clears (GDD 9.3; decision 69).
    assert!(sim.chain.kernel.tables.is_empty() && sim.chain.kernel.holds.is_empty());
    assert_eq!(sim.chain.tables.tables().count(), 0);
    let played = &sim.chain.kernel.revenue.played_today;
    assert_eq!(played.len(), 8);
    assert!(keys.iter().all(|k| played[&account(k)] == buy_in));
    // Beside them, mining's own: a leaf for each minute that opened while the heat ran, and
    // for the hour (`docs/build/MINING-CHAIN.md`). They leave when the hour is made final.
    let opened = sim.chain.mining.leaves().len() as u64 - mining;
    let ve_pools = sim.chain.kernel.ve_pools.len() as u64;
    assert_eq!(sim.chain.leaf_count(), leaves + 8 + opened + ve_pools);
}

#[test]
fn a_read_is_proven_against_the_state_root_and_so_is_an_absence() {
    let mut sim = sim(4);
    sim.block(200, Vec::new());
    let root = sim.last.as_ref().unwrap().state_root;
    assert_eq!(root, sim.chain.root());
    let key = sim.local.player_key(3);
    let leaf_key = account_key(&key_of(&key.public_key()));
    let (leaf, proof) = sim.chain.prove(&leaf_key);
    let leaf = leaf.expect("the account exists");
    proof
        .verify(&root, &leaf_key, Some(&leaf))
        .expect("the proof holds");
    let (nonce, mine, ..) = kcodec::read_account_head(&leaf).unwrap();
    assert_eq!((nonce, mine), (0, mine_of(&sim, &key)));
    // Another balance does not verify, and an account that does not exist is proven absent.
    let mut other = leaf.clone();
    other[10] ^= 1;
    assert!(proof.verify(&root, &leaf_key, Some(&other)).is_err());
    let nobody = account_key(&key_of(&sim.local.newcomer_key(0).public_key()));
    let (leaf, proof) = sim.chain.prove(&nobody);
    assert!(leaf.is_none());
    proof
        .verify(&root, &nobody, None)
        .expect("the absence is proven");
    assert!(proof.verify(&root, &nobody, Some(b"anything")).is_err());
}

#[test]
fn a_transaction_the_rules_refuse_gets_a_receipt_with_the_refusals_code() {
    let mut sim = sim(4);
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let wrong_pin = Call::Enter {
        lobby: Lobby { tier: 0, room: 0 },
        commit: commit_of(&secret_of(&a, 0)),
        pinned: [9; 32],
        game: None,
    };
    let bare = Call::Kernel(TxBody::Enter {
        lobby: Lobby { tier: 0, room: 0 },
    });
    let too_much = Call::Kernel(TxBody::Transfer {
        to: account(&a),
        asset: Asset::Mine,
        amount: 1_000_000 * MINE,
        tag: 0,
    });
    let nobody = Call::Play(PlayCall::Open {
        table: 99,
        round: 0,
        link: [0; 32],
    });
    let txs = sim.sign(vec![
        (&a, wrong_pin),
        (&a, bare),
        (&b, too_much),
        (&b, nobody),
    ]);
    let mut counted = Tx::sign(
        &sim.chain.config.chain_id,
        &a,
        5,
        Call::Play(PlayCall::Open {
            table: 1,
            round: 0,
            link: [0; 32],
        }),
    );
    counted.nonce = 5;
    let outcome = sim.block(200, txs.into_iter().chain([counted]).collect());
    let whys: Vec<&str> = outcome.receipts.iter().map(|r| r.why.as_str()).collect();
    assert_eq!(
        whys,
        [
            "node/pinned-other-rules",
            "node/bare-enter",
            "kernel/Insufficient",
            "table/no-such-table",
            "node/nonce-not-zero"
        ]
    );
    assert!(outcome.receipts.iter().all(|r| !r.ok));
    // A refused buy-in holds nothing.
    assert!(sim.chain.kernel.holds.is_empty());
}

#[test]
fn an_account_has_sixteen_play_calls_in_a_block_and_no_more() {
    let mut sim = sim(4);
    let a = sim.local.player_key(0);
    let calls = (0..17)
        .map(|i| {
            (
                &a,
                Call::Play(PlayCall::Open {
                    table: 99,
                    round: i,
                    link: [0; 32],
                }),
            )
        })
        .collect();
    let txs = sim.sign(calls);
    let outcome = sim.block(200, txs);
    assert!(outcome.receipts[..16]
        .iter()
        .all(|r| r.why == "table/no-such-table"));
    assert_eq!(outcome.receipts[16].why, "node/play-quota");
}

#[test]
fn a_block_that_breaks_a_rule_of_the_chain_is_not_valid() {
    let mut sim = sim(4);
    sim.block(200, Vec::new());
    let a = sim.local.player_key(0);
    let transfer = |sim: &Sim| {
        sim.sign(vec![(
            &a,
            Call::Kernel(TxBody::Transfer {
                to: account(&sim.local.player_key(1)),
                asset: Asset::Mine,
                amount: MINE,
                tag: 0,
            }),
        )])
    };
    let (good, ..) = sim
        .build(200, 3, transfer(&sim))
        .expect("a block that skips two views is valid");
    assert_eq!(
        good.seeds.len(),
        3,
        "the parent's seed and the two skipped views'"
    );
    let checks = TxOnly(sim.chain.config.chain_id);
    let refused = |change: &dyn Fn(&mut Block)| {
        let mut block = good.clone();
        change(&mut block);
        sim.chain
            .execute(&block, &checks)
            .err()
            .expect("the block is refused")
    };
    assert!(refused(&|b| b.height += 1).contains("height"));
    assert!(refused(&|b| b.term = 1).contains("term"));
    assert!(refused(&|b| b.view = 1).contains("views"));
    assert!(refused(&|b| b.parent_view = 0).contains("views"));
    assert!(refused(&|b| b.timestamp = 5).contains("time"));
    assert!(refused(&|b| {
        b.seeds.pop();
    })
    .contains("seeds"));
    assert!(refused(&|b| b.seeds.swap(0, 1)).contains("seeds"));
    assert!(refused(&|b| b.txs[0].signature[3] ^= 1).contains("signature"));
    assert!(
        refused(&|b| b.txs[0].nonce += 1).contains("signature"),
        "the nonce is signed"
    );
    assert!(refused(&|b| b.leader = [7; 32]).contains("leader"));
    // A validator of the term that is not the view's leader cannot take the turn.
    let set = sim.chain.registry.term().set.clone();
    let other = *set.iter().find(|k| **k != good.leader).unwrap();
    assert!(refused(&|b| b.leader = other).contains("leader"));
    // A view far ahead is refused on its count of seeds, before anything is sized from the gap.
    let began = std::time::Instant::now();
    assert!(refused(&|b| b.view = u64::MAX - 1).contains("seeds"));
    assert!(refused(&|b| {
        b.view = 1 << 40;
        b.seeds.clear();
    })
    .contains("seeds"));
    assert!(began.elapsed() < std::time::Duration::from_secs(2));
    // Each carried seed is of its own view, in order.
    let stray = sim.seed(mine_table::SeedId { term: 0, view: 9 });
    assert!(refused(&|b| b.seeds[2] = stray.clone()).contains("seeds"));
    // The chain's own lane holds 64 transactions.
    let many: Vec<_> = (0..65)
        .map(|i| {
            (
                &a,
                Call::Delay {
                    table: i,
                    round: 0,
                    value: [0; 32],
                    proof: Vec::new(),
                },
            )
        })
        .collect();
    let many = sim.sign(many);
    assert!(refused(&|b| b.txs = many.clone()).contains("lane"));
    // A transaction signed for another chain is not this chain's.
    let foreign = Tx::sign(&[1; 32], &a, 0, Call::Kernel(TxBody::CancelWaiting));
    assert!(refused(&|b| b.txs = vec![foreign.clone()]).contains("signature"));
    // And a block has one byte form.
    assert_eq!(Block::decode(&good.encode()), Some(good.clone()));
    let mut bytes = good.encode();
    bytes.push(0);
    assert_eq!(Block::decode(&bytes), None);
}

#[test]
fn a_buy_in_that_gets_no_seat_is_released_in_full() {
    // KNOWN-GAPS, the second fault: "A buy-in can be held forever."
    let mut sim = sim(4);
    let lone = sim.local.player_key(0);
    let before = mine_of(&sim, &lone);
    let buy_in = sim.chain.kernel.params.tiers[0];
    let txs = sim.sign(vec![(&lone, sim.enter(&lone, 0, 0))]);
    sim.block(200, txs);
    assert_eq!(mine_of(&sim, &lone), before - buy_in);
    assert_eq!(sim.chain.kernel.holds.len(), 1);
    // The lowest tier: three waits of a minute.
    let mut released = false;
    for _ in 0..(181_000 / 1_000) {
        let outcome = sim.block(1_000, Vec::new());
        released |= table_events(&[outcome])
            .iter()
            .any(|e| matches!(e, TableEvent::Released { .. }));
    }
    assert!(released);
    assert_eq!(mine_of(&sim, &lone), before);
    assert!(sim.chain.kernel.holds.is_empty());

    // A batched tier: five entrants are fewer than a table, and after three ticks all go back.
    let keys: Vec<_> = (1..6).map(|i| sim.local.player_key(i)).collect();
    let before: Vec<u128> = keys.iter().map(|k| mine_of(&sim, k)).collect();
    let calls = keys.iter().map(|k| (k, sim.enter(k, 1, 0))).collect();
    let txs = sim.sign(calls);
    assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    let mut events = Vec::new();
    for _ in 0..(4 * 60) {
        events.extend(table_events(&[sim.block(1_000, Vec::new())]));
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TableEvent::Tick { .. }))
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TableEvent::Released { .. }))
            .count(),
        5
    );
    assert!(!events
        .iter()
        .any(|e| matches!(e, TableEvent::Seated { .. })));
    let after: Vec<u128> = keys.iter().map(|k| mine_of(&sim, k)).collect();
    assert_eq!(after, before);
    assert!(sim.chain.kernel.holds.is_empty());
}

#[test]
fn nothing_is_free_to_create_and_a_seat_may_leave_before_the_start() {
    // KNOWN-GAPS, the first fault: "State can grow without bound".
    let mut sim = sim(4);
    sim.block(200, Vec::new());
    let leaves = sim.chain.leaf_count();
    let a = sim.local.player_key(0);
    let stranger = account(&sim.local.newcomer_key(5));
    // An account needs the configured minimum before it can receive its first transfer.
    let small = Call::Kernel(TxBody::Transfer {
        to: stranger,
        asset: Asset::Mine,
        amount: sim.chain.kernel.params.min_new_account - 1,
        tag: 0,
    });
    let txs = sim.sign(vec![(&a, small)]);
    assert_eq!(
        sim.block(200, txs).receipts[0].why,
        "kernel/NewAccountTooSmall"
    );
    assert_eq!(sim.chain.leaf_count(), leaves);
    // A seat may leave a lobby before the start, and gets its buy-in back whole.
    let before = mine_of(&sim, &a);
    let txs = sim.sign(vec![(&a, sim.enter(&a, 1, 0))]);
    sim.block(200, txs);
    assert_eq!(
        sim.chain.leaf_count(),
        leaves + 2,
        "a held buy-in and its lobby"
    );
    let leave = Call::Kernel(TxBody::Leave {
        lobby: Lobby { tier: 1, room: 0 },
    });
    let txs = sim.sign(vec![(&a, leave)]);
    assert!(sim.block(200, txs).receipts[0].ok);
    sim.block(200, Vec::new());
    assert_eq!(mine_of(&sim, &a), before);
    assert_eq!(
        sim.chain.leaf_count(),
        leaves,
        "the lobby is gone with its last entrant"
    );
    // One account cannot hold two buy-ins in one lobby, and has six entries a minute.
    let mut whys = Vec::new();
    for _ in 0..8 {
        let txs = sim.sign(vec![
            (&a, sim.enter(&a, 1, 0)),
            (
                &a,
                Call::Kernel(TxBody::Leave {
                    lobby: Lobby { tier: 1, room: 0 },
                }),
            ),
        ]);
        whys.extend(sim.block(200, txs).receipts.into_iter().map(|r| r.why));
    }
    assert!(
        whys.iter().any(|w| w == "kernel/AllowanceSpent"),
        "{whys:?}"
    );
}

#[test]
fn a_newcomer_with_bound_mine_starts_at_once_at_a_table_the_bots_keep_waiting() {
    // GDD section 11, "How a seat is assigned": the lowest tier's standing start.
    let mut sim = sim(4);
    let bots: Vec<_> = (0..7).map(|i| sim.local.bot_key(i)).collect();
    let calls = bots.iter().map(|k| (k, sim.enter(k, 0, 0))).collect();
    let txs = sim.sign(calls);
    assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    // The bots wait: seven of them are not a table, and their buy-ins do not expire.
    for _ in 0..200 {
        assert!(seated(&sim.block(1_000, Vec::new())).is_empty());
    }
    assert_eq!(sim.chain.kernel.holds.len(), 7);
    let newcomer = sim.local.newcomer_key(0);
    let faucet = sim.local.faucet_key();
    let grant = Call::Kernel(TxBody::FaucetGrant {
        to: account(&newcomer),
        daily: false,
    });
    let txs = sim.sign(vec![(&faucet, grant)]);
    assert!(sim.block(200, txs).receipts[0].ok);
    assert_eq!(
        sim.chain.kernel.accounts[&account(&newcomer)].mine,
        sim.chain.kernel.params.first_grant
    );
    // Move the starter grant into legacy `bound` to verify the bound-MINE waiting-table path.
    {
        let acct = sim.chain.kernel.accounts.get_mut(&account(&newcomer)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let txs = sim.sign(vec![(&newcomer, sim.enter(&newcomer, 0, 0))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    // The very next block seats it with the seven bots.
    let tables = seated(&sim.block(200, Vec::new()));
    assert_eq!(tables.len(), 1);
    let table = sim.chain.tables.table(tables[0]).unwrap();
    assert_eq!(table.seats.len(), 8);
    assert!(table.seat_of(&account(&newcomer)).is_some());
    let seats: Vec<_> = bots.iter().chain([&newcomer]).map(|k| (k, 0)).collect();
    sim.play_out(tables[0], &seats);
    invariants::check_state(&sim.chain.kernel).expect("the kernel's invariants hold");
}

#[test]
fn a_seat_that_misses_an_opening_is_counted_on_the_chain() {
    // GDD 10.5: "A table's count of missed openings is on chain."
    let mut sim = sim(4);
    let keys: Vec<_> = (0..8).map(|i| sim.local.player_key(i)).collect();
    let table = seat(&mut sim, &keys, 0);
    // Seven seats play; the eighth never opens.
    let seats: Vec<_> = keys[..7].iter().map(|k| (k, 0)).collect();
    let events = table_events(&sim.play_out(table, &seats));
    let missed = events
        .iter()
        .filter(|e| matches!(e, TableEvent::Missed { seat, .. } if *seat == 7))
        .count();
    // One miss for every round the heat opened, and seven openings each.
    assert!(missed >= 8, "{missed}");
    assert_eq!(sim.chain.tables.stats.missed, missed as u64);
    assert_eq!(sim.chain.tables.stats.opened, 7 * missed as u64);
    // A link from another seat's chain does not open a round.
    let table = seat(&mut sim, &keys, 0);
    while !matches!(
        sim.chain.tables.table(table).unwrap().stage,
        mine_table::Stage::Opening { .. }
    ) {
        sim.block(200, Vec::new());
    }
    let wrong = link_at(&secret_of(&keys[1], 0), 0).unwrap();
    let txs = sim.sign(vec![(
        &keys[0],
        Call::Play(PlayCall::Open {
            table,
            round: 0,
            link: wrong,
        }),
    )]);
    assert_eq!(
        sim.block(200, txs).receipts[0].why,
        "table/link-not-of-the-chain"
    );
}

#[test]
fn a_decoder_sizes_nothing_from_a_count_it_has_not_checked() {
    use mine_node::codec::{Reader, Writer};
    use mine_node::types::{MIN_SEED_BYTES, MIN_TX_BYTES};
    // A megabyte that claims a million transactions holds at most 9,986 of the smallest.
    let mut w = Writer::default();
    w.count(1_000_000);
    w.fixed(&vec![0u8; 1 << 20]);
    assert_eq!(Reader::new(&w.0).count_of(MIN_TX_BYTES), None);
    assert_eq!(Reader::new(&w.0).count_of(MIN_SEED_BYTES), None);
    let mut w = Writer::default();
    w.count(3);
    w.fixed(&[0u8; 3 * MIN_TX_BYTES]);
    assert_eq!(Reader::new(&w.0).count_of(MIN_TX_BYTES), Some(3));
    w.0.pop();
    assert_eq!(Reader::new(&w.0).count_of(MIN_TX_BYTES), None);
    // A block whose counts lie is refused, whichever count it is.
    let sim = sim(4);
    let (good, ..) = sim.build(200, 1, Vec::new()).unwrap();
    let bytes = good.encode();
    let seeds_at = 32 + 5 * 8 + 32;
    for at in [seeds_at, bytes.len() - 4] {
        let mut lying = bytes.clone();
        lying[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        lying.extend_from_slice(&vec![0u8; 500_000]);
        assert_eq!(Block::decode(&lying), None);
    }
}
