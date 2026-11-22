//! The heads-up Hold'em harness of POKER-HEADSUP §9: a real table on the real layer, driven by
//! calls a seat's device would send — key posts with proofs of possession, toy shuffle proofs
//! (marked `toy`: the real backend is §3's open gate), DLEQ decryption tokens and bets — until
//! the hand's terminal `CashOut` leaves the table through `TableInput::SettlePot`, exactly
//! once. The §8 disconnect rows run here too, with no network at all.
//!
//! Compiled only where the catalogue carries poker: the `toy` shuffle backend exists solely in
//! test/dev builds (`toy` + debug assertions + a dev-derived profile), so a release-derived test
//! run skips this file.
#![cfg(all(feature = "toy", debug_assertions, poker_dev_profile))]
mod common;
use common::*;
use mine_core::{hex, parse_hex, Action, Json};
use mine_kernel::{apply_in_place, AccountId, BlockInputs, Effect, Item, TableId, TableInput};
use mine_poker_crypto::group::{Scalar, G1};
use mine_poker_crypto::{deck, group, key, reveal, shuffle};
use mine_table::games::POKER_HU;
use mine_table::{Delay, PlayCall};

/// A seat's device: its account key and the card secret `x` that never leaves it.
struct Player {
    key: AccountId,
    x: Scalar,
    y: G1,
    seq: u64,
}

fn players(table_seats: &[AccountId]) -> Vec<Player> {
    table_seats
        .iter()
        .enumerate()
        .map(|(i, &key)| {
            let (x, y) = key::share_from_seed(&[0x5e + i as u8; 32], i as u8);
            Player { key, x, y, seq: 0 }
        })
        .collect()
}

