//! The three skill tables on the chain (`docs/build/CHAIN-TABLES.md`): Roulette with lanterns,
//! Dragon Tiger and Craps, played through the table layer as a seat's device plays them: a seal
//! in the sealed phase, a reveal in the window after it, a link for the round's seed.
//!
//! What is held here: a lone newcomer's table of each is seated with house seats and plays to
//! settlement, every view checked against the leaf; nothing of a sealed choice is in the state
//! while it can still be made; a seat that seals and stays silent loses what it could have
//! committed, scores nothing, and cannot know where its silence puts it; a seal cannot be copied,
//! replayed or reused; the round's luck
//! cannot be read from anything fixed before the windows close; a level score for a paid place is
//! played off, and the pool follows the tie round.
mod common;
use common::*;
use mine_core::{keccak256, rank_by, Action, Json};
use mine_kernel::{AccountId, GameId, RuleAccount, TxBody, MINE};
use mine_table::games::{
    game, SKILL_BLACKJACK, SKILL_CRAPS, SKILL_DRAGON_TIGER, SKILL_HOLD_THE_LINE, SKILL_ROULETTE,
    SKILL_THE_WELL,
};
use mine_table::{seal_and_reveal, Event, PlayCall};
use std::collections::BTreeSet;

fn with_house(users: u32) -> Sim {
    Sim::new(users, |r| {
        r.house_seats = true;
        r.house_floor = true;
    })
}

fn leaf(sim: &Sim, table: u64) -> Json {
    let bytes = sim.tables.table(table).unwrap().leaf();
    Json::parse(std::str::from_utf8(&bytes).unwrap()).unwrap()
}

/// The game's state as the table's leaf commits to it.
fn state(sim: &Sim, table: u64) -> Json {
    leaf(sim, table)
        .get("heat")
        .and_then(|h| h.get("state"))
        .unwrap()
        .clone()
}

fn phase_index(sim: &Sim, table: u64) -> usize {
    leaf(sim, table)
        .get("heat")
        .and_then(|h| h.get("phaseIndex"))
        .and_then(Json::as_int)
        .unwrap() as usize
}

fn stage(sim: &Sim, table: u64) -> String {
    let summary = sim.tables.table(table).unwrap().summary();
    summary
        .get("stage")
        .and_then(|s| s.get("t"))
        .and_then(Json::as_str)
        .unwrap()
        .to_string()
}

fn acting(sim: &Sim, table: u64) -> bool {
    let summary = sim.tables.table(table).unwrap().summary();
    summary.get("acting").and_then(Json::as_bool).unwrap()
}

fn round(sim: &Sim, table: u64) -> u32 {
    let summary = sim.tables.table(table).unwrap().summary();
    summary.get("round").and_then(Json::as_int).unwrap() as u32
}

fn house(sim: &Sim, table: u64) -> Vec<bool> {
    let t = sim.tables.table(table).unwrap();
    t.seats.iter().map(|s| s.house).collect()
}

fn keys(sim: &Sim, table: u64) -> Vec<AccountId> {
    let t = sim.tables.table(table).unwrap();
    t.seats.iter().map(|s| s.key).collect()
}

/// Every seat's view and a spectator's, checked against the table's own leaf as a light client
/// checks it.
fn check_views(sim: &Sim, table: u64) {
    let Some(t) = sim.tables.table(table) else {
        return;
    };
    let leaf = leaf(sim, table);
    let heat = leaf.get("heat").unwrap();
    let g = game(t.game).unwrap();
    for seat in (0..t.seats.len()).map(Some).chain([None]) {
        let view = t.view(seat, sim.tables.clock);
        let view = view.get("view").unwrap();
        if view.is_null() {
            continue;
        }
        assert_eq!((g.check_view)(heat, view, seat), Ok(()), "seat {seat:?}");
    }
}

fn act(sim: &mut Sim, who: AccountId, table: u64, action: &Action) -> Send {
    sim.seq += 1;
    Send::Play(
        who,
        PlayCall::Act {
            table,
            seq: sim.seq,
            action: action.to_json().canonical(),
        },
    )
}

/// What a seat seals, from the proven state, the round and its seat.
type Choose<'a> = dyn FnMut(&Json, u32, usize) -> Option<Vec<Action>> + 'a;

/// How a test's seats play a heat: what each seals (from the proven state, the round and its
/// seat), whether it reveals, and whether it opens its link.
struct Script<'a> {
    choose: &'a mut Choose<'a>,
    reveal: &'a mut dyn FnMut(u32, usize) -> bool,
    open: &'a mut dyn FnMut(u32, usize) -> bool,
    /// Called after every block while the table stands.
    watch: &'a mut dyn FnMut(&Sim),
}

/// Play the heat at `table` to its settlement, every person's seat sealing, revealing and opening
/// as the script says. Every send must be taken. Returns every event of the heat.
fn play_out(sim: &mut Sim, table: u64, script: Script) -> Vec<Event> {
    let mut all = Vec::new();
    let (mut sealed, mut revealed, mut opened) = (None, None, None);
    let mut reveals: Vec<(usize, AccountId, Action)> = Vec::new();
    for _ in 0..6_000 {
        if sim.tables.table(table).is_none() {
            break;
        }
        let (keys, house) = (keys(sim, table), house(sim, table));
        let (stage, round) = (stage(sim, table), round(sim, table));
        let mut sends = Vec::new();
        if stage == "play" && acting(sim, table) && sealed != Some(round) {
            sealed = Some(round);
            reveals.clear();
            let (state, phase) = (state(sim, table), phase_index(sim, table));
            for (seat, key) in keys.iter().enumerate() {
                if house[seat] {
                    continue;
                }
                if let Some(actions) = (script.choose)(&state, round, seat) {
                    let salt = keccak256(&[seat as u8, round as u8, 7]);
                    let (seal, reveal) = seal_and_reveal(table, phase, seat, &salt, &actions);
                    sends.push(act(sim, *key, table, &seal));
                    reveals.push((seat, *key, reveal));
                }
            }
        }
        if stage == "reveal" && revealed != Some(round) {
            revealed = Some(round);
            for (seat, key, reveal) in reveals.clone() {
                if (script.reveal)(round, seat) {
                    sends.push(act(sim, key, table, &reveal));
                }
            }
        }
        if stage == "opening" && opened != Some(round) {
            opened = Some(round);
            for (seat, key) in keys.iter().enumerate() {
                if !house[seat] && (script.open)(round, seat) {
                    sends.push(sim.open(*key, table, round));
                }
            }
        }
        all.extend(sim.block(200, sends));
        assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
        if sim.tables.table(table).is_some() {
            (script.watch)(sim);
        }
    }
    assert!(sim.tables.table(table).is_none(), "the heat ended");
    all
}

