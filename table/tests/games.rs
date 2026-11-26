//! What the table layer gained for more than one game: a lobby that is a (tier, game) pair, a
//! sealed phase on a public chain, house seats the chain plays itself, and a view a light client
//! checks against the proven leaf.
mod common;
use common::*;
use mine_core::{keccak256, Action, Json};
use mine_kernel::{AccountId, Payee, TxBody};
use mine_table::games::{
    game, SKILL_CRAPS, SKILL_DRAGON_TIGER, SKILL_HOLD_THE_LINE, SKILL_ROULETTE, SKILL_THE_WELL,
};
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

/// Dragon Tiger's state in the table's leaf.
fn dt_state(sim: &Sim, table: u64) -> Json {
    let leaf = sim.tables.table(table).unwrap().leaf();
    let leaf = Json::parse(std::str::from_utf8(&leaf).unwrap()).unwrap();
    leaf.get("heat").unwrap().get("state").unwrap().clone()
}

/// Each seat's choice as Dragon Tiger's kit holds it while the round is open.
fn choices(sim: &Sim, table: u64) -> Vec<Option<String>> {
    let state = dt_state(sim, table);
    let kit = state.get("kit").unwrap();
    kit.get("choice")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .map(|c| c.as_str().map(str::to_string))
        .collect()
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
    assert_eq!(sim.kernel.accounts[&who].mine, sim.kernel.grant(false));
    {
        let acct = sim.kernel.accounts.get_mut(&who).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert_eq!(sim.kernel.accounts[&who].bound, sim.kernel.grant(false));
}

#[test]
fn a_lobby_is_a_tier_and_a_game() {
    let mut sim = Sim::new(16, |_| {});
    // Eight ask for Dragon Tiger and eight ask for nothing, in the same tier's lobby.
    let mut sends: Vec<Send> = (0..8)
        .map(|i| sim.enter_game(user(i), 0, SKILL_DRAGON_TIGER))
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
    let asked = games
        .iter()
        .find(|(g, _)| *g == SKILL_DRAGON_TIGER.0)
        .unwrap();
    assert!(asked.1.iter().all(|k| (0..8).any(|i| user(i) == *k)));
    let roulette = games.iter().find(|(g, _)| *g == SKILL_ROULETTE.0).unwrap();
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
        .any(|e| matches!(e, Event::Seated { game, .. } if *game == SKILL_ROULETTE)));
}

