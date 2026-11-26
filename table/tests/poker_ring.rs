//! Ring Hold'em on the real table layer (D-420): 6- and 10-seat hands driven by the calls a
//! seat's device would send (key shares with proofs of possession, toy shuffle proofs, DLEQ
//! tokens, bets) until the hand leaves through `TableInput::SettlePot`.
//!
//! Compiled only where the catalogue carries poker (the `toy` shuffle backend exists solely in
//! test/dev builds), like `tests/poker.rs`.
#![cfg(all(feature = "toy", debug_assertions, poker_dev_profile))]
mod common;
use common::*;
use mine_core::{hex, parse_hex, Action, Json};
use mine_kernel::{AccountId, Effect, GameId};
use mine_poker_crypto::group::{Scalar, G1};
use mine_poker_crypto::{deck, group, key, reveal, shuffle};
use mine_table::games::{POKER_10MAX, POKER_6MAX};
use mine_table::{Delay, PlayCall, Tables};

/// A seat's device: its account key and the card secret that never leaves it.
struct Player {
    key: AccountId,
    x: Scalar,
    y: G1,
    seq: u64,
}

fn players(keys: &[AccountId]) -> Vec<Player> {
    keys.iter()
        .enumerate()
        .map(|(i, &key)| {
            let (x, y) = key::share_from_seed(&[0x5e + i as u8; 32], i as u8);
            Player { key, x, y, seq: 0 }
        })
        .collect()
}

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
    pubs[1..].iter().fold(pubs[0], |a, p| group::add(&a, p))
}