/// The table's public view of the hand (`state.view`, not the leaf).
fn table_view(sim: &Sim, table: u64) -> Json {
    sim.tables
        .table(table)
        .unwrap()
        .view(None, sim.tables.clock)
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

fn current_deck(view: &Json) -> [mine_poker_crypto::deck::Cipher; 52] {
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

fn ints(view: &Json, key: &str, inner: &str) -> Vec<(i64, u8)> {
    view.get(key)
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

/// The positions `seat` owes tokens for, mirroring `HandState::required`.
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

/// Positions `seat` still owes in this phase (its `token` call's exact `of`).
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

fn act(p: &mut Player, table: u64, action: Action) -> Send {
    p.seq += 1;
    Send::Play(
        p.key,
        PlayCall::Act {
            table,
            seq: p.seq,
            action: action.to_json().canonical(),
        },
    )
}

/// What the seat sends for the phase in `view`, if anything.
fn post_for(p: &mut Player, table: u64, i: usize, view: &Json) -> Option<Send> {
    let h = hash_of(view);
    match view.get("phase").and_then(Json::as_str).unwrap_or("") {
        "key" => {
            let pop = key::prove_pop(&h, i as u8, &p.x);
            Some(act(
                p,
                table,
                Action::new("key")
                    .with_str("pub", &hex(&group::point_encode(&p.y)))
                    .with_str("pop", &hex(&key::pop_encode(&pop))),
            ))
        }
        "shuffle0" | "shuffle1" => {
            let inn = current_deck(view);
            let perm_seed = mine_poker_crypto::ctx::keccak(&[&h, b"table-perm", &[i as u8]]);
            let mask_seed = mine_poker_crypto::ctx::keccak(&[&h, b"table-masks", &[i as u8]]);
            let (out, proof) = shuffle::prove_shuffle(
                &h,
                &inn,
                &shuffle::sample_perm(&perm_seed),
                &shuffle::sample_masks(&mask_seed),
                &joint_of(view),
            )
            .unwrap();
            Some(act(
                p,
                table,
                Action::new("shuffle")
                    .with_str("deck", &hex(&deck::deck_encode(&out)))
                    .with_str("proof", &hex(&proof)),
            ))
        }
        "holes" | "board:flop" | "board:turn" | "board:river" | "runout" | "showdown" => {
            let of = want(view, i);
            if of.is_empty() {
                return None;
            }
            let deck_ = current_deck(view);
            let mut tokens = Vec::new();
            let mut proofs = Vec::new();
            for &pos in &of {
                let (t, pr) =
                    reveal::prove_token(&h, i as u8, pos, &p.y, &deck_[pos as usize].u, &p.x)
                        .expect("token proves");
                tokens.extend_from_slice(&group::point_encode(&t));
                proofs.extend_from_slice(&reveal::dleq_encode(&pr));
            }
            Some(act(
                p,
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

/// What `seat` owes on this street (level minus its own bet), or None if not to act.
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

/// Play the table's hand to its end: `posts(phase, seat)` says whether a seat sends its posts
/// (a §8 disconnect says no); `street` chooses the betting action for the seat to act. Every
/// other block is a plain tick. Returns the Settled event's split.
fn play_hand(
    sim: &mut Sim,
    table: u64,
    mut players: Vec<Player>,
    posts: impl Fn(&str, usize) -> bool,
    street: impl Fn(&Json, usize) -> Action,
) -> Vec<u128> {
    for _ in 0..2_000 {
        let Some(t) = sim.tables.table(table) else {
            break;
        };
        let summary = t.summary();
        let stage = summary
            .get("stage")
            .and_then(|s| s.get("t"))
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let mut sends = Vec::new();
        match stage.as_str() {
            "play" => {
                let view = table_view(sim, table);
                let phase = view
                    .get("phase")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_string();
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
                                sends.extend(post_for(&mut players[i], table, i, &view));
                            }
                        }
                    }
                    "shuffle0" | "shuffle1" => {
                        let i = (phase == "shuffle1") as usize;
                        if posts(&phase, i) {
                            sends.extend(post_for(&mut players[i], table, i, &view));
                        }
                    }
                    "preflop" | "flop" | "turn" | "river" => {
                        if let Some((i, _)) = street_owed(&view) {
                            if posts(&phase, i) {
                                sends.push(act(&mut players[i], table, street(&view, i)));
                            }
                        }
                    }
                    _ => {
                        for (i, player) in players.iter_mut().enumerate().take(2) {
                            if posts(&phase, i) {
                                sends.extend(post_for(player, table, i, &view));
                            }
                        }
                    }
                }
            }
            "opening" => {
                let round = summary
                    .get("stage")
                    .and_then(|s| s.get("round"))
                    .and_then(Json::as_int)
                    .unwrap_or(0) as u32;
                for p in &players {
                    sends.push(sim.open(p.key, table, round));
                }
            }
            "delay" => {
                let (_, r, input) = sim
                    .tables
                    .delays_wanted()
                    .into_iter()
                    .find(|(t, _, _)| *t == table)
                    .unwrap();
                sends.push(Send::Delay(table, r, DELAY.eval(&input)));
            }
            _ => {}
        }
        sim.block(200, sends);
    }
    assert!(sim.tables.table(table).is_none(), "the heat ended");
    let (scores, _, split) = settled(&sim.events, table).expect("the table settled");
    let _ = scores;
    split
}

fn poker_rules() -> impl FnOnce(&mut mine_table::Rules) {
    |r: &mut mine_table::Rules| {
        for tier in &mut r.tiers {
            tier.rotation = vec![POKER_HU];
        }
        r.lowest_seats = 2;
    }
}

fn seat_two(sim: &mut Sim) -> (u64, Vec<Player>) {
    sim.block(200, vec![sim.enter(user(0), 0), sim.enter(user(1), 0)]);
    let out = sim.block(200, Vec::new());
    let (table, keys) = seated(&out).into_iter().next().expect("a table seats");
    (table, players(&keys))
}

/// §9's first harness test: a heads-up hand plays to showdown on a real table and settles
/// through `SettlePot` exactly once.
#[test]
fn a_heads_up_hand_settles_once() {
    let mut sim = Sim::new(2, poker_rules());
    let (table, players) = seat_two(&mut sim);
    let keys: Vec<AccountId> = players.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    // Every street matches the bets: the hand runs to showdown.
    let split = play_hand(
        &mut sim,
        table,
        players,
        |_, _| true,
        |view, _| match street_owed(view) {
            Some((_, 0)) => Action::new("check"),
            _ => Action::new("call"),
        },
    );
    assert_eq!(split.len(), 2);
    // The pot is settled once: the kernel's PotPaid named it and the pool less the rake is
    // exactly what the seats were paid.
    let fx = sim
        .effects
        .iter()
        .find(|e| matches!(e, Effect::PotPaid { .. }))
        .cloned()
        .expect("the pot was paid");
    let Effect::PotPaid {
        pot,
        paid,
        rake_by_seat,
        ..
    } = fx
    else {
        unreachable!()
    };
    assert!(pot > 0, "a showdown hand has a pot");
    assert_eq!(
        paid,
        split.iter().sum::<u128>(),
        "the split is what was paid"
    );
    for (i, s) in split.iter().enumerate() {
        assert_eq!(sim.mine_of(&keys[i]) - held[i], *s, "seat {i} was paid");
    }
    // Exactly once: a second identical input is refused — the table no longer exists.
    let inputs = BlockInputs {
        height: sim.kernel.height + 1,
        time_ms: sim.time_ms,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Table(TableInput::SettlePot {
            table: TableId(table),
            pot,
            split: split.clone(),
            rake_by_seat: rake_by_seat.clone(),
        })],
    };
    let fx = apply_in_place(&mut sim.kernel, &inputs);
    assert!(
        fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "a second SettlePot refuses: {fx:?}"
    );
    assert!(!fx.iter().any(|e| matches!(e, Effect::PotPaid { .. })));
}

/// §8's disconnect row at the token boundary: a seat that withholds the posts it owes
/// concedes like a fold — the pot pays the seat that posted.
#[test]
fn a_disconnected_seat_forfeits_its_hand() {
    let mut sim = Sim::new(2, poker_rules());
    let (table, players) = seat_two(&mut sim);
    // Seat 1 plays through the keys and its shuffle, then goes silent at the token boundary.
    let split = play_hand(
        &mut sim,
        table,
        players,
        |phase, i| {
            i == 0
                || !matches!(
                    phase,
                    "holes"
                        | "board:flop"
                        | "board:turn"
                        | "board:river"
                        | "runout"
                        | "showdown"
                        | "preflop"
                        | "flop"
                        | "turn"
                        | "river"
                )
        },
        |_, _| Action::new("call"),
    );
    assert_eq!(split.len(), 2);
    let pot = sim
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::PotPaid { pot, .. } => Some(*pot),
            _ => None,
        })
        .expect("the pot was paid");
    // The blinds were committed before the silence: the forfeit pays a real pot to seat 0.
    assert!(pot > 0);
    assert!(split[0] > split[1], "seat 0 took the pot: {split:?}");
}

/// §8's pre-boundary row: both seats silent from the start — the hand aborts, `pot: 0`, and
/// every buy-in returns whole.
#[test]
fn a_silent_table_aborts_and_returns() {
    let mut sim = Sim::new(2, poker_rules());
    let (table, players) = seat_two(&mut sim);
    let keys: Vec<AccountId> = players.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    // Nobody posts anything. Openings still land (the opening window lapses and the round
    // seed arrives regardless), then the Keys close aborts the hand.
    let split = play_hand(
        &mut sim,
        table,
        players,
        |_, _| false,
        |_, _| unreachable!(),
    );
    let pot = sim
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::PotPaid { pot, .. } => Some(*pot),
            _ => None,
        })
        .expect("the abort still settles");
    assert_eq!(pot, 0, "an abort's pot is zero");
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(
            held[i] + split[i],
            sim.mine_of(k),
            "seat {i} was returned in full"
        );
    }
}