#[test]
fn a_sealed_phase_takes_seals_and_then_what_was_sealed() {
    let mut sim = Sim::new(8, |_| {});
    let sends = (0..8)
        .map(|i| sim.enter_game(user(i), 0, SKILL_DRAGON_TIGER))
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
                action: r#"{"type":"d1"}"#.into(),
            },
        );
        sim.block(200, vec![open]);
        assert_eq!(sim.results[0], Err("table/sealed".to_string()));
        // Seats 0 to 3 seal a card, the round's own, on a side; in the first round seat 3 does
        // not reveal its seal.
        let mut reveals = Vec::new();
        let mut sends = Vec::new();
        let play = |seat: usize| {
            format!(
                "{}{}",
                if seat.is_multiple_of(2) { 'd' } else { 't' },
                rounds + 1
            )
        };
        for (seat, key) in keys.iter().enumerate().take(4) {
            let salt = keccak256(&[seat as u8, rounds as u8]);
            let (seal, reveal) =
                seal_and_reveal(table, phase, seat, &salt, &[Action::new(&play(seat))]);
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
        assert!(choices(&sim, table).iter().all(Option::is_none));
        while stage(&sim, table) != "reveal" {
            sim.block(200, Vec::new());
        }
        // A reveal of something else than was sealed is refused.
        let mut sends = Vec::new();
        let (_, wrong) = seal_and_reveal(table, phase, 0, &[9; 32], &[Action::new("t8")]);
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
        // What each seat played, as the table handed it to the game when the seals opened.
        let mut opened: Vec<Option<String>> = vec![None; 8];
        for e in &events {
            if let Event::Heat { what, .. } = e {
                if what.get("t").and_then(|t| t.as_str()) == Some("action") {
                    let seat = what.get("seat").and_then(|s| s.as_int()).unwrap() as usize;
                    let kind = what.get("action").and_then(|a| a.get("type"));
                    opened[seat] = kind.and_then(|k| k.as_str()).map(str::to_string);
                }
            }
        }
        // The seat that withheld its seal is counted as missing the round, like a missed link.
        if events
            .iter()
            .any(|e| matches!(e, Event::Missed { seat: 3, .. }))
        {
            withheld = true;
        }
        // The revealed plays are in. A withheld seal is played for its seat by the table's rule
        // (its highest card on a drawn side), never as what it sealed.
        let want: Vec<Option<String>> = (0..3).map(|seat| Some(play(seat))).collect();
        assert_eq!(&opened[..3], &want[..], "the revealed plays are in");
        if rounds == 0 {
            assert_ne!(opened[3], Some(play(3)), "a withheld seal is not played");
        } else {
            assert_eq!(opened[3], Some(play(3)));
        }
        check_views(&sim, table);
        rounds += 1;
    }
    assert!(withheld);
    // The heat goes on to its end and is settled by the kernel.
    for _ in 0..3_000 {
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

/// The house seats' actions in a heat's events, as (seat, the action's type).
fn house_actions(seats: &[AccountId], newcomer: AccountId, events: &[Event]) -> Vec<(i64, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Heat { what, .. }
                if what.get("t").and_then(|t| t.as_str()) == Some("action") =>
            {
                let seat = what.get("seat").and_then(|s| s.as_int())?;
                let kind = what.get("action")?.get("type")?.as_str()?.to_string();
                (seats[seat as usize] != newcomer).then_some((seat, kind))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_newcomer_with_bound_mine_starts_at_once_against_the_chains_own_house_seats() {
    let newcomer = id(5_000);
    // The tier's rotation: Roulette with lanterns. The newcomer seals nothing.
    let (sim, seats, events) = newcomer_heat(None, |_, _| Vec::new());
    assert_eq!(seats.len(), 8);
    assert!(seats.contains(&newcomer));
    let bots = &sim.kernel.params.keys.bots;
    assert_eq!(seats.iter().filter(|k| bots.contains(k)).count(), 7);
    // The heat was played to its end and paid; no house seat missed anything or was idle.
    assert_eq!(sim.tables.stats.settled, 1);
    assert!(!events
        .iter()
        .any(|e| matches!(e, Event::Missed { seat, .. } if seats[*seat] != newcomer)));
    // Every house seat placed a lantern every spin: eight spins at least (and a tie spin).
    let placed = house_actions(&seats, newcomer, &events);
    let mut by_seat = std::collections::BTreeMap::<i64, usize>::new();
    for (seat, _) in &placed {
        *by_seat.entry(*seat).or_default() += 1;
    }
    assert_eq!(by_seat.len(), 7);
    assert!(by_seat.values().all(|&n| n >= 8), "{by_seat:?}");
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
fn house_seats_play_at_the_close_and_seal_like_everyone() {
    let newcomer = id(5_000);
    let (sim, seats, events) = newcomer_heat(Some(SKILL_HOLD_THE_LINE), |_, _| Vec::new());
    assert_eq!(seats.len(), 6);
    assert_eq!(sim.tables.stats.settled, 1);
    // Every house seat sealed a depth every ride, played when the seals opened.
    let calls = house_actions(&seats, newcomer, &events);
    assert!(calls.len() >= 5 * 6, "{calls:?}");
    assert_eq!(calls.len() % 5, 0, "{calls:?}");
    assert!(calls
        .iter()
        .all(|(_, k)| ["d1", "d2", "d3", "d4", "d5", "d6"].contains(&k.as_str())));
    // The newcomer sealed nothing: it stepped off at level 1 every ride.
    let me = seats.iter().position(|k| *k == newcomer).unwrap();
    assert!(me < 6);
}

#[test]
fn a_newcomers_craps_heat_shows_every_seat_only_what_the_leaf_proves() {
    let newcomer = id(5_000);
    // `newcomer_heat` checks every seat's view and a spectator's against the leaf in every block.
    // The newcomer taps a choice in the clear, which a sealed phase refuses.
    let (sim, seats, events) = newcomer_heat(Some(SKILL_CRAPS), |_, _| vec![Action::new("pass")]);
    assert_eq!(seats.len(), 8);
    assert_eq!(sim.tables.stats.settled, 1);
    // Seven house seats, a choice each, eight rounds at least.
    assert!(house_actions(&seats, newcomer, &events).len() >= 7 * 8);
    let me = seats.iter().position(|k| *k == newcomer).unwrap();
    assert!(me < 8);
}

#[test]
fn a_lone_newcomers_dragon_tiger_table_is_seated_with_house_seats_and_settles() {
    let newcomer = id(5_000);
    // The newcomer sends nothing: a seat that sends none plays its lowest card on Dragon.
    // `newcomer_heat` checks every view against the leaf in every block.
    let (sim, seats, events) = newcomer_heat(Some(SKILL_DRAGON_TIGER), |_, _| Vec::new());
    assert_eq!(seats.len(), 8);
    let bots = &sim.kernel.params.keys.bots;
    assert_eq!(seats.iter().filter(|k| bots.contains(k)).count(), 7);
    assert_eq!(sim.tables.stats.settled, 1);
    // Every house seat played a card on a side every round, at the reveal.
    let picks = house_actions(&seats, newcomer, &events);
    assert!(picks.len() >= 7 * 8, "{picks:?}");
    assert!(picks
        .iter()
        .all(|(_, k)| k.starts_with('d') || k.starts_with('t')));
    assert!(sim.kernel.tables.is_empty() && sim.kernel.holds.is_empty());
}

#[test]
fn a_newcomers_well_heat_shows_every_seat_only_what_the_leaf_proves() {
    // `newcomer_heat` checks every seat's view and a spectator's against the leaf in every block.
    let (sim, seats, _) = newcomer_heat(Some(SKILL_THE_WELL), |_, _| Vec::new());
    assert_eq!(seats.len(), 6);
    assert_eq!(sim.tables.stats.settled, 1);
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

/// One world of a Dragon Tiger heat a newcomer starts against seven house seats, run to the
/// close of round 0's sealed plays and on until the house's plays are handed to the engine. From
/// the view after the block that closed the sealing, the chain's seeds are `salt`'s: another world
/// the chain could have been in after the close. Returns the leaf as it stood in the last block
/// before the close (everything public before it), the target view, and each house seat's play.
fn house_calls_in_a_world(newcomer: AccountId, salt: u8) -> (Json, u64, Vec<(usize, String)>) {
    let mut sim = Sim::new(1, |r| r.house_seats = true);
    grant(&mut sim, newcomer);
    sim.block(200, vec![sim.enter_game(newcomer, 0, SKILL_DRAGON_TIGER)]);
    let mut events = Vec::new();
    let mut table = None;
    for _ in 0..3 {
        events.extend(sim.block(200, Vec::new()));
        table = seated(&events).first().map(|(t, _)| *t);
        if table.is_some() {
            break;
        }
    }
    let table = table.expect("seated");
    let newcomer_seat = sim
        .tables
        .table(table)
        .unwrap()
        .seat_of(&newcomer)
        .expect("the newcomer is seated");
    let mut before = None;
    let mut target = None;
    for _ in 0..200 {
        let leaf =
            Json::parse(std::str::from_utf8(&sim.tables.table(table).unwrap().leaf()).unwrap())
                .unwrap();
        let st = stage(&sim, table);
        if st == "play" && target.is_none() {
            before = Some(leaf);
        } else if st == "reveal" && target.is_none() {
            let view: u64 = summary(&sim, table)
                .get("stage")
                .and_then(|s| s.get("view"))
                .and_then(|v| v.as_str())
                .unwrap()
                .parse()
                .unwrap();
            // Nothing of that view's seed is in the chain yet: it is drawn from here on.
            assert!(!sim
                .seeds
                .contains_key(&mine_table::SeedId { term: 0, view }));
            sim.salt = Some((view, salt));
            target = Some(view);
        }
        let out = sim.block(200, Vec::new());
        let calls: Vec<(usize, String)> = out
            .iter()
            .filter_map(|e| match e {
                Event::Heat { what, .. }
                    if what.get("t").and_then(|t| t.as_str()) == Some("action") =>
                {
                    let kind = what.get("action")?.get("type")?.as_str()?.to_string();
                    Some((what.get("seat")?.as_int()? as usize, kind))
                }
                _ => None,
            })
            .filter(|(seat, _)| *seat != newcomer_seat)
            .collect();
        if !calls.is_empty() {
            return (before.unwrap(), target.unwrap(), calls);
        }
    }
    panic!("the house never played");
}

#[test]
fn nobody_who_knows_everything_public_before_the_close_can_predict_the_house_better_than_chance() {
    // Dragon Tiger's house strategy draws its side by a coin and its card among its small ones
    // (`mine_skill::house::dragon_tiger`): the side is the part to guess, Dragon half the time.
    let newcomer = id(5_000);
    const WORLDS: u8 = 64;
    let mut public = None;
    let (mut samples, mut dragons, mut old_rule_right) = (0, 0, 0);
    let mut by_seat: std::collections::BTreeMap<usize, std::collections::BTreeSet<String>> =
        Default::default();
    for salt in 1..=WORLDS {
        let (leaf, view, calls) = house_calls_in_a_world(newcomer, salt);
        // Everything public before the close is the same in every world: whatever a seat
        // computes from it, it computes the same guess in all of them.
        match &public {
            None => public = Some((leaf.clone(), view)),
            Some(p) => assert_eq!(
                *p,
                (leaf.clone(), view),
                "the worlds part only after the close"
            ),
        }
        // The attack an older rule allowed: run the published strategy on the leaf's state with
        // the leaf's own house seed, as the chain used to draw it.
        let heat = leaf.get("heat").unwrap();
        let state = mine_skill::dragon_tiger::state_from_json(heat.get("state").unwrap()).unwrap();
        let house_seed =
            mine_core::parse_hex(leaf.get("houseSeed").unwrap().as_str().unwrap()).unwrap();
        let phase = heat.get("phaseIndex").unwrap().as_int().unwrap() as u64;
        assert_eq!(calls.len(), 7, "seven house seats play");
        for (seat, call) in calls {
            let mut data = b"draupnir/house/v1".to_vec();
            data.extend_from_slice(&house_seed);
            data.extend_from_slice(&phase.to_be_bytes());
            data.extend_from_slice(&(seat as u32).to_be_bytes());
            let mut rng = mine_core::Rng::from_seed(&keccak256(&data));
            let guess = mine_skill::house::dragon_tiger(&state, seat, &mut rng);
            samples += 1;
            dragons += usize::from(call.starts_with('d'));
            old_rule_right += usize::from(guess[0].kind[..1] == call[..1]);
            by_seat
                .entry(seat)
                .or_default()
                .insert(call[..1].to_string());
        }
    }
    // Every house seat played both sides across the worlds: no function of what was public
    // before the close names its side.
    assert!(
        by_seat.values().all(|sides| sides.len() == 2),
        "{by_seat:?}"
    );
    // The best any guess made before the close can do is chance; the older rule's simulation
    // does no better (it is right as often as two independent coins agree); before the house
    // moved at the close it was right every time.
    let p_dragon = dragons as f64 / samples as f64;
    let p_old = old_rule_right as f64 / samples as f64;
    println!(
        "house plays: {samples} samples, Dragon {p_dragon:.3}, older-rule guess right {p_old:.3}"
    );
    assert!((p_dragon - 0.5).abs() < 0.1, "{p_dragon} of {samples}");
    assert!(
        p_old <= p_dragon.max(1.0 - p_dragon) + 0.05,
        "the older rule's guess was right {p_old} of the time"
    );
}

/// The F6 build matrix: poker is catalogued exactly where its shuffle backend compiles — the
/// `toy` feature, debug assertions and a dev-derived profile together (tests and dev builds).
/// A release-derived profile, with or without the feature, lists no private-money product it
/// cannot settle.
#[test]
fn poker_is_catalogued_exactly_where_the_toy_backend_is() {
    let listed = mine_table::games::catalogue()
        .iter()
        .any(|g| g.id == mine_table::games::POKER_HU);
    assert_eq!(
        listed,
        cfg!(feature = "toy") && mine_poker_crypto::shuffle::TOY
    );
}