fn list(view: &Json, key: &str) -> Vec<(i64, i64)> {
    view.get(key)
        .and_then(Json::as_arr)
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    Some((
                        t.get("seat").and_then(Json::as_int).unwrap_or(-1),
                        t.get("pos").and_then(Json::as_int)?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn flags(view: &Json, key: &str) -> Vec<bool> {
    view.get(key)
        .and_then(Json::as_arr)
        .map(|a| a.iter().map(|b| b.as_bool().unwrap_or(false)).collect())
        .unwrap_or_default()
}

/// The positions `seat` owes in this phase, mirroring `RingState::required`.
fn want(view: &Json, seat: usize, n: usize) -> Vec<u8> {
    let phase = view.get("phase").and_then(Json::as_str).unwrap_or("");
    let revealed: Vec<u8> = list(view, "revealed").iter().map(|(_, p)| *p as u8).collect();
    let posted: Vec<u8> = list(view, "tokens")
        .iter()
        .filter(|(s, _)| *s == seat as i64)
        .map(|(_, p)| *p as u8)
        .collect();
    let b = 2 * n as u8;
    let folded = flags(view, "folded").get(seat).copied().unwrap_or(false);
    let required: Vec<u8> = match phase {
        "holes" => (0..n)
            .filter(|&j| j != seat)
            .flat_map(|j| [j as u8, (j + n) as u8])
            .collect(),
        "board:flop" => vec![b, b + 1, b + 2],
        "board:turn" => vec![b + 3],
        "board:river" => vec![b + 4],
        "runout" => (b..b + 5).filter(|p| !revealed.contains(p)).collect(),
        "showdown" if !folded => vec![seat as u8, (seat + n) as u8],
        _ => Vec::new(),
    };
    required.into_iter().filter(|p| !posted.contains(p)).collect()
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

/// What seat `i` sends for the phase in `view`, if anything.
fn post_for(p: &mut Player, table: u64, i: usize, n: usize, view: &Json) -> Option<Send> {
    let h = hash_of(view);
    let phase = view.get("phase").and_then(Json::as_str).unwrap_or("");
    if phase == "key" {
        let pubs = view.get("pubs").and_then(Json::as_arr).unwrap();
        if !matches!(pubs[i], Json::Null) {
            return None;
        }
        let pop = key::prove_pop(&h, i as u8, &p.x);
        return Some(act(
            p,
            table,
            Action::new("key")
                .with_str("pub", &hex(&group::point_encode(&p.y)))
                .with_str("pop", &hex(&key::pop_encode(&pop))),
        ));
    }
    if let Some(s) = phase.strip_prefix("shuffle") {
        if s.parse::<usize>().ok() != Some(i) {
            return None;
        }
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
        return Some(act(
            p,
            table,
            Action::new("shuffle")
                .with_str("deck", &hex(&deck::deck_encode(&out)))
                .with_str("proof", &hex(&proof)),
        ));
    }
    let of = want(view, i, n);
    if of.is_empty() {
        return None;
    }
    let deck_ = current_deck(view);
    let mut tokens = Vec::new();
    let mut proofs = Vec::new();
    for &pos in &of {
        let (t, pr) = reveal::prove_token(&h, i as u8, pos, &p.y, &deck_[pos as usize].u, &p.x)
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
                &of.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(","),
            )
            .with_str("tokens", &hex(&tokens))
            .with_str("proofs", &hex(&proofs)),
    ))
}

/// The seat whose turn it is and what it owes, on a street.
fn street_owed(view: &Json) -> Option<(usize, u128)> {
    let bets = view.get("bets")?;
    let seat = bets.get("toAct").and_then(Json::as_int)? as usize;
    // Between one turn's end and the next turn's phase nobody may act yet.
    if view.get("turn").and_then(Json::as_int) != Some(seat as i64) {
        return None;
    }
    let bet: Vec<u128> = bets
        .get("bet")
        .and_then(Json::as_arr)?
        .iter()
        .filter_map(|v| v.as_str().and_then(|s| s.parse().ok()))
        .collect();
    Some((seat, bet.iter().max().copied().unwrap_or(0) - bet[seat]))
}

/// What a hand left behind: its split, and the table's leaf after every block it was open.
struct Played {
    split: Vec<u128>,
    leaves: Vec<Vec<u8>>,
    /// Every phase the hand was seen in.
    phases: std::collections::BTreeSet<String>,
}

/// Play the table's hand to its end. `posts(phase, seat)` says whether a seat sends what it
/// owes (a silent device says no); `street` chooses the betting action of the seat to act.
/// With `restore`, the table layer is read back from its own bytes after every block.
fn play_hand(
    sim: &mut Sim,
    table: u64,
    mut players: Vec<Player>,
    posts: impl Fn(&str, usize) -> bool,
    street: impl Fn(&Json, usize) -> Action,
) -> Played {
    let n = players.len();
    let mut leaves = Vec::new();
    let mut phases = std::collections::BTreeSet::new();
    for _ in 0..4_000 {
        let Some(t) = sim.tables.table(table) else {
            break;
        };
        leaves.push(t.leaf());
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
                phases.insert(phase.clone());
                match phase.as_str() {
                    "preflop" | "flop" | "turn" | "river" => {
                        if let Some((i, _)) = street_owed(&view) {
                            if posts(&phase, i) {
                                sends.push(act(&mut players[i], table, street(&view, i)));
                            }
                        }
                    }
                    _ => {
                        for (i, player) in players.iter_mut().enumerate() {
                            if posts(&phase, i) {
                                sends.extend(post_for(player, table, i, n, &view));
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
    assert!(sim.tables.table(table).is_none(), "the hand ended");
    let (_, _, split) = settled(&sim.events, table).expect("the table settled");
    Played {
        split,
        leaves,
        phases,
    }
}

fn ring_rules(game: GameId, seats: usize) -> impl FnOnce(&mut mine_table::Rules) {
    move |r: &mut mine_table::Rules| {
        for tier in &mut r.tiers {
            tier.rotation = vec![game];
        }
        r.lowest_seats = seats;
    }
}

/// `n` funded users buy in at the lowest tier and are seated at one ring table.
fn seat_ring(game: GameId, n: usize, restore: bool) -> (Sim, u64, Vec<Player>) {
    let mut sim = Sim::new(n as u32, ring_rules(game, n));
    sim.restore = restore;
    let enters = (0..n as u32).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, enters);
    let mut out = sim.block(200, Vec::new());
    out.extend(sim.block(200, Vec::new()));
    let (table, keys) = seated(&out).into_iter().next().expect("a table seats");
    assert_eq!(keys.len(), n, "every buy-in sits at one table");
    let ps = players(&keys);
    (sim, table, ps)
}

fn check_or_call(view: &Json, _: usize) -> Action {
    match street_owed(view) {
        Some((_, 0)) => Action::new("check"),
        _ => Action::new("call"),
    }
}

/// The pot left the table once, and every seat was paid its split.
fn assert_paid_once(sim: &Sim, keys: &[AccountId], held: &[u128], split: &[u128]) {
    let paid: Vec<&Effect> = sim
        .effects
        .iter()
        .filter(|e| matches!(e, Effect::PotPaid { .. }))
        .collect();
    assert_eq!(paid.len(), 1, "the pot is paid once");
    let Effect::PotPaid { paid: total, .. } = paid[0] else {
        unreachable!()
    };
    assert_eq!(*total, split.iter().sum::<u128>());
    for (i, s) in split.iter().enumerate() {
        assert_eq!(sim.mine_of(&keys[i]) - held[i], *s, "seat {i} was paid");
    }
}

fn hand_to_showdown(game: GameId, n: usize) {
    let (mut sim, table, ps) = seat_ring(game, n, false);
    let keys: Vec<AccountId> = ps.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    let played = play_hand(&mut sim, table, ps, |_, _| true, check_or_call);
    assert!(played.phases.contains("showdown"), "{:?}", played.phases);
    assert_eq!(played.split.len(), n);
    // Everyone limped and checked down: every seat put in one big blind.
    let buy_in = sim.kernel.params.tiers[0];
    let pool = buy_in * n as u128;
    let paid: u128 = played.split.iter().sum();
    assert!(paid < pool && paid > pool - buy_in, "only the rake left the pool");
    assert_paid_once(&sim, &keys, &held, &played.split);
}

/// A six-seat hand deals every seat its holes, runs four streets and pays at showdown.
#[test]
fn a_six_seat_hand_goes_to_showdown_and_settles_once() {
    hand_to_showdown(POKER_6MAX, 6);
}

/// Ten seats: twenty hole positions, five board, every one opened by ten tokens.
#[test]
fn a_ten_seat_hand_goes_to_showdown_and_settles_once() {
    hand_to_showdown(POKER_10MAX, 10);
}

/// Three or more all-ins: four seats shove preflop, two fold, and the board runs out. Every
/// stack starts equal (one buy-in each), so the all-ins make one contested pot here; unequal
/// layers are `ring_rules`' unit tests.
#[test]
fn three_or_more_all_ins_run_the_board_out_and_conserve_the_pool() {
    let (mut sim, table, ps) = seat_ring(POKER_6MAX, 6, false);
    let keys: Vec<AccountId> = ps.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    let played = play_hand(
        &mut sim,
        table,
        ps,
        |_, _| true,
        |view, seat| {
            let folded = flags(view, "folded").iter().filter(|f| **f).count();
            if seat % 3 == 2 && folded < 2 {
                Action::new("fold")
            } else if street_owed(view).is_some_and(|(_, owed)| owed == 0) {
                Action::new("check")
            } else {
                Action::new("allin")
            }
        },
    );
    assert!(played.phases.contains("showdown"), "{:?}", played.phases);
    let buy_in = sim.kernel.params.tiers[0];
    // Two folded seats keep what they did not put in.
    let paid: u128 = played.split.iter().sum();
    assert!(paid <= 6 * buy_in && paid > 5 * buy_in);
    assert_paid_once(&sim, &keys, &held, &played.split);
}

/// D-475: a folded seat that withholds a board token pays a fixed 10 big blind penalty to the pot
/// (never its whole stack when it holds more) and is unseated, while the seats still in share the
/// pot plus the penalty equally.
#[test]
fn a_folded_seat_withholding_the_board_pays_ten_big_blinds_and_keeps_the_rest() {
    let (mut sim, table, ps) = seat_ring(POKER_6MAX, 6, false);
    let keys: Vec<AccountId> = ps.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    let button = table_view(&sim, table)
        .get("button")
        .and_then(Json::as_int)
        .unwrap() as usize;
    // Under the gun: posts no blind, folds preflop with its full 100 BB stack behind.
    let quitter = (button + 3) % 6;
    let played = play_hand(
        &mut sim,
        table,
        ps,
        move |phase, seat| !(seat == quitter && phase.starts_with("board")),
        move |view, seat| {
            if seat == quitter {
                Action::new("fold")
            } else {
                check_or_call(view, seat)
            }
        },
    );
    // The board never opened, so the hand never reached a showdown.
    assert!(!played.phases.contains("showdown"), "{:?}", played.phases);
    let buy_in = sim.kernel.params.tiers[0];
    let bb = buy_in / 100;
    // Folded seat pays exactly 10 BB (never its whole stack) and wins no pot share (no rake).
    assert_eq!(
        played.split[quitter],
        buy_in - 10 * bb,
        "folded withholder pays 10 BB, keeping 90 BB"
    );
    let others: Vec<u128> = (0..6)
        .filter(|&i| i != quitter)
        .map(|i| played.split[i])
        .collect();
    let (lo, hi) = (others.iter().min().unwrap(), others.iter().max().unwrap());
    // Equal parts, give or take the odd chips of the split and of the rake's apportionment.
    assert!(hi - lo <= 2, "the seats still in share equally: {others:?}");
    assert_paid_once(&sim, &keys, &held, &played.split);
}

/// D-475: a folded seat with fewer than 10 big blinds behind pays its whole remaining stack to the
/// pot when it withholds a token.
#[test]
fn a_short_stacked_folded_seat_withholding_pays_its_remaining_stack() {
    let (mut sim, table, ps) = seat_ring(POKER_6MAX, 6, false);
    let keys: Vec<AccountId> = ps.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    let button = table_view(&sim, table)
        .get("button")
        .and_then(Json::as_int)
        .unwrap() as usize;
    let sb = (button + 1) % 6;
    let bb_seat = (button + 2) % 6;
    let quitter = (button + 3) % 6;
    let buy_in = sim.kernel.params.tiers[0];
    let bb = buy_in / 100;
    let raise_to = (95 * bb).to_string();
    let played = play_hand(
        &mut sim,
        table,
        ps,
        // Folded quitter withholds on runout after folding with 5 BB left on the flop.
        move |phase, seat| !(seat == quitter && phase == "runout"),
        move |view, seat| {
            let phase = view.get("phase").and_then(Json::as_str).unwrap_or("");
            if phase == "preflop" {
                if seat == quitter {
                    Action::new("raise").with_str("amount", &raise_to)
                } else if seat == sb || seat == bb_seat {
                    check_or_call(view, seat)
                } else {
                    Action::new("fold")
                }
            } else if seat == quitter {
                Action::new("fold")
            } else {
                Action::new("allin")
            }
        },
    );
    assert!(!played.phases.contains("showdown"), "{:?}", played.phases);
    assert_eq!(
        played.split[quitter], 0,
        "folded seat with 5 BB (< 10 BB) behind forfeits its remaining 5 BB"
    );
    let diff = played.split[sb].abs_diff(played.split[bb_seat]);
    assert!(diff <= 2, "the two remaining live seats share equally");
    assert_paid_once(&sim, &keys, &held, &played.split);
}

/// D-475: a seat still in the hand that withholds a board token forfeits its stake in that hand to
/// the remaining seats (keeping its uncommitted stack) and is sat out.
#[test]
fn an_in_hand_seat_withholding_the_board_forfeits_its_stake_only_and_keeps_its_stack() {
    let (mut sim, table, ps) = seat_ring(POKER_6MAX, 6, false);
    let keys: Vec<AccountId> = ps.iter().map(|p| p.key).collect();
    let held: Vec<u128> = keys.iter().map(|k| sim.mine_of(k)).collect();
    let button = table_view(&sim, table)
        .get("button")
        .and_then(Json::as_int)
        .unwrap() as usize;
    let quitter = (button + 3) % 6;
    let buy_in = sim.kernel.params.tiers[0];
    let bb = buy_in / 100;
    let stake = 5 * bb;
    let raise_to = stake.to_string();
    let played = play_hand(
        &mut sim,
        table,
        ps,
        move |phase, seat| !(seat == quitter && phase.starts_with("board")),
        move |view, seat| {
            let phase = view.get("phase").and_then(Json::as_str).unwrap_or("");
            if phase == "preflop" && seat == quitter {
                Action::new("raise").with_str("amount", &raise_to)
            } else {
                check_or_call(view, seat)
            }
        },
    );
    assert!(!played.phases.contains("showdown"), "{:?}", played.phases);
    // In-hand withholder forfeits its 5 BB stake in the hand and keeps its 95 BB uncommitted stack.
    assert_eq!(
        played.split[quitter],
        buy_in - stake,
        "in-hand withholder forfeits only its hand stake"
    );
    let others: Vec<u128> = (0..6)
        .filter(|&i| i != quitter)
        .map(|i| played.split[i])
        .collect();
    let (lo, hi) = (others.iter().min().unwrap(), others.iter().max().unwrap());
    assert!(hi - lo <= 2, "the remaining seats share the pot equally: {others:?}");
    assert_paid_once(&sim, &keys, &held, &played.split);
}

/// A seat that sits out (silent on every turn, still auto-posting tokens) folds when its street
/// clock runs out, and the hand goes on without it.
#[test]
fn a_seat_that_sits_out_folds_on_its_clock_and_the_hand_goes_on() {
    let (mut sim, table, ps) = seat_ring(POKER_6MAX, 6, false);
    let button = table_view(&sim, table)
        .get("button")
        .and_then(Json::as_int)
        .unwrap() as usize;
    // The big blind: already has a blind committed, then sits out and folds on its clock.
    let away = (button + 2) % 6;
    let played = play_hand(
        &mut sim,
        table,
        ps,
        move |phase, seat| {
            seat != away || !matches!(phase, "preflop" | "flop" | "turn" | "river")
        },
        check_or_call,
    );
    assert!(played.phases.contains("showdown"), "{:?}", played.phases);
    let buy_in = sim.kernel.params.tiers[0];
    assert!(played.split[away] < buy_in, "the sitting-out seat lost its blind or limp");
}

/// Two nodes fed the same blocks hold the same table leaf after every block, and pay the same.
#[test]
fn a_ten_seat_hand_is_the_same_on_every_node() {
    let run = || {
        let (mut sim, table, ps) = seat_ring(POKER_10MAX, 10, false);
        play_hand(&mut sim, table, ps, |_, _| true, check_or_call)
    };
    let (a, b) = (run(), run());
    assert!(a.phases.contains("showdown"), "{:?}", a.phases);
    assert_eq!(a.leaves, b.leaves);
    assert_eq!(a.split, b.split);
}

/// A ring table read back from its snapshot after every block is the same table: the leaves and
/// the money match a run that never restored.
#[test]
fn a_ring_table_survives_a_snapshot_after_every_block() {
    let run = |restore: bool| {
        let (mut sim, table, ps) = seat_ring(POKER_6MAX, 6, restore);
        let played = play_hand(&mut sim, table, ps, |_, _| true, check_or_call);
        (played, sim.restored_in.clone())
    };
    let (plain, _) = run(false);
    let (restored, stages) = run(true);
    assert!(plain.phases.contains("showdown"), "{:?}", plain.phases);
    assert!(stages.contains("play"), "a snapshot was taken mid-hand");
    assert_eq!(plain.leaves, restored.leaves);
    assert_eq!(plain.split, restored.split);
}

/// The snapshot carries each table's seat count: a ten-seat table's bytes decode to ten seats
/// and encode back to the same bytes.
#[test]
fn a_ten_seat_snapshot_round_trips_with_its_seat_count() {
    let (mut sim, table, ps) = seat_ring(POKER_10MAX, 10, false);
    let mut players = ps;
    // Into the shuffles: ten key shares posted.
    for _ in 0..3 {
        let view = table_view(&sim, table);
        let sends = players
            .iter_mut()
            .enumerate()
            .filter_map(|(i, p)| post_for(p, table, i, 10, &view))
            .collect();
        sim.block(200, sends);
    }
    let bytes = sim.tables.encode();
    let back = Tables::decode(sim.tables.rules.clone(), &bytes).expect("the snapshot decodes");
    assert_eq!(back.table(table).unwrap().seats.len(), 10);
    assert_eq!(back.encode(), bytes);
    assert_eq!(back.table(table).unwrap().leaf(), sim.tables.table(table).unwrap().leaf());
}
