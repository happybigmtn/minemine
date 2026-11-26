//! Sprint on the chain (`docs/games/next/sprint.md`, "On the chain"), played through the table
//! layer as a seat's device plays it: a seal in the sealed phase, a reveal in the window after it,
//! a link for the round's seed.
//!
//! What is held here: a lone newcomer's table is seated with house seats and plays to settlement,
//! every view checked against the leaf, and MINE is conserved through the kernel; nothing of a
//! sealed card is in the state while it can still be made; a seat that seals and stays silent has
//! its biggest card spent and scores nothing; a seat's device seals its card once; the slips and
//! the next floor cannot be read from anything fixed before the windows close; a table restored
//! from its snapshot in every block plays the same heat.
mod common;
use common::*;
use mine_core::{keccak256, Action, Json};
use mine_kernel::{AccountId, RuleAccount, TxBody, MINE};
use mine_table::games::{game, SKILL_SPRINT};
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

fn summary(sim: &Sim, table: u64) -> Json {
    sim.tables.table(table).unwrap().summary()
}

fn stage(sim: &Sim, table: u64) -> String {
    summary(sim, table)
        .get("stage")
        .and_then(|s| s.get("t"))
        .and_then(Json::as_str)
        .unwrap()
        .to_string()
}

fn acting(sim: &Sim, table: u64) -> bool {
    summary(sim, table)
        .get("acting")
        .and_then(Json::as_bool)
        .unwrap()
}

fn round(sim: &Sim, table: u64) -> u32 {
    summary(sim, table)
        .get("round")
        .and_then(Json::as_int)
        .unwrap() as u32
}

fn house(sim: &Sim, table: u64) -> Vec<bool> {
    let t = sim.tables.table(table).unwrap();
    t.seats.iter().map(|s| s.house).collect()
}

fn keys(sim: &Sim, table: u64) -> Vec<AccountId> {
    let t = sim.tables.table(table).unwrap();
    t.seats.iter().map(|s| s.key).collect()
}

fn ints(j: &Json) -> Vec<i64> {
    j.as_arr()
        .unwrap()
        .iter()
        .map(|v| v.as_int().unwrap())
        .collect()
}

fn lists(j: &Json) -> Vec<Vec<i64>> {
    j.as_arr().unwrap().iter().map(ints).collect()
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

/// What a person plays, from the proven state: the rule of thumb's card (the floor less 4 if
/// held, else 3 under, else the card furthest from that depth).
fn person(state: &Json, seat: usize) -> Vec<Action> {
    let played = ints(&state.get("played").unwrap().as_arr().unwrap()[seat]);
    let hand: Vec<i64> = (1..=8).filter(|c| !played.contains(c)).collect();
    let ideal = state.get("floor").unwrap().as_int().unwrap() - 4;
    let card = if hand.contains(&ideal) {
        ideal
    } else if hand.contains(&(ideal + 1)) {
        ideal + 1
    } else {
        *hand
            .iter()
            .max_by_key(|&&c| ((c - ideal).abs(), -c))
            .unwrap()
    };
    vec![Action::new(&format!("c{card}"))]
}

/// A newcomer granted the faucet's bound MINE, seated alone at a Sprint table with house seats.
/// Returns the newcomer, the table and the bot pool as it stood before the buy-ins.
fn lone_table(sim: &mut Sim) -> (AccountId, u64, u128) {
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
    sim.block(200, vec![sim.enter_game(newcomer, 0, SKILL_SPRINT)]);
    let seats = seated(&sim.run(400));
    assert_eq!(seats.len(), 1, "one table was seated");
    let table = seats[0].0;
    assert_eq!(sim.tables.table(table).unwrap().game, SKILL_SPRINT);
    let seats = house(sim, table);
    assert_eq!(seats.len(), 6, "Sprint seats six");
    assert_eq!(seats.iter().filter(|h| **h).count(), 5);
    (newcomer, table, pool)
}

/// Play the heat at `table` to its settlement: every person seals the rule of thumb's card,
/// reveals unless `reveal` says not, and opens its link. Returns every event of the heat.
fn play_out(
    sim: &mut Sim,
    table: u64,
    reveal: &mut dyn FnMut(u32, usize) -> bool,
    watch: &mut dyn FnMut(&Sim),
) -> Vec<Event> {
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
                let salt = keccak256(&[seat as u8, round as u8, 7]);
                let (seal, open) =
                    seal_and_reveal(table, phase, seat, &salt, &person(&state, seat));
                sends.push(act(sim, *key, table, &seal));
                reveals.push((seat, *key, open));
            }
        }
        if stage == "reveal" && revealed != Some(round) {
            revealed = Some(round);
            for (seat, key, open) in reveals.clone() {
                if reveal(round, seat) {
                    sends.push(act(sim, key, table, &open));
                }
            }
        }
        if stage == "opening" && opened != Some(round) {
            opened = Some(round);
            for (seat, key) in keys.iter().enumerate() {
                if !house[seat] {
                    sends.push(sim.open(*key, table, round));
                }
            }
        }
        all.extend(sim.block(200, sends));
        assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
        if sim.tables.table(table).is_some() {
            watch(sim);
        }
    }
    assert!(sim.tables.table(table).is_none(), "the heat ended");
    all
}