fn ints(j: &Json) -> Vec<i64> {
    j.as_arr()
        .unwrap()
        .iter()
        .map(|v| v.as_int().unwrap())
        .collect()
}

/// Sparks the seat holds, from the proven state.
fn held(state: &Json, seat: usize) -> i64 {
    ints(state.get("kit").unwrap().get("held").unwrap())[seat]
}

/// A choice sent once and once more for each spark the seat holds: every spark spent.
fn backed(action: Action, state: &Json, seat: usize) -> Vec<Action> {
    vec![action; 1 + held(state, seat) as usize]
}

/// What a person plays at each table, from the proven state: at Roulette its smallest lantern
/// left on a spot by its seat, at Dragon Tiger its lowest card on a side by its seat, at Craps a
/// choice by its seat and round; every spark it holds on it.
fn person(play: GameId, state: &Json, round: u32, seat: usize) -> Option<Vec<Action>> {
    if play == SKILL_BLACKJACK {
        // Hit under 17, else stand; a seat that is not in the hand has nothing to seal.
        let status = state.get("status")?.as_arr()?[seat].as_str()?;
        if status != "in" {
            return None;
        }
        let pips = |c: &i64| (c % 13 + 1).min(10);
        let hand = ints(&state.get("hands")?.as_arr()?[seat]);
        let hard: i64 = hand.iter().map(pips).sum();
        let total = if hand.iter().any(|c| pips(c) == 1) && hard + 10 <= 21 {
            hard + 10
        } else {
            hard
        };
        let first = state.get("step")?.as_int()? == 0 && state.get("kit")?.get("tie")?.is_null();
        let choice = if first && round % 5 == 3 {
            "dealer"
        } else if total < 17 {
            "hit"
        } else {
            "stand"
        };
        return Some(vec![bj_play(state, seat, choice)]);
    }
    if play == SKILL_THE_WELL {
        // A bucket by its seat and round, of those it holds (every one in the tie round).
        let tie = !state.get("kit")?.get("tie")?.is_null();
        let used = ints(&state.get("used")?.as_arr()?[seat]);
        let hand: Vec<i64> = (1..=7).filter(|b| tie || !used.contains(b)).collect();
        let b = hand[(seat + round as usize) % hand.len()];
        return Some(vec![Action::new(&format!("a{b}"))]);
    }
    if play == SKILL_HOLD_THE_LINE {
        // A depth by its seat and round, 1 to 6: no sparks to back it with.
        return Some(vec![Action::new(&format!(
            "d{}",
            (seat + round as usize) % 6 + 1
        ))]);
    }
    let action = if play == SKILL_ROULETTE {
        let tie = !state.get("kit")?.get("tie")?.is_null();
        let worth = if tie {
            1
        } else {
            *ints(&state.get("left")?.as_arr()?[seat]).iter().min()?
        };
        let spots = ["day", "night", "even", "dozen-1", "dozen-2", "high"];
        Action::new(spots[(seat + round as usize) % spots.len()]).with_int("worth", worth)
    } else if play == SKILL_DRAGON_TIGER {
        let tie = !state.get("kit")?.get("tie")?.is_null();
        let played = ints(&state.get("played")?.as_arr()?[seat]);
        let card = (1..=8).find(|c| tie || !played.contains(c))?;
        let side = if (seat + round as usize).is_multiple_of(2) {
            'd'
        } else {
            't'
        };
        Action::new(&format!("{side}{card}"))
    } else {
        let choices = ["pass", "dont", "y6", "n4", "y8", "n10", "y5", "n9"];
        Action::new(choices[(seat + round as usize) % choices.len()])
    };
    Some(backed(action, state, seat))
}

