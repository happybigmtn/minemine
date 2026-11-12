//! What the table layer gained for more than one game: a lobby that is a (tier, game) pair, a
//! sealed phase on a public chain, house seats the chain plays itself, and a view a light client
//! checks against the proven leaf.
mod common;
use common::*;
use mine_core::{keccak256, Action, Json};
use mine_kernel::{AccountId, Payee, TxBody, MINE};
use mine_table::games::{game, HIGHLOW, ROULETTE};
use mine_table::{seal_and_reveal, Event, PlayCall};

fn summary(sim: &Sim, table: u64) -> Json {
    sim.tables.table(table).unwrap().summary()
}

fn stage(sim: &Sim, table: u64) -> String {
    summary(sim, table)
        .get("stage")
        .and_then(|s| s.get("t"))
        .and_then(|t| t.as_str())
        .unwrap()
        .to_string()
}

fn round(sim: &Sim, table: u64) -> u32 {
    summary(sim, table)
        .get("round")
        .and_then(|r| r.as_int())
        .unwrap() as u32
}

/// Every seat's view and a spectator's, checked against the table's own leaf as a light client
/// checks it.
fn check_views(sim: &Sim, table: u64) {
    let t = sim.tables.table(table).unwrap();
    let leaf = Json::parse(std::str::from_utf8(&t.leaf()).unwrap()).unwrap();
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

fn grant(sim: &mut Sim, who: AccountId) {
    sim.block(
        200,
        vec![Send::Kernel(
            faucet_operator(),
            TxBody::FaucetGrant {
                to: who,
                daily: false,
            },
        )],
    );
    assert_eq!(sim.kernel.accounts[&who].bound, 20 * MINE);
}

#[test]
fn a_lobby_is_a_tier_and_a_game() {
    let mut sim = Sim::new(16, |_| {});
    // Eight ask for High or Low and eight ask for nothing, in the same tier's lobby.
    let mut sends: Vec<Send> = (0..8)
        .map(|i| sim.enter_game(user(i), 0, HIGHLOW))
        .collect();
    sends.extend((8..16).map(|i| sim.enter(user(i), 0)));
    sim.block(200, sends);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    let events = sim.block(200, Vec::new());
    let games: Vec<(u32, Vec<AccountId>)> = events
        .iter()
        .filter_map(|e| match e {
            Event::Seated { game, seats, .. } => Some((game.0, seats.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(games.len(), 2, "{games:?}");
    let highlow = games.iter().find(|(g, _)| *g == HIGHLOW.0).unwrap();
    assert!(highlow.1.iter().all(|k| (0..8).any(|i| user(i) == *k)));
    let roulette = games.iter().find(|(g, _)| *g == ROULETTE.0).unwrap();
    assert!(roulette.1.iter().all(|k| (8..16).any(|i| user(i) == *k)));
    // A game this binary does not have is taken as no game: the rotation's.
    let mut sim = Sim::new(8, |_| {});
    let sends = (0..8)
        .map(|i| sim.enter_game(user(i), 0, mine_kernel::GameId(77)))
        .collect();
    sim.block(200, sends);
    let tables = sim.block(200, Vec::new());
    assert!(tables
        .iter()
        .any(|e| matches!(e, Event::Seated { game, .. } if *game == ROULETTE)));
}

#[test]
fn a_sealed_phase_takes_seals_and_then_what_was_sealed() {
    let mut sim = Sim::new(8, |_| {});
    let sends = (0..8)
        .map(|i| sim.enter_game(user(i), 0, HIGHLOW))
        .collect();
    sim.block(200, sends);
    let table = seated(&sim.block(200, Vec::new()))[0].0;
    let keys: Vec<AccountId> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.key)
        .collect();
    let mut rounds = 0;
    let mut withheld = false;
    while sim.tables.table(table).is_some() && rounds < 5 {
        while sim.tables.table(table).is_some()
            && !summary(&sim, table)
                .get("acting")
                .and_then(|a| a.as_bool())
                .unwrap()
        {
            if stage(&sim, table) == "opening" {
                let r = round(&sim, table);
                let sends = keys.iter().map(|k| sim.open(*k, table, r)).collect();
                sim.block(200, sends);
            } else {
                sim.block(200, Vec::new());
            }
        }
        if sim.tables.table(table).is_none() {
            break;
        }
        check_views(&sim, table);
        let t = sim.tables.table(table).unwrap();
        let phase = t.leaf();
        let phase = Json::parse(std::str::from_utf8(&phase).unwrap()).unwrap();
        let phase = phase
            .get("heat")
            .and_then(|h| h.get("phaseIndex"))
            .and_then(|p| p.as_int())
            .unwrap() as usize;
        // An open action is refused in a sealed phase: the block would show it.
        sim.seq += 1;
        let open = Send::Play(
            keys[0],
            PlayCall::Act {
                table,
                seq: sim.seq,
                action: r#"{"type":"high"}"#.into(),
            },
        );
        sim.block(200, vec![open]);
        assert_eq!(sim.results[0], Err("table/sealed".to_string()));
        // Seats 0 to 3 seal a call; in the first round seat 3 does not reveal its seal.
        let mut reveals = Vec::new();
        let mut sends = Vec::new();
        for (seat, key) in keys.iter().enumerate().take(4) {
            let side = if seat % 2 == 0 { "high" } else { "low" };
            let salt = keccak256(&[seat as u8, rounds as u8]);
            let (seal, reveal) = seal_and_reveal(table, phase, seat, &salt, &[Action::new(side)]);
            sim.seq += 1;
            sends.push(Send::Play(
                *key,
                PlayCall::Act {
                    table,
                    seq: sim.seq,
                    action: seal.to_json().canonical(),
                },
            ));
            reveals.push((*key, reveal));
        }
        sim.block(200, sends);
        assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
        // Nothing of what was sealed is in the engine's state while the phase runs.
        let leaf = sim.tables.table(table).unwrap().leaf();
        let leaf = Json::parse(std::str::from_utf8(&leaf).unwrap()).unwrap();
        let picks = leaf
            .get("heat")
            .and_then(|h| h.get("state"))
            .and_then(|s| s.get("picks"))
            .unwrap()
            .clone();
        assert!(picks.as_arr().unwrap().iter().all(Json::is_null));
        while stage(&sim, table) != "reveal" {
            sim.block(200, Vec::new());
        }
        // A reveal of something else than was sealed is refused.
        let mut sends = Vec::new();
        let (_, wrong) = seal_and_reveal(table, phase, 0, &[9; 32], &[Action::new("low")]);
        sim.seq += 1;
        sends.push(Send::Play(
            keys[0],
            PlayCall::Act {
                table,
                seq: sim.seq,
                action: wrong.to_json().canonical(),
            },
        ));
        for (key, reveal) in reveals.iter().take(if rounds == 0 { 3 } else { 4 }) {
            sim.seq += 1;
            sends.push(Send::Play(
                *key,
                PlayCall::Act {
                    table,
                    seq: sim.seq,
                    action: reveal.to_json().canonical(),
                },
            ));
        }
        sim.block(200, sends);
        assert_eq!(sim.results[0], Err("table/bad-seal".to_string()));
        assert!(
            sim.results[1..].iter().all(|r| r.is_ok()),
            "{:?}",
            sim.results
        );
        let mut events = Vec::new();
        while stage(&sim, table) == "reveal" || stage(&sim, table) == "revealed" {
            events.extend(sim.block(200, Vec::new()));
        }
        // The seat that withheld its seal is counted as missing the round, like a missed link.
        if events
            .iter()
            .any(|e| matches!(e, Event::Missed { seat: 3, .. }))
        {
            withheld = true;
        }
        let leaf = sim.tables.table(table).unwrap().leaf();
        let leaf = Json::parse(std::str::from_utf8(&leaf).unwrap()).unwrap();
        let picks = leaf
            .get("heat")
            .and_then(|h| h.get("state"))
            .and_then(|s| s.get("picks"))
            .unwrap()
            .clone();
        let picks: Vec<Option<&str>> = picks.as_arr().unwrap().iter().map(Json::as_str).collect();
        let withheld_now = if rounds == 0 { None } else { Some("low") };
        assert_eq!(
            &picks[..4],
            &[Some("high"), Some("low"), Some("high"), withheld_now],
            "the revealed calls are in, a withheld one is not"
        );
        check_views(&sim, table);
        rounds += 1;
    }
    assert!(withheld);
    // The heat goes on to its end and is settled by the kernel.
    for _ in 0..400 {
        if sim.tables.table(table).is_none() {
            break;
        }
        let sends = if stage(&sim, table) == "opening" {
            let r = round(&sim, table);
            keys.iter().map(|k| sim.open(*k, table, r)).collect()
        } else {
            Vec::new()
        };
        sim.block(200, sends);
    }
    assert_eq!(sim.tables.stats.settled, 1);
    assert!(sim.kernel.tables.is_empty() && sim.kernel.holds.is_empty());
}

/// Play the heat a newcomer with bound MINE starts in a tier-0 lobby that asks for `game`, the
/// newcomer opening every round and `tap` choosing its own actions. Returns the table's seats and
/// the events.
fn newcomer_heat(
    asked: Option<mine_kernel::GameId>,
    mut tap: impl FnMut(&Sim, u64) -> Vec<Action>,
) -> (Sim, Vec<AccountId>, Vec<Event>) {
    let mut sim = Sim::new(1, |r| r.house_seats = true);
    let newcomer = id(5_000);
    grant(&mut sim, newcomer);
    let send = match asked {
        Some(g) => sim.enter_game(newcomer, 0, g),
        None => sim.enter(newcomer, 0),
    };
    sim.block(200, vec![send]);
    assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    let mut events = Vec::new();
    let mut table = None;
    for _ in 0..3 {
        events.extend(sim.block(200, Vec::new()));
        if let Some((t, _)) = seated(&events).first() {
            table = Some(*t);
            break;
        }
    }
    let table = table.expect("the newcomer is seated within three blocks of the buy-in");
    let seats: Vec<AccountId> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.key)
        .collect();
    let mut tapped_round = None;
    for _ in 0..1_000 {
        if sim.tables.table(table).is_none() {
            break;
        }
        let t = sim.tables.table(table).unwrap();
        let s = t.summary();
        let r = round(&sim, table);
        let mut sends = Vec::new();
        if stage(&sim, table) == "opening" {
            sends.push(sim.open(newcomer, table, r));
        } else if s.get("acting").and_then(|a| a.as_bool()) == Some(true) && tapped_round != Some(r)
        {
            tapped_round = Some(r);
            for action in tap(&sim, table) {
                sim.seq += 1;
                sends.push(Send::Play(
                    newcomer,
                    PlayCall::Act {
                        table,
                        seq: sim.seq,
                        action: action.to_json().canonical(),
                    },
                ));
            }
        }
        if sim.tables.table(table).is_some() {
            check_views(&sim, table);
        }
        events.extend(sim.block(200, sends));
    }
    (sim, seats, events)
}

#[test]
fn a_newcomer_with_bound_mine_starts_at_once_against_the_chains_own_house_seats() {
    let newcomer = id(5_000);
    let (sim, seats, events) = newcomer_heat(None, |_, _| vec![Action::new("dozen-2")]);
    assert_eq!(seats.len(), 8);
    assert!(seats.contains(&newcomer));
    let bots = &sim.kernel.params.keys.bots;
    assert_eq!(seats.iter().filter(|k| bots.contains(k)).count(), 7);
    // The heat was played to its end and paid; no house seat missed anything or was idle.
    assert_eq!(sim.tables.stats.settled, 1);
    assert!(!events
        .iter()
        .any(|e| matches!(e, Event::Missed { seat, .. } if seats[*seat] != newcomer)));
    // The house seats bet every round: five chips each, the strategy's whole hand.
    let rounds_bet = events
        .iter()
        .filter_map(|e| match e {
            Event::Heat { what, .. }
                if what.get("t").and_then(|t| t.as_str()) == Some("action") =>
            {
                what.get("seat").and_then(|s| s.as_int())
            }
            _ => None,
        })
        .filter(|s| seats[*s as usize] != newcomer)
        .count();
    assert_eq!(rounds_bet, 7 * 5 * 6);
    // Nothing is left held, and the bot pool was paid what its seats won through the kernel.
    assert!(sim.kernel.tables.is_empty() && sim.kernel.holds.is_empty());
    let settled = events
        .iter()
        .find_map(|e| match e {
            Event::Settled { split, .. } => Some(split.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(settled.len(), 8);
}

#[test]
fn house_seats_play_high_or_low_by_the_odds_and_seal_like_everyone() {
    let newcomer = id(5_000);
    let (sim, seats, events) = newcomer_heat(Some(HIGHLOW), |_, _| Vec::new());
    assert_eq!(seats.len(), 8);
    assert_eq!(sim.tables.stats.settled, 1);
    // Every house seat called every round, after the phase closed: no action of theirs is
    // logged before the seals opened, and each round the seven calls are the same side.
    let calls: Vec<(i64, String)> = events
        .iter()
        .filter_map(|e| match e {
            Event::Heat { what, .. }
                if what.get("t").and_then(|t| t.as_str()) == Some("action") =>
            {
                let seat = what.get("seat").and_then(|s| s.as_int())?;
                let kind = what.get("action")?.get("type")?.as_str()?.to_string();
                (seats[seat as usize] != newcomer && kind != "double").then_some((seat, kind))
            }
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 7 * 5, "{calls:?}");
    for round in calls.chunks(7) {
        assert!(round.iter().all(|(_, k)| *k == round[0].1));
    }
    // The newcomer called nothing and scored nothing.
    let split = events
        .iter()
        .find_map(|e| match e {
            Event::Settled { scores, .. } => Some(scores.clone()),
            _ => None,
        })
        .unwrap();
    let me = seats.iter().position(|k| *k == newcomer).unwrap();
    assert_eq!(split[me], 0);
}

#[test]
fn house_seats_are_bought_for_a_newcomer_and_leave_when_it_does() {
    let mut sim = Sim::new(1, |r| r.house_seats = true);
    let newcomer = id(5_000);
    grant(&mut sim, newcomer);
    let send = sim.enter(newcomer, 0);
    sim.block(200, vec![send]);
    let bots_held = |sim: &Sim| {
        sim.kernel
            .holds
            .values()
            .filter(|h| h.payee == Payee::Bots)
            .count()
    };
    // The block after the buy-in, the chain buys in seven house seats; the newcomer leaves in it.
    let leave = Send::Kernel(
        newcomer,
        TxBody::Leave {
            lobby: mine_kernel::Lobby { tier: 0, room: 0 },
        },
    );
    sim.block(200, vec![leave]);
    assert_eq!(bots_held(&sim), 7);
    // With nobody left to play, the house seats are released in full and no table is seated.
    let events = sim.run(2_000);
    assert!(seated(&events).is_empty());
    assert_eq!(bots_held(&sim), 0);
    assert!(sim.kernel.holds.is_empty());
}