#[test]
fn a_lone_newcomers_sprint_table_is_seated_at_once_and_plays_to_settlement() {
    let mut sim = with_house(1);
    let (newcomer, table, pool) = lone_table(&mut sim);
    let before = sim.kernel.accounts[&newcomer].bound + sim.kernel.accounts[&newcomer].mine;
    let seats = house(&sim, table);
    let mut sealed_seen = false;
    let mut rounds = BTreeSet::new();
    let mut floors = BTreeSet::new();
    let all = play_out(&mut sim, table, &mut |_, _| true, &mut |sim| {
        check_views(sim, table);
        rounds.insert(round(sim, table));
        let s = state(sim, table);
        floors.insert(s.get("floor").unwrap().as_int().unwrap());
        // While a card can still be chosen no card of this round is in the state: the person's
        // seal is a hash in the table's list, and the house has not moved.
        if stage(sim, table) == "play" && acting(sim, table) {
            assert!(
                ints(s.get("sealed").unwrap()).iter().all(|&c| c == 0),
                "a card is in the state before the seals open"
            );
            sealed_seen = true;
        }
    });
    assert!(sealed_seen);
    assert_eq!(rounds.len(), 8, "{rounds:?}");
    assert!(floors.iter().all(|f| (5..=11).contains(f)) && floors.len() > 1);
    let (scores, penalties, split) = settled(&all, table).expect("the heat settled");
    assert_eq!(
        sim.tables.stats.missed, 0,
        "nobody missed a reveal or a link"
    );
    assert!(penalties.iter().all(|p| *p == 0));
    // Two places are paid, to the best two scores (a level score shares by the last draw).
    let mut best = scores.clone();
    best.sort_unstable_by(|a, b| b.cmp(a));
    for (seat, paid) in split.iter().enumerate() {
        if scores[seat] > best[1] {
            assert!(*paid > 0, "{scores:?} {split:?}");
        }
        if scores[seat] < best[1] {
            assert_eq!(*paid, 0, "{scores:?} {split:?}");
        }
    }
    assert!(
        scores.iter().zip(&seats).any(|(s, h)| *h && *s > 0),
        "the house moved"
    );
    // MINE is conserved through the kernel: six buy-ins in, the pool less the rake and at most
    // two units of dust a seat out, and the bot pool and the newcomer hold exactly what they won.
    let n = seats.len() as u128;
    let pot = n * MINE;
    let paid: u128 = split.iter().sum();
    let net = pot - pot * 2 / 100;
    assert!(paid <= net && paid + 2 * n >= net, "{paid} of {net}");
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

/// A table of `n` people and no house seats.
fn people_table(n: u32) -> (Sim, u64) {
    let mut sim = Sim::new(n, |r| r.lowest_seats = n as usize);
    let sends = (0..n)
        .map(|i| sim.enter_game(user(i), 0, SKILL_SPRINT))
        .collect();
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
    let misses = ints(summary(sim, table).get("misses").unwrap());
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
fn a_sprint_seat_that_seals_and_stays_silent_has_its_biggest_card_spent_and_scores_nothing() {
    let (mut sim, table) = people_table(3);
    let open = seal(&mut sim, table, 0, &[Action::new("c3")]);
    let _kept = seal(&mut sim, table, 1, &[Action::new("c1")]);
    until(&mut sim, table, "reveal");
    assert_eq!(reveal(&mut sim, table, 0, &open), Ok(()));
    finish_round(&mut sim, table);
    let s = state(&sim, table);
    let played = lists(s.get("played").unwrap());
    assert_eq!(played[0], [3]);
    assert_eq!(
        played[1],
        [8],
        "the silent seat's 8 is spent, not the 1 it sealed"
    );
    assert_eq!(
        played[2],
        [1],
        "a seat that sealed nothing plays its lowest card, the game's idle move"
    );
    let t = sim.tables.table(table).unwrap();
    assert_eq!(ints(t.summary().get("misses").unwrap()), [0, 1, 0]);
    assert_eq!(
        t.adjusted()[1],
        0,
        "the silent seat scores nothing that round"
    );
}

#[test]
fn a_device_seals_its_newest_card_once_and_keeps_its_seal_when_a_tap_is_refused() {
    let (sim, table) = people_table(3);
    let g = game(SKILL_SPRINT).unwrap();
    let digest = leaf(&sim, table).get("heat").unwrap().clone();
    assert!((g.sealed_now)(&digest));
    let taps = [Action::new("c8"), Action::new("c2"), Action::new("c5")];
    assert_eq!(
        (g.sealed_list)(&digest, 0, &taps),
        Ok(vec![Action::new("c5")])
    );
    assert_eq!((g.sealed_list)(&digest, 0, &[]), Ok(Vec::new()));
    // A card that is not a card is refused with the game's reason; the device keeps its seal.
    let bad = [Action::new("c5"), Action::new("c9")];
    assert!((g.sealed_list)(&digest, 0, &bad).is_err());
    // What a seat's own device shows: its card, and nobody else's.
    let (view, _) = (g.preview)(&digest, 0, &[Action::new("c5")], &[0, 2]).unwrap();
    assert_eq!(view.get("mine"), Some(&Json::Int(5)));
    assert_eq!(
        view.get("sealed"),
        Some(&Json::arr([true, false, true])),
        "the leaf's list of seals is marked"
    );
}

/// One Sprint round among three people who all seal and reveal, up to the block that ends the
/// opening window and then on to the slips, in a world whose seeds differ from `from` on when
/// `salt` is given. Returns the view that block named, the leaf at that block, the slips and the
/// next round's floor.
fn first_slips(salt: Option<(u64, u8)>) -> (u64, Vec<u8>, Vec<i64>, i64) {
    let (mut sim, table) = people_table(3);
    sim.salt = salt;
    let reveals: Vec<Action> = (0..3)
        .map(|seat| {
            seal(
                &mut sim,
                table,
                seat,
                &[Action::new(&format!("c{}", seat + 2))],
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
    // The block that ended the window named the view after its own; nothing later is in the leaf.
    let named = sim.view + 1;
    let at_close = sim.tables.table(table).unwrap().leaf();
    let mut slips = None;
    for _ in 0..80 {
        let s = state(&sim, table);
        if let (None, Some(out)) = (&slips, s.get("out").filter(|o| !o.is_null())) {
            slips = Some(ints(out.get("kicks").unwrap()));
        }
        if let Some(k) = &slips {
            if s.get("round").unwrap().as_int() == Some(1) {
                return (
                    named,
                    at_close,
                    k.clone(),
                    s.get("floor").unwrap().as_int().unwrap(),
                );
            }
        }
        sim.block(200, Vec::new());
    }
    panic!("no slips were drawn");
}

#[test]
fn nothing_fixed_before_the_windows_close_names_the_slips_or_the_next_floor() {
    let (named, leaf, slips, floor) = first_slips(None);
    // Worlds identical up to the block that ended the opening window (every card revealed, every
    // link opened, the leaf the same byte for byte) that differ only in the chain's seeds from
    // the view that block named. The slips differ across them: nothing fixed by then names them.
    let mut seen = BTreeSet::from([slips.clone()]);
    let mut floors = BTreeSet::from([floor]);
    for salt in 0..40u8 {
        let (n, l, k, f) = first_slips(Some((named, salt)));
        assert_eq!(n, named);
        assert_eq!(
            l, leaf,
            "the worlds are the same until the window has closed"
        );
        seen.insert(k);
        floors.insert(f);
    }
    // 125 sets of three slips; 41 worlds draw many of them, and several next floors.
    assert!(
        seen.len() >= 20,
        "41 worlds drew {} sets of slips",
        seen.len()
    );
    assert!(
        floors.len() >= 4,
        "41 worlds drew {} next floors",
        floors.len()
    );
    // A world that differs only in a seed after the named view draws the same slips.
    let (_, l, k, f) = first_slips(Some((named + 1, 9)));
    assert_eq!((l, k, f), (leaf, slips, floor));
}

#[test]
fn a_sprint_table_restored_from_its_snapshot_in_every_block_plays_the_same_heat() {
    let run = |restore: bool| {
        let mut sim = with_house(1);
        sim.restore = restore;
        let (_, table, _) = lone_table(&mut sim);
        // The newcomer stays silent once, so a withheld play is restored too.
        let all = play_out(&mut sim, table, &mut |round, _| round != 2, &mut |_| {});
        (
            settled(&all, table).expect("the heat settled"),
            sim.restored_in.len(),
        )
    };
    let (plain, _) = run(false);
    let (restored, stages) = run(true);
    assert_eq!(plain, restored);
    assert!(stages >= 4, "restored in {stages} stages");
}
