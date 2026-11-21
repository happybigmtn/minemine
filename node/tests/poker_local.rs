//! End-to-end 2-of-2 Heads-Up Hold'em on a Draupnir `local.rs` 4-validator chain (POKER-HEADSUP
//! §9, MINE Issue 07) with REAL BLS12-381 Bayer-Groth ZK shuffle proofs, signed ed25519
//! transactions, incremental Merkle state-root verification (`check_root = true`), kernel
//! conservation invariants, mid-hand validator snapshot/restart round-trip, and disconnect
//! forfeit + pre-boundary abort verification.
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{hex, parse_hex, Action, Json};
use mine_kernel::{invariants, AccountId, Lobby, MINE};
use mine_node::{
    exec::{Note, Outcome},
    local::Local,
    sim::{commit_of, secret_of, Sim},
    types::{key_of, Call},
};
use mine_poker_crypto::group::{Scalar, G1};
use mine_poker_crypto::{ctx, deck, group, key, reveal, shuffle};
use mine_table::games::POKER_HU;
use mine_table::{link_at, Delay as _, Event as TableEvent, HashDelay, PlayCall, Stage};

fn local_poker(validators: usize) -> Local {
    Local {
        validators,
        players: 8,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 50,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

fn poker_sim() -> Option<(Sim, mine_node::exec::Chain)> {
    // PS09 release guard: `POKER_HU` is excluded from `mine_table::games::catalogue()` in
    // release-derived builds until full graduation. Skip when absent.
    if mine_table::games::game(POKER_HU).is_none() {
        return None;
    }
    let local = local_poker(4);
    let mut genesis = local.genesis();
    for tier in &mut genesis.table_rules.tiers {
        tier.rotation = vec![POKER_HU];
    }
    genesis.table_rules.lowest_seats = 2;
    let genesis_chain = genesis.build().expect("poker local genesis builds");
    let mut sim = Sim::on(local, genesis_chain.clone());
    sim.check_root = true;
    sim.check_kernel = true;
    Some((sim, genesis_chain))
}

struct SeatDevice {
    signer: ed25519::PrivateKey,
    account: AccountId,
    x: Scalar,
    y: G1,
    seq: u64,
    heat: u64,
}

fn mine_of(sim: &Sim, acct: &AccountId) -> u128 {
    sim.chain.kernel.accounts.get(acct).map_or(0, |a| a.mine)
}

fn table_view(sim: &Sim, table: u64) -> Json {
    sim.chain
        .tables
        .table(table)
        .unwrap()
        .view(None, sim.chain.tables.clock)
        .get("view")
        .and_then(|v| v.get("table").cloned())
        .unwrap()
}

fn hash_of(view: &Json) -> [u8; 32] {
    parse_hex(view.get("h").and_then(Json::as_str).unwrap())
        .unwrap()
        .try_into()
        .unwrap()
}

fn current_deck(view: &Json) -> [deck::Cipher; deck::CARDS] {
    deck::deck_decode(&parse_hex(view.get("deck").and_then(Json::as_str).unwrap()).unwrap())
        .unwrap()
}

fn joint_of(view: &Json) -> G1 {
    let pubs: Vec<G1> = view
        .get("pubs")
        .and_then(Json::as_arr)
        .unwrap()
        .iter()
        .map(|p| group::point_decode(&parse_hex(p.as_str().unwrap()).unwrap()).unwrap())
        .collect();
    group::add(&pubs[0], &pubs[1])
}

fn ints(view: &Json, key_name: &str, inner: &str) -> Vec<(i64, u8)> {
    view.get(key_name)
        .and_then(Json::as_arr)
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    Some((
                        t.get("seat").and_then(Json::as_int)?,
                        t.get(inner).and_then(Json::as_int)? as u8,
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn required(phase: &str, seat: usize, revealed: &[u8]) -> Vec<u8> {
    match phase {
        "holes" => vec![(1 - seat) as u8, (3 - seat) as u8],
        "board:flop" => vec![4, 5, 6],
        "board:turn" => vec![7],
        "board:river" => vec![8],
        "runout" => (4..=8u8).filter(|p| !revealed.contains(p)).collect(),
        "showdown" => vec![0, 1, 2, 3],
        _ => Vec::new(),
    }
}

fn want(view: &Json, seat: usize) -> Vec<u8> {
    let phase = view.get("phase").and_then(Json::as_str).unwrap_or("");
    let revealed: Vec<u8> = ints(view, "revealed", "pos")
        .into_iter()
        .map(|(_, p)| p)
        .collect();
    let posted: Vec<u8> = ints(view, "tokens", "pos")
        .into_iter()
        .filter(|(s, _)| *s == seat as i64)
        .map(|(_, p)| p)
        .collect();
    required(phase, seat, &revealed)
        .into_iter()
        .filter(|p| !posted.contains(p))
        .collect()
}

fn street_owed(view: &Json) -> Option<(usize, u128)> {
    let bets = view.get("bets")?;
    let seat = bets.get("toAct").and_then(Json::as_int)? as usize;
    let bet: Vec<u128> = bets
        .get("bet")
        .and_then(Json::as_arr)?
        .iter()
        .filter_map(|v| v.as_str().and_then(|s| s.parse().ok()))
        .collect();
    Some((seat, bet.iter().max().copied().unwrap_or(0) - bet[seat]))
}

fn act_call(dev: &mut SeatDevice, table: u64, action: Action) -> Call {
    dev.seq += 1;
    Call::Play(PlayCall::Act {
        table,
        seq: dev.seq,
        action: action.to_json().canonical(),
    })
}

fn post_for(dev: &mut SeatDevice, table: u64, seat: usize, view: &Json) -> Option<Call> {
    let h = hash_of(view);
    match view.get("phase").and_then(Json::as_str).unwrap_or("") {
        "key" => {
            let pop = key::prove_pop(&h, seat as u8, &dev.x);
            Some(act_call(
                dev,
                table,
                Action::new("key")
                    .with_str("pub", &hex(&group::point_encode(&dev.y)))
                    .with_str("pop", &hex(&key::pop_encode(&pop))),
            ))
        }
        "shuffle0" | "shuffle1" => {
            let inn = current_deck(view);
            let perm_seed = ctx::keccak(&[&h, b"localnet-perm", &[seat as u8]]);
            let mask_seed = ctx::keccak(&[&h, b"localnet-masks", &[seat as u8]]);
            let aux_seed = ctx::keccak(&[&h, b"localnet-aux", &[seat as u8]]);
            let (out, proof) = shuffle::prove_shuffle_with_seed(
                &h,
                &inn,
                &shuffle::sample_perm(&perm_seed),
                &shuffle::sample_masks(&mask_seed),
                &joint_of(view),
                &aux_seed,
            )
            .expect("real Bayer-Groth shuffle proves");
            Some(act_call(
                dev,
                table,
                Action::new("shuffle")
                    .with_str("deck", &hex(&deck::deck_encode(&out)))
                    .with_str("proof", &hex(&proof)),
            ))
        }
        "holes" | "board:flop" | "board:turn" | "board:river" | "runout" | "showdown" => {
            let of = want(view, seat);
            if of.is_empty() {
                return None;
            }
            let deck_ = current_deck(view);
            let mut tokens = Vec::new();
            let mut proofs = Vec::new();
            for &pos in &of {
                let (t, pr) = reveal::prove_token(
                    &h,
                    seat as u8,
                    pos,
                    &dev.y,
                    &deck_[pos as usize].u,
                    &dev.x,
                )
                .expect("token proves");
                tokens.extend_from_slice(&group::point_encode(&t));
                proofs.extend_from_slice(&reveal::dleq_encode(&pr));
            }
            Some(act_call(
                dev,
                table,
                Action::new("token")
                    .with_str(
                        "of",
                        &of.iter()
                            .map(|p| p.to_string())
                            .collect::<Vec<_>>()
                            .join(","),
                    )
                    .with_str("tokens", &hex(&tokens))
                    .with_str("proofs", &hex(&proofs)),
            ))
        }
        _ => None,
    }
}

fn seat_two_on_localnet(sim: &mut Sim) -> (u64, Vec<SeatDevice>) {
    let k0 = sim.local.player_key(0);
    let k1 = sim.local.player_key(1);
    let c0 = Call::Enter {
        lobby: Lobby { tier: 0, room: 0 },
        commit: commit_of(&secret_of(&k0, 0)),
        pinned: sim.chain.config.rules_hash,
        game: Some(POKER_HU),
    };
    let c1 = Call::Enter {
        lobby: Lobby { tier: 0, room: 0 },
        commit: commit_of(&secret_of(&k1, 0)),
        pinned: sim.chain.config.rules_hash,
        game: Some(POKER_HU),
    };
    let txs = sim.sign(vec![(&k0, c0), (&k1, c1)]);
    let entered = sim.block(200, txs);
    assert!(
        entered.receipts.iter().all(|r| r.ok),
        "both players entered: {:?}",
        entered.receipts
    );
    for _ in 0..20 {
        let out = sim.block(200, Vec::new());
        for note in &out.notes {
            if let Note::Table(TableEvent::Seated { table, seats, .. }) = note {
                let devices = seats
                    .iter()
                    .enumerate()
                    .map(|(i, acct)| {
                        let signer = if AccountId(key_of(&k0.public_key())) == *acct {
                            k0.clone()
                        } else {
                            k1.clone()
                        };
                        let (x, y) = key::share_from_seed(&[0x70 + i as u8; 32], i as u8);
                        SeatDevice {
                            signer,
                            account: *acct,
                            x,
                            y,
                            seq: 0,
                            heat: 0,
                        }
                    })
                    .collect();
                return (*table, devices);
            }
        }
    }
    panic!("poker table never seated on localnet");
}

fn drive_localnet_hand(
    sim: &mut Sim,
    genesis_chain: &mine_node::exec::Chain,
    table: u64,
    devices: &mut [SeatDevice],
    restart_at_phase: Option<&str>,
    posts: impl Fn(&str, usize) -> bool,
    street: impl Fn(&Json, usize) -> Action,
) -> (Vec<u128>, bool) {
    let mut restarted = false;
    let mut opened_round = None;
    let mut all_outcomes: Vec<Outcome> = Vec::new();
    let mut raised_preflop = false;
    let mut posted_shuffle = [false; 2];

    for _ in 0..3_000 {
        let Some(t) = sim.chain.tables.table(table) else {
            break;
        };
        let stage = t.stage.clone();
        // Assert no card secrets ever appear in the table's committed leaf bytes.
        let leaf_str = String::from_utf8(t.leaf()).expect("leaf is utf8");
        for d in devices.iter() {
            let x_hex = hex(&group::scalar_encode(&d.x));
            assert!(
                !leaf_str.contains(&x_hex),
                "card secret leaked into committed table leaf"
            );
        }

        let mut pending: Vec<(usize, Call)> = Vec::new();
        match stage {
            Stage::Play => {
                let view = table_view(sim, table);
                let phase = view
                    .get("phase")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_string();

                // Mid-hand validator snapshot + restart verification.
                if let Some(target_phase) = restart_at_phase {
                    if !restarted && phase == target_phase {
                        let snap = sim.chain.state_bytes();
                        let restored = genesis_chain
                            .restore(&snap)
                            .expect("mid-hand validator snapshot restores");
                        assert_eq!(
                            restored.root(),
                            sim.chain.root(),
                            "restored validator root matches live root at {phase}"
                        );
                        sim.chain = restored;
                        restarted = true;
                    }
                }

                match phase.as_str() {
                    "key" => {
                        let pubs: Vec<bool> = view
                            .get("pubs")
                            .and_then(Json::as_arr)
                            .unwrap()
                            .iter()
                            .map(|p| !matches!(p, Json::Null))
                            .collect();
                        for i in 0..2 {
                            if !pubs[i] && posts(&phase, i) {
                                if let Some(c) = post_for(&mut devices[i], table, i, &view) {
                                    pending.push((i, c));
                                }
                            }
                        }
                    }
                    "shuffle0" | "shuffle1" => {
                        let i = usize::from(phase == "shuffle1");
                        if !posted_shuffle[i] && posts(&phase, i) {
                            if let Some(c) = post_for(&mut devices[i], table, i, &view) {
                                posted_shuffle[i] = true;
                                pending.push((i, c));
                            }
                        }
                    }
                    "preflop" | "flop" | "turn" | "river" => {
                        if let Some((i, _)) = street_owed(&view) {
                            if posts(&phase, i) {
                                let act = if phase == "preflop" && !raised_preflop {
                                    raised_preflop = true;
                                    street(&view, i)
                                } else {
                                    match street_owed(&view) {
                                        Some((_, 0)) => Action::new("check"),
                                        _ => Action::new("call"),
                                    }
                                };
                                let c = act_call(&mut devices[i], table, act);
                                pending.push((i, c));
                            }
                        }
                    }
                    _ => {
                        for i in 0..2 {
                            if posts(&phase, i) {
                                if let Some(c) = post_for(&mut devices[i], table, i, &view) {
                                    pending.push((i, c));
                                }
                            }
                        }
                    }
                }
            }
            Stage::Opening { round, .. } if opened_round != Some(round) => {
                opened_round = Some(round);
                for (i, d) in devices.iter().enumerate() {
                    let link =
                        link_at(&secret_of(&d.signer, d.heat), round).expect("valid opening link");
                    pending.push((i, Call::Play(PlayCall::Open { table, round, link })));
                }
            }
            Stage::Delay { round, input, .. } => {
                let out = HashDelay {
                    steps: sim.chain.config.node.delay_steps,
                }
                .eval(&input);
                pending.push((
                    0,
                    Call::Delay {
                        table,
                        round,
                        value: out.value,
                        proof: out.proof,
                    },
                ));
            }
            _ => {}
        }

        let signed = if pending.is_empty() {
            Vec::new()
        } else {
            let calls: Vec<(&ed25519::PrivateKey, Call)> = pending
                .into_iter()
                .map(|(i, c)| (&devices[i].signer, c))
                .collect();
            sim.sign(calls)
        };
        let outcome = sim.block(200, signed);
        assert!(
            outcome.receipts.iter().all(|r| r.ok),
            "every signed poker call accepted: {:?}",
            outcome.receipts
        );
        all_outcomes.push(outcome);
    }

    assert!(
        sim.chain.tables.table(table).is_none(),
        "poker table settled and closed"
    );
    let split = all_outcomes
        .iter()
        .flat_map(|o| o.notes.iter())
        .find_map(|n| match n {
            Note::Table(TableEvent::Settled {
                table: t, split, ..
            }) if *t == table => Some(split.clone()),
            _ => None,
        })
        .expect("Settled event emitted");
    (split, restarted)
}

#[test]
fn localnet_heads_up_hand_showdown_and_mid_hand_restart_with_real_proofs() {
    let Some((mut sim, genesis_chain)) = poker_sim() else {
        return;
    };
    let total_supply = invariants::total_mine(&sim.chain.kernel) + sim.chain.kernel.supply.burned;
    let (table, mut devices) = seat_two_on_localnet(&mut sim);
    let before: Vec<u128> = devices.iter().map(|d| mine_of(&sim, &d.account)).collect();
    let pool = sim.chain.kernel.tables.values().next().unwrap().pool;
    assert_eq!(pool, 2 * MINE);

    // Play a full hand from Keys -> real Shuffle 0 -> real Shuffle 1 -> Holes -> Preflop raise
    // -> Flop -> Turn -> River -> Showdown, with a mid-hand validator snapshot+restart at preflop.
    let (split, restarted) = drive_localnet_hand(
        &mut sim,
        &genesis_chain,
        table,
        &mut devices,
        Some("preflop"),
        |_, _| true,
        |_view, _| Action::new("raise").with_str("amount", &(MINE / 25).to_string()),
    );
    assert!(restarted, "validator restarted cleanly mid-hand at preflop");
    assert_eq!(split.len(), 2);

    // Every balance moved cleanly; total MINE + burned conserved; zero residual holds/tables.
    for (i, d) in devices.iter().enumerate() {
        assert_eq!(mine_of(&sim, &d.account) - before[i], split[i]);
    }
    assert_eq!(
        invariants::total_mine(&sim.chain.kernel) + sim.chain.kernel.supply.burned,
        total_supply
    );
    invariants::check_state(&sim.chain.kernel).expect("kernel invariants hold");
    assert!(sim.chain.kernel.tables.is_empty() && sim.chain.kernel.holds.is_empty());
}

#[test]
fn localnet_heads_up_disconnect_forfeit_with_real_proofs() {
    let Some((mut sim, genesis_chain)) = poker_sim() else {
        return;
    };
    let total_supply = invariants::total_mine(&sim.chain.kernel) + sim.chain.kernel.supply.burned;
    let (table, mut devices) = seat_two_on_localnet(&mut sim);
    let before: Vec<u128> = devices.iter().map(|d| mine_of(&sim, &d.account)).collect();

    // Both seats post keys and REAL Bayer-Groth shuffles; seat 1 disconnects at the Holes
    // token boundary and forfeits the committed blinds pot to seat 0.
    let (split, _) = drive_localnet_hand(
        &mut sim,
        &genesis_chain,
        table,
        &mut devices,
        None,
        |phase, seat| seat == 0 || matches!(phase, "key" | "shuffle0" | "shuffle1"),
        |_, _| Action::new("call"),
    );
    assert_eq!(split.len(), 2);
    assert!(
        split[0] > split[1],
        "honest seat 0 won the forfeited pot: {split:?}"
    );
    for (i, d) in devices.iter().enumerate() {
        assert_eq!(mine_of(&sim, &d.account) - before[i], split[i]);
    }
    assert_eq!(
        invariants::total_mine(&sim.chain.kernel) + sim.chain.kernel.supply.burned,
        total_supply
    );
    invariants::check_state(&sim.chain.kernel).expect("kernel invariants hold");
    assert!(sim.chain.kernel.tables.is_empty() && sim.chain.kernel.holds.is_empty());
}