/// A newcomer granted the faucet's bound MINE, seated alone at a table of `play` with seven
/// house seats. Returns the table and the bot pool as it stood before the buy-ins.
fn lone_table(sim: &mut Sim, play: GameId) -> (AccountId, u64, u128) {
    let newcomer = id(5_000);
    let grant = TxBody::FaucetGrant {
        to: newcomer,
        daily: false,
    };
    sim.block(200, vec![Send::Kernel(faucet_operator(), grant)]);
    {
        let acct = sim.kernel.accounts.get_mut(&newcomer).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let pool = sim.kernel.rule_balance(RuleAccount::Bots);
    sim.block(200, vec![sim.enter_game(newcomer, 0, play)]);
    let events = sim.run(400);
    let seats = seated(&events);
    assert_eq!(seats.len(), 1, "one table was seated");
    let table = seats[0].0;
    assert_eq!(sim.tables.table(table).unwrap().game, play);
    let seats = house(sim, table);
    assert_eq!(seats.iter().filter(|h| **h).count(), seats.len() - 1);
    (newcomer, table, pool)
}

/// The seats a split pays are the seats of the best `places` places, by the adjusted scores.
fn assert_pays_places(scores: &[i64], penalties: &[i64], split: &[u128], places: usize) {
    let adjusted: Vec<i64> = scores.iter().zip(penalties).map(|(s, p)| s - p).collect();
    let mut best = adjusted.clone();
    best.sort_unstable_by(|a, b| b.cmp(a));
    // Every paid seat is at least level with the last paid place, and the split pays that many
    // seats unless a tie at the line shares it among more.
    let line = best[places - 1];
    for (seat, paid) in split.iter().enumerate() {
        if *paid > 0 {
            assert!(adjusted[seat] >= line, "{adjusted:?} {split:?}");
        }
        if adjusted[seat] > line {
            assert!(*paid > 0, "{adjusted:?} {split:?}");
        }
    }
    assert!(split.iter().filter(|p| **p > 0).count() >= places);
}

/// A lone newcomer's table of `play`, played to settlement by seals, reveals and links.
fn a_lone_newcomer_plays(play: GameId, places: usize) {
    let mut sim = with_house(1);
    let (newcomer, table, pool) = lone_table(&mut sim, play);
    // What the newcomer holds with its buy-in already in the pool.
    let before = sim.kernel.accounts[&newcomer].bound + sim.kernel.accounts[&newcomer].mine;
    let seats = house(&sim, table);
    let mut sealed_seen = false;
    let mut rounds = BTreeSet::new();
    let all = play_out(
        &mut sim,
        table,
        Script {
            choose: &mut |state, round, seat| person(play, state, round, seat),
            reveal: &mut |_, _| true,
            open: &mut |_, _| true,
            watch: &mut |sim| {
                check_views(sim, table);
                rounds.insert(round(sim, table));
                // While a choice can still be made nothing of any choice is in the state: the
                // person's seal is a hash in the table's list, and the house has not moved.
                if stage(sim, table) == "play" && acting(sim, table) {
                    let kit = state(sim, table).get("kit").unwrap().clone();
                    let none = |key: &str| {
                        kit.get(key)
                            .unwrap()
                            .as_arr()
                            .unwrap()
                            .iter()
                            .all(Json::is_null)
                    };
                    assert!(
                        none("choice"),
                        "a choice is in the state before the seals open"
                    );
                    sealed_seen = true;
                }
            },
        },
    );
    assert!(sealed_seen);
    let n = seats.len() as u128;
    assert!(
        rounds.len()
            >= if play == SKILL_BLACKJACK {
                12
            } else if play == SKILL_THE_WELL || play == SKILL_HOLD_THE_LINE {
                6
            } else {
                8
            },
        "{rounds:?}"
    );
    let (scores, penalties, split) = settled(&all, table).expect("the heat settled");
    assert_pays_places(&scores, &penalties, &split, places);
    assert_eq!(
        sim.tables.stats.missed, 0,
        "nobody missed a reveal or a link"
    );
    assert!(penalties.iter().all(|p| *p == 0));
    assert!(scores.iter().any(|s| *s > 0), "somebody scored: {scores:?}");
    // The house seats moved: over eight rounds their scores are not all nothing.
    assert!(scores.iter().zip(&seats).any(|(s, h)| *h && *s > 0));
    // MINE is conserved through the kernel: the pool was eight buy-ins, the seats were paid the
    // pool less the rake and at most two units of dust a seat, and the bot pool and the newcomer
    // hold exactly what they were paid.
    let pot = n * MINE;
    let paid: u128 = split.iter().sum();
    let net = pot - pot * 2 / 100;
    assert!(paid <= net && paid + 16 >= net, "{paid} of {net}");
    let won: u128 = split
        .iter()
        .zip(&seats)
        .filter(|(_, h)| **h)
        .map(|(p, _)| *p)
        .sum();
    assert_eq!(
        sim.kernel.rule_balance(RuleAccount::Bots),
        pool - (n - 1) * MINE + won
    );
    let after = sim.kernel.accounts[&newcomer].bound + sim.kernel.accounts[&newcomer].mine;
    assert_eq!(after, before + (paid - won));
    assert!(sim.kernel.holds.is_empty() && sim.kernel.tables.is_empty());
    sim.check();
}

/// A Blackjack play as the round takes it: with the seat's lowest token in a hand's first round,
/// alone after.
fn bj_play(state: &Json, seat: usize, play: &str) -> Action {
    let first = state.get("step").and_then(Json::as_int) == Some(0)
        && state
            .get("kit")
            .and_then(|k| k.get("tie"))
            .is_some_and(Json::is_null);
    let token = ints(&state.get("tokens").unwrap().as_arr().unwrap()[seat])
        .first()
        .copied();
    match (first, token) {
        (true, Some(t)) => Action::new(&format!("{play}-{t}")),
        _ => Action::new(play),
    }
}

#[test]
fn a_lone_newcomers_roulette_table_is_seated_at_once_and_plays_to_settlement() {
    a_lone_newcomer_plays(SKILL_ROULETTE, 3);
}

#[test]
fn a_lone_newcomers_dragon_tiger_table_is_seated_at_once_and_plays_to_settlement() {
    a_lone_newcomer_plays(SKILL_DRAGON_TIGER, 3);
}

#[test]
fn a_lone_newcomers_craps_table_is_seated_at_once_and_plays_to_settlement() {
    a_lone_newcomer_plays(SKILL_CRAPS, 2);
}

#[test]
fn a_lone_newcomers_hold_the_line_table_of_six_is_seated_at_once_and_plays_to_settlement() {
    a_lone_newcomer_plays(SKILL_HOLD_THE_LINE, 2);
}

#[test]
fn a_lone_newcomers_blackjack_table_of_six_is_seated_at_once_and_plays_to_settlement() {
    a_lone_newcomer_plays(SKILL_BLACKJACK, 2);
}

#[test]
fn a_lone_newcomers_well_table_of_six_is_seated_at_once_and_plays_to_settlement() {
    a_lone_newcomer_plays(SKILL_THE_WELL, 2);
}

/// One hand of Blackjack among three people who all hit in the first decision round, in a world
/// whose seeds differ from `from` on when `salt` is given. Returns the view the block that ended
/// that round's opening window named, the leaf at that block, and the cards the hits drew.
fn first_hits(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, Vec<Vec<i64>>) {
    let (mut sim, table) = people_table(3, SKILL_BLACKJACK);
    sim.salt = salt;
    // The deal: its own opening, before any choice.
    finish_opening(&mut sim, table);
    for _ in 0..200 {
        if stage(&sim, table) == "play" && acting(&sim, table) {
            break;
        }
        sim.block(200, Vec::new());
    }
    let dealt = state(&sim, table);
    let hands = |s: &Json| -> Vec<Vec<i64>> {
        s.get("hands")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .map(ints)
            .collect()
    };
    let before = hands(&dealt);
    let status: Vec<String> = dealt
        .get("status")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    let reveals: Vec<(usize, Action)> = (0..3)
        .filter(|seat| status[*seat] == "in")
        .map(|seat| {
            let a = bj_play(&dealt, seat, "hit");
            (seat, seal(&mut sim, table, seat, &[a]))
        })
        .collect();
    until(&mut sim, table, "reveal");
    for (seat, r) in &reveals {
        assert_eq!(reveal(&mut sim, table, *seat, r), Ok(()));
    }
    until(&mut sim, table, "opening");
    let r = round(&sim, table);
    let sends = keys(&sim, table)
        .iter()
        .map(|k| sim.open(*k, table, r))
        .collect();
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    until(&mut sim, table, "seed");
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    // No card of a hit is in the state yet: the hands are as they were dealt.
    assert_eq!(hands(&state(&sim, table)), before);
    for _ in 0..50 {
        let now = hands(&state(&sim, table));
        if now != before {
            let drawn = now
                .iter()
                .zip(&before)
                .map(|(n, b)| n[b.len()..].to_vec())
                .collect();
            return (named, at_close, drawn);
        }
        sim.block(200, Vec::new());
    }
    panic!("no hit was drawn");
}

/// Open every person's link for the opening in progress, once its window is open.
fn finish_opening(sim: &mut Sim, table: u64) {
    until(sim, table, "opening");
    let r = round(sim, table);
    let sends = keys(sim, table)
        .iter()
        .map(|k| sim.open(*k, table, r))
        .collect();
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
}

#[test]
fn a_hit_card_is_not_fixed_until_the_decision_rounds_seals_have_opened() {
    // The TypeScript draws a whole hand from one seed; on the chain that seed would be public at
    // the deal and a seat could read its next card. Here each decision round has a seed of its
    // own: worlds the same until that round's seals have opened and its window has closed, that
    // differ only in the chain's seeds from the view that block named, deal different cards.
    let (named, leaf, drawn) = first_hits(None);
    let mut seen = BTreeSet::from([drawn]);
    for salt in 0..24u8 {
        let (n, l, d) = first_hits(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        seen.insert(d);
    }
    assert!(
        seen.len() >= 20,
        "25 worlds drew {} different sets of cards",
        seen.len()
    );
}

#[test]
fn a_blackjack_seat_that_stays_silent_in_any_round_of_a_hand_scores_nothing_for_the_hand() {
    // Seats 0 and 2 stand every round and reveal; seat 1 seals a stand in a hand's first round and
    // never reveals. It stands all the same (a seat with no choice stands), and whatever its hand
    // takes is taken back when the hand is paid, though the hand has other rounds after its miss.
    let (mut sim, table) = people_table(3, SKILL_BLACKJACK);
    let mut silent = false;
    let all = play_out(
        &mut sim,
        table,
        Script {
            choose: &mut |state, _, seat| {
                let status = state.get("status").unwrap().as_arr().unwrap()[seat]
                    .as_str()
                    .unwrap();
                let hits = ints(state.get("hits").unwrap())[seat];
                // Seat 0 hits once, so a hand has a second decision round after seat 1's silence.
                (status == "in").then(|| {
                    vec![bj_play(
                        state,
                        seat,
                        if seat == 0 && hits == 0 {
                            "hit"
                        } else {
                            "stand"
                        },
                    )]
                })
            },
            reveal: &mut |_, seat| {
                if seat == 1 && !silent {
                    silent = true;
                    return false;
                }
                true
            },
            open: &mut |_, _| true,
            watch: &mut |sim| check_views(sim, table),
        },
    );
    assert!(silent);
    let (scores, penalties, _) = settled(&all, table).expect("the heat settled");
    let misses = all
        .iter()
        .filter(|e| matches!(e, Event::Missed { seat: 1, .. }))
        .count();
    assert_eq!(misses, 1);
    assert!(penalties[0] == 0 && penalties[2] == 0);
    assert!(penalties[1] <= scores[1]);
}

#[test]
fn each_table_keeps_its_minimum_of_house_seats_beside_people_who_paid_with_their_own_mine() {
    for (play, people, kept) in [
        (SKILL_ROULETTE, 4, 4),
        (SKILL_DRAGON_TIGER, 4, 4),
        (SKILL_CRAPS, 5, 3),
        (SKILL_THE_WELL, 3, 3),
    ] {
        let mut sim = with_house(8);
        let sends = (0..people - 1)
            .map(|i| sim.enter_game(user(i), 0, play))
            .collect();
        sim.block(200, sends);
        assert!(
            seated(&sim.run(1_000)).is_empty(),
            "one person short seats nobody"
        );
        sim.block(200, vec![sim.enter_game(user(people - 1), 0, play)]);
        let seats = seated(&sim.run(600));
        assert_eq!(seats.len(), 1);
        let house = house(&sim, seats[0].0);
        assert_eq!(house.iter().filter(|h| **h).count(), kept as usize);
        assert_eq!(house.len(), game(play).unwrap().seats.1);
    }
}

/// A table of `n` people and no house seats at `play`.
fn people_table(n: u32, play: GameId) -> (Sim, u64) {
    let mut sim = Sim::new(n, |r| r.lowest_seats = n as usize);
    let sends = (0..n).map(|i| sim.enter_game(user(i), 0, play)).collect();
    sim.block(200, sends);
    let seats = seated(&sim.run(600));
    assert_eq!(seats.len(), 1);
    (sim, seats[0].0)
}

/// Run until the table's stage is `want`, sending nothing.
fn until(sim: &mut Sim, table: u64, want: &str) {
    for _ in 0..400 {
        if stage(sim, table) == want {
            return;
        }
        sim.block(200, Vec::new());
    }
    panic!("the table never reached {want}");
}

/// Seal `actions` for a seat in the phase in play and return the reveal.
fn seal(sim: &mut Sim, table: u64, seat: usize, actions: &[Action]) -> Action {
    let phase = phase_index(sim, table);
    let key = keys(sim, table)[seat];
    let salt = keccak256(&[seat as u8, phase as u8, 3]);
    let (seal, reveal) = seal_and_reveal(table, phase, seat, &salt, actions);
    let send = act(sim, key, table, &seal);
    sim.block(200, vec![send]);
    assert_eq!(sim.results, [Ok(())]);
    reveal
}

fn reveal(sim: &mut Sim, table: u64, seat: usize, reveal: &Action) -> Result<(), String> {
    let key = keys(sim, table)[seat];
    let send = act(sim, key, table, reveal);
    sim.block(200, vec![send]);
    sim.results[0].clone()
}

/// Open every person's link for the round in play, once the opening window is open, and run on
/// until the next sealed phase or the end.
fn finish_round(sim: &mut Sim, table: u64) {
    until(sim, table, "opening");
    let r = round(sim, table);
    // A seat with two misses sits idle: it sends nothing.
    let misses = ints(
        sim.tables
            .table(table)
            .unwrap()
            .summary()
            .get("misses")
            .unwrap(),
    );
    let sends = keys(sim, table)
        .iter()
        .zip(&misses)
        .filter(|(_, m)| **m < 2)
        .map(|(k, _)| sim.open(*k, table, r))
        .collect();
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    for _ in 0..400 {
        if sim.tables.table(table).is_none()
            || (stage(sim, table) == "play" && acting(sim, table) && round(sim, table) != r)
        {
            return;
        }
        sim.block(200, Vec::new());
    }
    panic!("the round never ended");
}

#[test]
fn a_roulette_seat_that_seals_and_stays_silent_loses_its_largest_lantern_and_scores_nothing() {
    let (mut sim, table) = people_table(3, SKILL_ROULETTE);
    // Seat 0 seals its 1 on a half and reveals; seat 1 seals its 2 and stays silent; seat 2
    // seals nothing at all.
    let open = seal(
        &mut sim,
        table,
        0,
        &[Action::new("day").with_int("worth", 1)],
    );
    let _kept = seal(
        &mut sim,
        table,
        1,
        &[Action::new("night").with_int("worth", 2)],
    );
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    finish_round(&mut sim, table);
    let s = state(&sim, table);
    let left: Vec<Vec<i64>> = s
        .get("left")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .map(ints)
        .collect();
    assert_eq!(
        left[0],
        [2, 3, 4, 5, 6, 7, 8],
        "the revealed lantern is spent"
    );
    assert_eq!(
        left[1],
        [1, 2, 3, 4, 5, 6, 7],
        "the silent seat's largest lantern is spent, not the 2 it sealed"
    );
    assert_eq!(
        left[2],
        [1, 2, 3, 4, 5, 6, 7, 8],
        "a seat that sealed nothing keeps its lanterns"
    );
    // The silent seat is counted as missing the round and scores nothing in it, whatever the
    // lantern played for it took.
    let t = sim.tables.table(table).unwrap();
    let summary = t.summary();
    assert_eq!(ints(summary.get("misses").unwrap()), [0, 1, 0]);
    let scores = ints(s.get("scores").unwrap());
    assert_eq!(t.adjusted()[1], 0, "scores {scores:?}");
    assert_eq!(ints(summary.get("penalties").unwrap())[1], scores[1]);
    // A second silence, and the seat sits idle for the rest of the heat: nothing it sends is taken.
    let _again = seal(
        &mut sim,
        table,
        1,
        &[Action::new("day").with_int("worth", 1)],
    );
    finish_round(&mut sim, table);
    let summary = sim.tables.table(table).unwrap().summary();
    // (An idle seat cannot open its link either, so the round's opening counts against it too.)
    assert!(ints(summary.get("misses").unwrap())[1] >= 2);
    let key = keys(&sim, table)[1];
    let send = act(
        &mut sim,
        key,
        table,
        &Action::new("seal").with_str("hash", &"11".repeat(32)),
    );
    sim.block(200, vec![send]);
    assert_eq!(sim.results, [Err("table/seat-idle".to_string())]);
}

#[test]
fn a_dragon_tiger_seat_that_seals_and_stays_silent_has_its_highest_card_played() {
    let (mut sim, table) = people_table(3, SKILL_DRAGON_TIGER);
    let open = seal(&mut sim, table, 0, &[Action::new("d3")]);
    let _kept = seal(&mut sim, table, 1, &[Action::new("t1")]);
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    finish_round(&mut sim, table);
    let s = state(&sim, table);
    let played: Vec<Vec<i64>> = s
        .get("played")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .map(ints)
        .collect();
    assert_eq!(played[0], [3]);
    assert_eq!(
        played[1],
        [8],
        "the silent seat's 8 is played, not the 1 it sealed"
    );
    assert_eq!(
        played[2],
        [1],
        "a seat that sealed nothing plays its lowest card, the game's idle move"
    );
    let t = sim.tables.table(table).unwrap();
    assert_eq!(ints(t.summary().get("misses").unwrap()), [0, 1, 0]);
    assert_eq!(t.adjusted()[1], 0);
}

/// The pour as the proven state holds it, once the round has been played.
fn last_pour(sim: &Sim, table: u64) -> Json {
    let s = state(sim, table);
    s.get("history").unwrap().as_arr().unwrap()[0].clone()
}

#[test]
fn a_well_seat_that_seals_and_stays_silent_spills_its_biggest_bucket_and_scores_nothing() {
    let (mut sim, table) = people_table(3, SKILL_THE_WELL);
    // Seat 0 seals its 2 and reveals; seat 1 seals its 1 and stays silent; seat 2 seals nothing.
    let open = seal(&mut sim, table, 0, &[Action::new("a2")]);
    let _kept = seal(&mut sim, table, 1, &[Action::new("a1")]);
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    finish_round(&mut sim, table);
    let s = state(&sim, table);
    let used: Vec<Vec<i64>> = s
        .get("used")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .map(ints)
        .collect();
    assert_eq!(used[0], [2]);
    assert_eq!(
        used[1],
        [7],
        "the silent seat's 7 is spent, not the 1 it sealed"
    );
    assert_eq!(
        used[2],
        [1],
        "a seat that sealed nothing asks with its smallest, the game's idle move"
    );
    // The spill is poured nowhere: it takes no water from any seat and no part of the pot.
    let pour = last_pour(&sim, table);
    assert_eq!(
        pour.get("asks").unwrap(),
        &Json::Arr(vec![Json::Int(2), Json::Null, Json::Int(1)])
    );
    assert_eq!(ints(pour.get("parts").unwrap())[1], 0);
    let t = sim.tables.table(table).unwrap();
    assert_eq!(ints(t.summary().get("misses").unwrap()), [0, 1, 0]);
    assert_eq!(t.adjusted()[1], 0);
}

/// One round of The Well among three people who all reveal, up to the block that ends the
/// opening window and on to the pour, in a world whose seeds differ from `from` on when `salt` is
/// given. Returns the view that block named, the leaf at that block and the water drawn.
fn first_water(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, i64) {
    let (mut sim, table) = people_table(3, SKILL_THE_WELL);
    sim.salt = salt;
    let reveals: Vec<Action> = (0..3)
        .map(|seat| {
            seal(
                &mut sim,
                table,
                seat,
                &[Action::new(["a3", "a4", "a5"][seat])],
            )
        })
        .collect();
    until(&mut sim, table, "reveal");
    for (seat, r) in reveals.iter().enumerate() {
        assert_eq!(reveal(&mut sim, table, seat, r), Ok(()));
    }
    until(&mut sim, table, "opening");
    let sends = keys(&sim, table)
        .iter()
        .map(|k| sim.open(*k, table, 0))
        .collect();
    sim.block(200, sends);
    until(&mut sim, table, "seed");
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    for _ in 0..50 {
        if let Some(water) = state(&sim, table)
            .get("pour")
            .and_then(|p| p.get("water"))
            .and_then(Json::as_int)
        {
            return (named, at_close, water);
        }
        sim.block(200, Vec::new());
    }
    panic!("no water was drawn");
}

#[test]
fn nothing_fixed_before_the_windows_close_names_the_wells_water() {
    let (named, leaf, water) = first_water(None);
    // While the seals are open nothing of the water is in the state: it is drawn from the seed of
    // the view the block that closed the opening window named, which no block before held.
    let mut waters = BTreeSet::from([water]);
    for salt in 0..40u8 {
        let (n, l, w) = first_water(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        assert!((0..=20).contains(&w));
        waters.insert(w);
    }
    assert!(
        waters.len() >= 10,
        "41 worlds drew {} depths of water",
        waters.len()
    );
    let (_, l, w) = first_water(Some((named + 1, 9)));
    assert_eq!((l, w), (leaf, water));
}

#[test]
fn a_seal_cannot_be_copied_by_another_seat_replayed_in_another_round_or_opened_twice() {
    let (mut sim, table) = people_table(3, SKILL_CRAPS);
    let phase = phase_index(&sim, table);
    let all = keys(&sim, table);
    let salt = keccak256(b"salt");
    let (seal0, reveal0) = seal_and_reveal(table, phase, 0, &salt, &[Action::new("pass")]);
    // Seat 1 copies seat 0's seal, hash for hash.
    let sends = vec![
        act(&mut sim, all[0], table, &seal0),
        act(&mut sim, all[1], table, &seal0),
    ];
    sim.block(200, sends);
    assert_eq!(sim.results, [Ok(()), Ok(())]);
    // An action in the clear is refused while the phase is sealed.
    let send = act(&mut sim, all[2], table, &Action::new("pass"));
    sim.block(200, vec![send]);
    assert_eq!(sim.results, [Err("table/sealed".to_string())]);
    // A reveal before the window is refused.
    assert_eq!(
        reveal(&mut sim, table, 0, &reveal0),
        Err("table/closed".to_string())
    );
    until(&mut sim, table, "reveal");
    // The copy cannot be opened with seat 0's reveal: the seat is in the hash.
    assert_eq!(
        reveal(&mut sim, table, 1, &reveal0),
        Err("table/bad-seal".to_string())
    );
    assert_eq!(reveal(&mut sim, table, 0, &reveal0), Ok(()));
    assert_eq!(
        reveal(&mut sim, table, 0, &reveal0),
        Err("table/already-opened".to_string())
    );
    // The same transaction again is refused by its sequence number.
    let key = all[0];
    sim.seq -= 1;
    let again = act(&mut sim, key, table, &reveal0);
    sim.block(200, vec![again]);
    assert_eq!(sim.results, [Err("table/stale-sequence".to_string())]);
    sim.seq += 1;
    finish_round(&mut sim, table);
    let s = state(&sim, table);
    let history = s.get("history").unwrap().as_arr().unwrap()[0].clone();
    assert_eq!(
        history,
        Json::Arr(vec![Json::from("pass"), Json::Null, Json::Null]),
        "only the seal its own seat opened was played"
    );
    // In the next round the old seal and its reveal open nothing: the phase is in the hash.
    let sends = vec![act(&mut sim, all[0], table, &seal0)];
    sim.block(200, sends);
    assert_eq!(sim.results, [Ok(())]);
    until(&mut sim, table, "reveal");
    assert_eq!(
        reveal(&mut sim, table, 0, &reveal0),
        Err("table/bad-seal".to_string())
    );
}

/// One heat of Roulette up to the block that ends the first round's opening window, then on to
/// the pocket, in a world whose seeds differ from `from` on when `salt` is given. Returns the
/// view that block named, the leaf at that block and the pocket.
fn first_pocket(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, i64) {
    let (mut sim, table) = people_table(3, SKILL_ROULETTE);
    sim.salt = salt;
    let reveals: Vec<Action> = (0..3)
        .map(|seat| {
            let lantern = Action::new(["day", "odd", "dozen-2"][seat]).with_int("worth", 8);
            seal(&mut sim, table, seat, &[lantern])
        })
        .collect();
    until(&mut sim, table, "reveal");
    for (seat, r) in reveals.iter().enumerate() {
        assert_eq!(reveal(&mut sim, table, seat, r), Ok(()));
    }
    until(&mut sim, table, "opening");
    let sends = keys(&sim, table)
        .iter()
        .map(|k| sim.open(*k, table, 0))
        .collect();
    sim.block(200, sends);
    until(&mut sim, table, "seed");
    // The block that ended the window named the view after its own; nothing later is in the leaf.
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    for _ in 0..50 {
        let pockets = ints(state(&sim, table).get("pockets").unwrap());
        if let Some(p) = pockets.first() {
            return (named, at_close, *p);
        }
        sim.block(200, Vec::new());
    }
    panic!("no pocket was drawn");
}

#[test]
fn nothing_fixed_before_the_windows_close_names_the_pocket() {
    let (named, leaf, pocket) = first_pocket(None);
    // Worlds identical up to the block that ended the opening window (every choice revealed,
    // every link opened, the leaf the same byte for byte) that differ only in the chain's seeds
    // from the view that block named. The pocket is different across them: no function of what
    // was fixed by then, the leader's own block included, names it.
    let mut pockets = BTreeSet::from([pocket]);
    for salt in 0..40u8 {
        let (n, l, p) = first_pocket(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        pockets.insert(p);
    }
    assert!(
        pockets.len() >= 20,
        "41 worlds drew {} pockets",
        pockets.len()
    );
    // A world that differs only in a seed after the named view draws the same pocket: the round
    // reads that one view's seed and no newer one, so a skipped or added view changes nothing.
    let (_, l, p) = first_pocket(Some((named + 1, 9)));
    assert_eq!((l, p), (leaf, pocket));
}

/// One Roulette round in which seat 1 seals and stays silent, in a world whose seeds differ from
/// `from` on when `salt` is given. Returns the view the block that ended the reveal window named,
/// the leaf at that block, and where the silent seat's lantern was put.
fn silent_lantern(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, String) {
    let (mut sim, table) = people_table(3, SKILL_ROULETTE);
    sim.salt = salt;
    let open = seal(
        &mut sim,
        table,
        0,
        &[Action::new("day").with_int("worth", 1)],
    );
    let _kept = seal(
        &mut sim,
        table,
        1,
        &[Action::new("night").with_int("worth", 2)],
    );
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    until(&mut sim, table, "revealed");
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    finish_round(&mut sim, table);
    let history = state(&sim, table).get("history").unwrap().as_arr().unwrap()[0].clone();
    let put = history.as_arr().unwrap()[1].as_str().unwrap().to_string();
    (named, at_close, put)
}

#[test]
fn a_silent_seat_cannot_know_where_its_silence_puts_its_lantern() {
    let (named, leaf, put) = silent_lantern(None);
    assert!(put.ends_with("/8"), "its largest lantern was played: {put}");
    // Worlds identical until the reveal window has closed, when the seat can no longer reveal,
    // that differ only in the chain's seeds from the view that block named: the spot differs. So
    // while a seat can still choose between revealing and silence it cannot know where silence
    // would put its lantern, and cannot aim it at another seat's spot.
    let mut spots = BTreeSet::from([put]);
    for salt in 0..40u8 {
        let (n, l, p) = silent_lantern(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        assert!(p.ends_with("/8"));
        spots.insert(p);
    }
    assert!(
        spots.len() >= 6,
        "41 worlds put the lantern on {} spots",
        spots.len()
    );
}

/// One Dragon Tiger round in which seat 1 seals and stays silent, in a world whose seeds differ
/// from `from` on when `salt` is given. Returns the view the block that ended the reveal window
/// named, the leaf at that block, and the side the silent seat's card was put on.
fn silent_card(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, String) {
    let (mut sim, table) = people_table(3, SKILL_DRAGON_TIGER);
    sim.salt = salt;
    let open = seal(&mut sim, table, 0, &[Action::new("d3")]);
    let _kept = seal(&mut sim, table, 1, &[Action::new("t1")]);
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    until(&mut sim, table, "revealed");
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    finish_round(&mut sim, table);
    // The choices of the round that last opened: the silent seat's is its 8 on a side.
    let last = state(&sim, table)
        .get("kit")
        .unwrap()
        .get("last")
        .unwrap()
        .clone();
    let put = last.as_arr().unwrap()[1].as_str().unwrap().to_string();
    assert!(put.ends_with('8'), "its highest card was played: {put}");
    (named, at_close, put)
}

/// Review (`lane/review-chain-tables`): a mutant that always put a silent Dragon Tiger seat's card
/// on Dragon passed every test. The side, like Roulette's spot, is drawn after the window closed.
#[test]
fn a_silent_dragon_tiger_seat_cannot_know_which_side_its_card_goes_to() {
    let (named, leaf, put) = silent_card(None);
    let mut sides = BTreeSet::from([put]);
    for salt in 0..24u8 {
        let (n, l, p) = silent_card(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        sides.insert(p);
    }
    assert_eq!(sides.len(), 2, "25 worlds put the card on {sides:?}");
}

#[test]
fn a_level_score_for_the_paid_place_is_played_off_and_the_pool_follows_the_tie_round() {
    // Two seats pay one place. Both play the same lantern on the same spot every spin, so they
    // end level; in the tie spin they stand on different thirds.
    let (mut sim, table) = people_table(2, SKILL_ROULETTE);
    let mut tie_spin = false;
    let mut order = Vec::new();
    let all = play_out(
        &mut sim,
        table,
        Script {
            choose: &mut |state, round, seat| {
                let tie = !state.get("kit").unwrap().get("tie").unwrap().is_null();
                if tie {
                    tie_spin = true;
                    let spot = ["dozen-1", "dozen-2"][seat];
                    return Some(vec![Action::new(spot).with_int("worth", 1)]);
                }
                Some(vec![
                    Action::new("low").with_int("worth", i64::from(round) + 1)
                ])
            },
            reveal: &mut |_, _| true,
            open: &mut |_, _| true,
            watch: &mut |sim| {
                check_views(sim, table);
                order = ints(state(sim, table).get("kit").unwrap().get("order").unwrap());
            },
        },
    );
    assert!(tie_spin, "the level scores were played off in a ninth spin");
    let (scores, penalties, split) = settled(&all, table).expect("the heat settled");
    assert_eq!(scores[0], scores[1], "the seats ended level");
    assert!(penalties.iter().all(|p| *p == 0));
    let net = 2 * MINE - 2 * MINE * 2 / 100;
    let places = rank_by(&scores, Some(&order)).places;
    if order[0] != order[1] {
        // One seat's third covered the pocket: it takes the place alone.
        let winner = if order[0] > order[1] { 0 } else { 1 };
        assert_eq!(places[0], [winner]);
        assert!(
            split[winner] + 4 >= net && split[1 - winner] == 0,
            "{split:?}"
        );
    } else {
        // Neither third covered it: still level, and the place is shared.
        assert_eq!(places[0].len(), 2);
        assert_eq!(split[0], split[1]);
    }
    assert!(sim.kernel.holds.is_empty() && sim.kernel.tables.is_empty());
    sim.check();
}

#[test]
fn a_table_restored_from_its_snapshot_in_every_block_plays_the_same_heat() {
    for play in [
        SKILL_ROULETTE,
        SKILL_DRAGON_TIGER,
        SKILL_CRAPS,
        SKILL_BLACKJACK,
        SKILL_THE_WELL,
        SKILL_HOLD_THE_LINE,
    ] {
        let run = |restore: bool| {
            let mut sim = with_house(1);
            sim.restore = restore;
            let (_, table, _) = lone_table(&mut sim, play);
            let all = play_out(
                &mut sim,
                table,
                Script {
                    choose: &mut |state, round, seat| person(play, state, round, seat),
                    // The newcomer stays silent once, so a withheld play is restored too.
                    reveal: &mut |round, _| round != 2,
                    open: &mut |_, _| true,
                    watch: &mut |_| {},
                },
            );
            (
                settled(&all, table).expect("the heat settled"),
                sim.restored_in.len(),
            )
        };
        let (plain, _) = run(false);
        let (restored, stages) = run(true);
        assert_eq!(plain, restored, "game {play:?}");
        assert!(stages >= 4, "restored in {stages} stages");
    }
}

#[test]
fn hold_the_line_keeps_its_three_house_seats_beside_people_who_paid_with_their_own_mine() {
    let mut sim = with_house(8);
    let sends = (0..2)
        .map(|i| sim.enter_game(user(i), 0, SKILL_HOLD_THE_LINE))
        .collect();
    sim.block(200, sends);
    assert!(
        seated(&sim.run(1_000)).is_empty(),
        "one person short seats nobody"
    );
    sim.block(200, vec![sim.enter_game(user(2), 0, SKILL_HOLD_THE_LINE)]);
    let seats = seated(&sim.run(600));
    assert_eq!(seats.len(), 1);
    let house = house(&sim, seats[0].0);
    assert_eq!(house.iter().filter(|h| **h).count(), 3);
    assert_eq!(house.len(), 6);
}

#[test]
fn a_hold_the_line_seat_that_seals_and_stays_silent_steps_off_at_level_1_and_scores_nothing() {
    let (mut sim, table) = people_table(3, SKILL_HOLD_THE_LINE);
    // Seat 0 seals 3 and reveals; seat 1 seals 6 and stays silent; seat 2 seals nothing.
    let open = seal(&mut sim, table, 0, &[Action::new("d3")]);
    let _kept = seal(&mut sim, table, 1, &[Action::new("d6")]);
    // While the ride can still be chosen the state holds no depth, only that two seats sealed.
    let kit = state(&sim, table).get("kit").unwrap().clone();
    assert!(kit
        .get("choice")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .all(Json::is_null));
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    finish_round(&mut sim, table);
    let s = state(&sim, table);
    let last = s.get("last").unwrap();
    assert_eq!(
        ints(last.get("depths").unwrap()),
        [3, 1, 1],
        "the silent seat and the seat that sealed nothing both step off at level 1"
    );
    let t = sim.tables.table(table).unwrap();
    assert_eq!(ints(t.summary().get("misses").unwrap()), [0, 1, 0]);
    assert_eq!(
        t.adjusted()[1],
        0,
        "the silent seat scores nothing for the ride"
    );
    // Level 1 is always lit: the seat that sealed nothing kept its share, the silent one did not.
    assert!(ints(s.get("scores").unwrap())[2] > 0);
}

/// One ride of Hold the Line up to the block that ends its opening window, then on to the dark
/// level, in a world whose seeds differ from `from` on when `salt` is given. Returns the view that
/// block named, the leaf at that block and the level the lamp went out at.
fn first_dark(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, i64) {
    let (mut sim, table) = people_table(3, SKILL_HOLD_THE_LINE);
    sim.salt = salt;
    let reveals: Vec<Action> = (0..3)
        .map(|seat| seal(&mut sim, table, seat, &[Action::new("d6")]))
        .collect();
    until(&mut sim, table, "reveal");
    for (seat, r) in reveals.iter().enumerate() {
        assert_eq!(reveal(&mut sim, table, seat, r), Ok(()));
    }
    until(&mut sim, table, "opening");
    let sends = keys(&sim, table)
        .iter()
        .map(|k| sim.open(*k, table, 0))
        .collect();
    sim.block(200, sends);
    until(&mut sim, table, "seed");
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    assert!(state(&sim, table).get("result").unwrap().is_null());
    for _ in 0..50 {
        let result = state(&sim, table).get("result").unwrap().clone();
        if let Some(out) = result.get("out").and_then(Json::as_int) {
            return (named, at_close, out);
        }
        sim.block(200, Vec::new());
    }
    panic!("the lamp never went out");
}

#[test]
fn nothing_fixed_before_the_windows_close_names_where_the_lamp_goes_out() {
    let (named, leaf, out) = first_dark(None);
    // Worlds identical up to the block that ended the opening window, every depth revealed and
    // every link opened, that differ only in the chain's seeds from the view that block named:
    // the dark level differs among them, so nothing fixed by then names it.
    let mut outs = BTreeSet::from([out]);
    for salt in 0..40u8 {
        let (n, l, o) = first_dark(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        assert!((2..=7).contains(&o));
        outs.insert(o);
    }
    assert!(outs.len() >= 4, "41 worlds put the dark at {outs:?}");
    // A seed after the named view changes nothing.
    let (_, l, o) = first_dark(Some((named + 1, 9)));
    assert_eq!((l, o), (leaf, out));
}
