//! Property tests of the three skill tables: points are conserved in every round of every heat,
//! no score ever falls, the pool's division never pays more than the pool, the state survives the
//! JSON a leaf commits to, and nothing a seat, a house rule or a leaf can hand the game makes it
//! panic.
use mine_core::{
    payouts, Action, GameModule, Heat, HeatConfig, HeatStatus, Json, Rng, Seat, SeatInit,
    SeedSource, Value,
};
use mine_skill::kit::{part_of, pot_weight, shape_of, Part};
use mine_skill::{
    blackjack, craps, dragon_tiger, house, roulette, sprint, well, Blackjack, Craps, DragonTiger,
    Roulette, Sprint, Well,
};
use mine_skill::{hold_the_line, HoldTheLine};
use proptest::prelude::*;
use std::collections::BTreeMap;

/// What the tests need of a table beyond `GameModule`.
trait Table: GameModule + Clone + Default {
    fn from_json(j: &Json) -> Option<Self::State>;
    fn house(s: &Self::State, seat: Seat, rng: &mut Rng) -> Vec<Action>;
    fn withheld(s: &Self::State, seat: Seat, rng: &mut Rng) -> Vec<Action>;
    /// The points every seat has put in for the rounds begun so far, the points not in a score
    /// (the pot in play, or what the settled round left to roll on or, after the last, lost),
    /// and whether the tie round is being played.
    fn ledger(s: &Self::State) -> (i64, i64, bool);
    /// The sum of every ante of a whole heat.
    fn antes(s: &Self::State) -> i64;
    /// Options a heat may be made with, by index.
    fn options(pick: u8) -> Json;
}

fn obj(pairs: &[(&str, i64)]) -> Json {
    Json::obj(pairs.iter().map(|(k, v)| (*k, Json::Int(*v))))
}

impl Table for Roulette {
    fn from_json(j: &Json) -> Option<roulette::State> {
        roulette::state_from_json(j)
    }
    fn house(s: &roulette::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        house::roulette(s, seat, rng)
    }
    fn withheld(s: &roulette::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        house::roulette_withheld(s, seat, rng)
    }
    fn ledger(s: &roulette::State) -> (i64, i64, bool) {
        let shape = shape_of(s.o.spins as u32);
        let paid_in: i64 = (0..=s.round.min(s.o.spins as u32 - 1))
            .map(|r| {
                let w = if part_of(shape, r) == Part::Finish {
                    s.o.finish
                } else {
                    1
                };
                s.o.ante * w * s.seats as i64
            })
            .sum();
        let out = match (s.stage, &s.spin) {
            (roulette::Stage::Pay | roulette::Stage::Done, Some(spin)) => spin.left,
            _ => s.pot,
        };
        (paid_in, out, s.kit.tie.is_some())
    }
    fn antes(s: &roulette::State) -> i64 {
        roulette::antes(&s.o, s.seats)
    }
    fn options(pick: u8) -> Json {
        let quick = [
            ("betMs", 1000),
            ("spinMs", 10),
            ("revealMs", 1),
            ("payMs", 10),
        ];
        let more: &[(&str, i64)] = match pick % 8 {
            0 => &[],
            1 => &[("spins", 3)],
            2 => &[
                ("spins", 9),
                ("ante", 1_000_000),
                ("finish", 5),
                ("sparks", 5),
            ],
            3 => &[("add", 1), ("ante", 1)],
            4 => &[("sparks", 1), ("finish", 1)],
            5 => &[("spins", 5), ("ante", 7)],
            6 => &[("spins", 4), ("add", 1), ("sparks", 2)],
            _ => &[("ante", 999_983)],
        };
        obj(&[&quick[..], more].concat())
    }
}

impl Table for DragonTiger {
    fn from_json(j: &Json) -> Option<dragon_tiger::State> {
        dragon_tiger::state_from_json(j)
    }
    fn house(s: &dragon_tiger::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        house::dragon_tiger(s, seat, rng)
    }
    fn withheld(s: &dragon_tiger::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        house::dragon_tiger_withheld(s, seat, rng)
    }
    fn ledger(s: &dragon_tiger::State) -> (i64, i64, bool) {
        let shape = shape_of(dragon_tiger::HAND);
        let paid_in: i64 = (0..=s.round.min(dragon_tiger::HAND - 1))
            .map(|r| s.o.ante * pot_weight(shape, r) * s.n as i64)
            .sum();
        let out = match (s.stage, &s.out) {
            (dragon_tiger::Stage::Pay | dragon_tiger::Stage::Done, Some(out)) => {
                out.carried + out.lost
            }
            _ => s.pot,
        };
        (paid_in, out, s.kit.tie.is_some())
    }
    fn antes(s: &dragon_tiger::State) -> i64 {
        dragon_tiger::antes(&s.o, s.n)
    }
    fn options(pick: u8) -> Json {
        let quick = [
            ("pickMs", 1000),
            ("openMs", 10),
            ("turnMs", 10),
            ("payMs", 10),
        ];
        let more: &[(&str, i64)] = match pick % 6 {
            0 => &[],
            1 => &[("ante", 2)],
            2 => &[("ante", 100_000), ("sparks", 5)],
            3 => &[("sparkCard", 0)],
            4 => &[("sparks", 1), ("ante", 33)],
            _ => &[("sparkCard", 0), ("sparks", 4), ("ante", 99_991)],
        };
        obj(&[&quick[..], more].concat())
    }
}

impl Table for Craps {
    fn from_json(j: &Json) -> Option<craps::State> {
        craps::state_from_json(j)
    }
    fn house(s: &craps::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        house::craps(s, seat, rng)
    }
    fn withheld(_: &craps::State, _: Seat, _: &mut Rng) -> Vec<Action> {
        Vec::new()
    }
    fn ledger(s: &craps::State) -> (i64, i64, bool) {
        let shape = shape_of(s.o.rounds as u32);
        let paid_in: i64 = (0..=s.round.min(s.o.rounds as u32 - 1))
            .map(|r| {
                let w = if pot_weight(shape, r) > 1 {
                    s.o.finish
                } else {
                    1
                };
                s.o.ante * w * s.n as i64
            })
            .sum();
        let out = match (s.stage, &s.out) {
            (craps::Stage::Pay | craps::Stage::Done, Some(out)) => out.carried + out.lost,
            _ => s.pot,
        };
        (paid_in, out, s.kit.tie.is_some())
    }
    fn antes(s: &craps::State) -> i64 {
        craps::antes(&s.o, s.n)
    }
    fn options(pick: u8) -> Json {
        let quick = [
            ("betMs", 1000),
            ("openMs", 10),
            ("rollMs", 1),
            ("payMs", 10),
        ];
        let more: &[(&str, i64)] = match pick % 7 {
            0 => &[],
            1 => &[("rounds", 1)],
            2 => &[
                ("rounds", 30),
                ("ante", 100_000),
                ("finish", 5),
                ("sparks", 5),
            ],
            3 => &[("rounds", 3), ("ante", 1)],
            4 => &[("finish", 1), ("marks", 0)],
            5 => &[("rounds", 9), ("sparks", 1), ("ante", 7)],
            _ => &[("rounds", 2), ("finish", 3), ("ante", 99_991)],
        };
        obj(&[&quick[..], more].concat())
    }
}

impl Table for Blackjack {
    fn from_json(j: &Json) -> Option<blackjack::State> {
        blackjack::state_from_json(j)
    }
    fn house(s: &blackjack::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        blackjack::house(s, seat, rng)
    }
    fn withheld(_: &blackjack::State, _: Seat, _: &mut Rng) -> Vec<Action> {
        Vec::new()
    }
    fn ledger(s: &blackjack::State) -> (i64, i64, bool) {
        let shape = shape_of(s.o.hands as u32);
        let paid_in: i64 = (0..=s.hand.min(s.o.hands as u32 - 1))
            .map(|h| {
                let w = if pot_weight(shape, h) > 1 {
                    s.o.finish
                } else {
                    1
                };
                s.o.ante * w * s.seats as i64
            })
            .sum();
        // Once a hand is paid, what it left: its pot less what the seats took.
        let out = match (s.stage, &s.gains) {
            (blackjack::Stage::Pay | blackjack::Stage::Done, Some(gains)) => {
                s.paid_pot - gains.iter().sum::<i64>()
            }
            _ => s.pot,
        };
        (paid_in, out, s.kit.tie.is_some())
    }
    fn antes(s: &blackjack::State) -> i64 {
        blackjack::antes(&s.o, s.seats)
    }
    fn options(pick: u8) -> Json {
        let quick = [
            ("dealMs", 10),
            ("decideMs", 1000),
            ("againMs", 500),
            ("revealMs", 1),
            ("dealerMs", 1),
            ("payMs", 10),
        ];
        let more: &[(&str, i64)] = match pick % 6 {
            0 => &[],
            1 => &[("hands", 3), ("ante", 1)],
            2 => &[
                ("hands", 10),
                ("ante", 1_000_000),
                ("finish", 5),
                ("cap", 9),
            ],
            3 => &[("push", 0), ("cap", 1)],
            4 => &[("finish", 1), ("ante", 7)],
            _ => &[("hands", 4), ("ante", 999_983), ("cap", 2)],
        };
        obj(&[&quick[..], more].concat())
    }
}

impl Table for Sprint {
    fn from_json(j: &Json) -> Option<sprint::State> {
        sprint::state_from_json(j)
    }
    fn house(s: &sprint::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        sprint::house(s, seat, rng)
    }
    fn withheld(s: &sprint::State, seat: Seat, _: &mut Rng) -> Vec<Action> {
        sprint::withheld(s, seat)
    }
    fn ledger(s: &sprint::State) -> (i64, i64, bool) {
        let paid_in: i64 = (0..=s.round.min(s.o.rounds as u32 - 1))
            .map(|r| s.o.ante * sprint::weight(&s.o, r) * s.n as i64)
            .sum();
        let out = match (s.stage, &s.out) {
            (sprint::Stage::Pay | sprint::Stage::Done, Some(out)) => out.carried + out.lost,
            _ => s.pot,
        };
        // Sprint has no tie round: a level paid place is ordered by a draw that moves no score.
        (paid_in, out, false)
    }
    fn antes(s: &sprint::State) -> i64 {
        sprint::antes(&s.o, s.n)
    }
    fn options(pick: u8) -> Json {
        let quick = [("pickMs", 1000), ("openMs", 10), ("payMs", 10)];
        let more: &[(&str, i64)] = match pick % 7 {
            0 => &[],
            1 => &[("ante", 2)],
            2 => &[
                ("ante", 100_000),
                ("kick", 8),
                ("floorLo", 9),
                ("floorHi", 16),
            ],
            3 => &[("floorLo", 0), ("floorHi", 0)],
            4 => &[("rounds", 4), ("places", 1), ("finish", 6), ("early", 3)],
            5 => &[("places", 2), ("kick", 0), ("ante", 33)],
            _ => &[
                ("rounds", 5),
                ("floorLo", 1),
                ("floorHi", 1),
                ("ante", 99_991),
            ],
        };
        obj(&[&quick[..], more].concat())
    }
}

impl Table for Well {
    fn from_json(j: &Json) -> Option<well::State> {
        well::state_from_json(j)
    }
    fn house(s: &well::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        well::house(s, seat, rng)
    }
    fn withheld(s: &well::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        well::withheld(s, seat, rng)
    }
    fn ledger(s: &well::State) -> (i64, i64, bool) {
        let shape = shape_of(s.o.rounds as u32);
        let last = (s.o.rounds - 1) as u32;
        let paid_in: i64 = (0..=s.round.min(last))
            .map(|r| {
                let w = if part_of(shape, r) == Part::Finish {
                    s.o.finish
                } else {
                    1
                };
                s.o.ante * w * s.n as i64
            })
            .sum();
        let out = match (s.stage, &s.pour) {
            (well::Stage::Pay | well::Stage::Done, Some(p)) => p.rolled + p.lost,
            _ => s.pot,
        };
        (paid_in, out, s.kit.tie.is_some())
    }
    fn antes(s: &well::State) -> i64 {
        well::antes(&s.o, s.n)
    }
    fn options(pick: u8) -> Json {
        let quick = [("askMs", 1000), ("pourMs", 10), ("payMs", 10)];
        let more: &[(&str, i64)] = match pick % 8 {
            0 => &[],
            1 => &[("hi", 16)],
            2 => &[("ante", 100_000), ("finish", 5), ("hi", 100)],
            3 => &[("top", 9), ("rounds", 9), ("lo", 3), ("hi", 60)],
            4 => &[("top", 2), ("rounds", 2), ("hi", 2)],
            5 => &[("lo", 0), ("hi", 0), ("ante", 1)],
            6 => &[("rounds", 1), ("finish", 3)],
            _ => &[("ante", 99_991), ("lo", 9), ("hi", 9)],
        };
        obj(&[&quick[..], more].concat())
    }
}

impl Table for HoldTheLine {
    fn from_json(j: &Json) -> Option<hold_the_line::State> {
        hold_the_line::state_from_json(j)
    }
    fn house(s: &hold_the_line::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        house::hold_the_line(s, seat, rng)
    }
    fn withheld(_: &hold_the_line::State, _: Seat, _: &mut Rng) -> Vec<Action> {
        Vec::new()
    }
    // Light, not antes: the light of the rides begun, and the light not in a score (what was
    // lost, and all of a ride not yet played).
    fn ledger(s: &hold_the_line::State) -> (i64, i64, bool) {
        let (begun, outstanding) = s.ledger();
        (begun, outstanding, s.kit.tie.is_some())
    }
    fn antes(s: &hold_the_line::State) -> i64 {
        hold_the_line::light_in_heat(&s.o)
    }
    fn options(pick: u8) -> Json {
        let quick = [("pickMs", 1000), ("showMs", 10)];
        let more: Vec<(&str, Json)> = match pick % 7 {
            0 => vec![],
            1 => vec![("rounds", Json::Int(1))],
            2 => vec![
                ("rounds", Json::Int(12)),
                ("finish", Json::Int(5)),
                ("light", Json::Int(100_000)),
            ],
            3 => vec![("light", Json::Int(1))],
            4 => vec![("levels", Json::Int(2)), ("out", Json::arr([1i64, 1]))],
            5 => vec![
                ("levels", Json::Int(9)),
                ("out", Json::arr([1i64, 0, 2, 0, 3, 0, 4, 0, 5])),
            ],
            _ => vec![
                ("light", Json::Int(7)),
                ("out", Json::arr([0i64, 0, 0, 0, 0, 1])),
            ],
        };
        Json::obj(quick.iter().map(|(k, v)| (*k, Json::Int(*v))).chain(more))
    }
}

/// An action no table lists, or one it lists with something wrong about it.
fn garbage(rng: &mut Rng) -> Action {
    let kinds = [
        "", "undo", "day", "dozen-9", "d0", "d9", "t8", "x1", "y7", "n12", "pass", "seal",
        "reveal", "day/5", "\u{0}", "dont", "hit", "stand", "dealer", "c0", "c5", "c9", "c", "a0",
        "a1", "a7", "a9", "spill",
    ];
    let mut a = Action::new(kinds[rng.int(kinds.len() as u64) as usize]);
    for _ in 0..rng.int(3) {
        let name = ["worth", "amount", "target", "extra"][rng.int(4) as usize];
        let value = match rng.int(5) {
            0 => Value::Int(i64::MAX),
            1 => Value::Int(i64::MIN),
            2 => Value::Int(rng.int(12) as i64 - 2),
            3 => Value::Str("8".into()),
            _ => Value::Bool(true),
        };
        a.params.insert(name.to_string(), value);
    }
    a
}

/// One of the actions the table lists for the seat, its amount drawn inside its range.
fn listed<G: Table>(game: &G, s: &G::State, seat: Seat, rng: &mut Rng) -> Option<Action> {
    let legal = game.legal(s, seat);
    if legal.is_empty() {
        return None;
    }
    let spec = &legal[rng.int(legal.len() as u64) as usize];
    let mut a = Action::new(&spec.kind);
    for p in &spec.params {
        let (min, max) = (p.min.unwrap_or(0), p.max.unwrap_or(0));
        a = a.with_int(&p.name, min + rng.int((max - min + 1) as u64) as i64);
    }
    Some(a)
}

/// Play one whole heat with seats that send listed actions, garbage, or nothing, and hold every
/// invariant after every step. Returns whether a tie round was played.
fn play<G: Table>(seats: usize, pick: u8, seed: i32, mood: u8) -> Result<bool, TestCaseError>
where
    G::State: PartialEq + std::fmt::Debug,
{
    let game = G::default();
    let config = HeatConfig {
        game: game.id().to_string(),
        seats,
        buy_in: "0".into(),
        payout_bps: mine_core::payout_for(&game, seats).unwrap(),
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: G::options(pick),
    };
    let mut heat = Heat::new(
        game.clone(),
        "h",
        config,
        SeedSource::Local(seed.to_string()),
    )
    .map_err(TestCaseError::fail)?;
    for i in 0..seats {
        heat.join(SeatInit {
            name: format!("s{i}"),
            bot: false,
            key: None,
            paid: None,
        })
        .map_err(|r| TestCaseError::fail(r.refused))?;
    }
    let mut rng = Rng::seeded(seed ^ 0x5eed);
    let mut now = 0i64;
    heat.start(now).map_err(TestCaseError::fail)?;
    let mut before: Vec<i64> = vec![0; seats];
    let mut tie = false;
    let mut at_tie: Option<i64> = None;
    for _ in 0..20_000 {
        if heat.status() == HeatStatus::Over {
            break;
        }
        let s = heat.state().expect("a started heat has a state").clone();
        // The state is what its JSON says, exactly.
        let json = game.state_json(&s);
        let read = G::from_json(&json);
        prop_assert_eq!(
            read.as_ref(),
            Some(&s),
            "the state does not survive its JSON"
        );
        prop_assert!(G::from_json(&Json::parse(&json.canonical()).unwrap()).is_some());
        // No score falls, and the points add up.
        let scores = game.scores(&s);
        for (seat, score) in scores.iter().enumerate() {
            prop_assert!(
                *score >= before[seat],
                "a score fell: {:?} after {:?}",
                scores,
                before
            );
        }
        before = scores.clone();
        let total: i64 = scores.iter().sum();
        let (paid_in, outstanding, in_tie) = G::ledger(&s);
        if in_tie {
            tie = true;
            let frozen = *at_tie.get_or_insert(total);
            prop_assert_eq!(total, frozen, "the tie round moved a score");
        } else {
            prop_assert_eq!(
                total + outstanding,
                paid_in,
                "points were made from nothing, or went nowhere"
            );
        }
        prop_assert!(total <= G::antes(&s));
        // Every view is drawn, for every seat and a spectator, and a seat past the table.
        for seat in (0..seats + 2).map(Some).chain([None]) {
            let _ = game.view(&s, seat);
            if let Some(seat) = seat {
                let _ = game.legal(&s, seat);
                let _ = game.ready(&s, seat);
                let _ = game.idle(&s, seat);
            }
        }
        let phase = game.phase(&s);
        if phase.kind == mine_core::PhaseKind::Act {
            // What a house seat would play, and what is played for a silent seat, is always
            // something the engine takes.
            for seat in 0..seats {
                for (what, actions) in [
                    ("house", G::house(&s, seat, &mut rng)),
                    ("withheld", G::withheld(&s, seat, &mut rng)),
                ] {
                    let mut trial = heat.clone();
                    for a in actions {
                        let (refusal, _) = trial.act(seat, &a, now);
                        prop_assert!(
                            refusal.is_none(),
                            "the {} move {:?} was refused: {:?}",
                            what,
                            a,
                            refusal
                        );
                    }
                }
            }
            for seat in 0..seats + 1 {
                for _ in 0..rng.int(4) {
                    let action = match (mood % 4, rng.int(4)) {
                        (0, _) | (1, 0..=2) | (2, 0) => {
                            listed(&game, heat.state().unwrap(), seat.min(seats - 1), &mut rng)
                        }
                        (3, 0..=1) => None,
                        _ => Some(garbage(&mut rng)),
                    };
                    if let Some(action) = action {
                        // Straight to the rules as well, past the engine's own check.
                        let _ = game.apply(heat.state().unwrap(), seat, &action, 0);
                        now += rng.int(40) as i64;
                        let _ = heat.act(seat, &action, now);
                    }
                }
            }
        }
        now = heat.next_at().unwrap_or(now).max(now) + rng.int(3) as i64;
        heat.tick(now);
    }
    prop_assert_eq!(heat.status(), HeatStatus::Over);
    prop_assert!(
        heat.fault().is_none(),
        "the game broke its contract: {:?}",
        heat.fault()
    );
    let result = heat.result().expect("a finished heat has a result").clone();
    let s = heat.state().unwrap();
    // Over the heat the scores sum to the antes less what the last round left.
    let total: i64 = result.scores.iter().sum();
    prop_assert!(total <= G::antes(s) && total >= 0);
    // The pool's division by place never pays more than the pool, and wastes at most a unit a seat.
    let pool = 8_000_000_000_000_000_007u128;
    let paid: u128 = payouts(&result.places, &heat.config().payout_bps, pool)
        .iter()
        .sum();
    prop_assert!(
        paid <= pool && paid + seats as u128 >= pool,
        "{} of {}",
        paid,
        pool
    );
    // Places cover every seat once.
    let mut seen: Vec<usize> = result.places.iter().flatten().copied().collect();
    seen.sort_unstable();
    prop_assert_eq!(seen, (0..seats).collect::<Vec<_>>());
    Ok(tie)
}

/// Replace one value somewhere in a JSON tree with something a hostile leaf could hold.
fn mutate(j: &mut Json, rng: &mut Rng) {
    mutate_at(j, rng.int(5), rng);
}

fn mutate_at(at: &mut Json, depth: u64, rng: &mut Rng) {
    if depth > 0 {
        match at {
            Json::Obj(map) if !map.is_empty() => {
                let i = rng.int(map.len() as u64) as usize;
                return mutate_at(map.values_mut().nth(i).unwrap(), depth - 1, rng);
            }
            Json::Arr(list) if !list.is_empty() => {
                let i = rng.int(list.len() as u64) as usize;
                return mutate_at(&mut list[i], depth - 1, rng);
            }
            _ => {}
        }
    }
    let new = match rng.int(12) {
        0 => Json::Int(i64::MAX),
        1 => Json::Int(i64::MIN),
        2 => Json::Int(-1),
        3 => Json::Int(rng.int(40) as i64),
        4 => Json::Null,
        5 => Json::Arr(Vec::new()),
        6 => Json::Str("d8".into()),
        7 => Json::Str("day/8".into()),
        8 => Json::Bool(true),
        9 => Json::Obj(BTreeMap::new()),
        10 => Json::Arr(vec![Json::Int(7), Json::Int(7), Json::Int(7)]),
        _ => match &*at {
            Json::Arr(list) => {
                let mut more = list.clone();
                more.extend(list.clone());
                Json::Arr(more)
            }
            Json::Int(n) => Json::Int(n.saturating_add(1)),
            other => other.clone(),
        },
    };
    *at = new;
}

/// States from a heat in play, each damaged in a few places and read back: whatever the reader
/// accepts, every rule function takes without a panic, with any draw.
fn damaged<G: Table>(seats: usize, pick: u8, seed: i32) -> Result<usize, TestCaseError> {
    let game = G::default();
    let config = HeatConfig {
        game: game.id().to_string(),
        seats,
        buy_in: "0".into(),
        payout_bps: mine_core::payout_for(&game, seats).unwrap(),
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: G::options(pick),
    };
    let mut heat = Heat::new(
        game.clone(),
        "h",
        config,
        SeedSource::Local(seed.to_string()),
    )
    .map_err(TestCaseError::fail)?;
    for i in 0..seats {
        heat.join(SeatInit {
            name: format!("s{i}"),
            bot: false,
            key: None,
            paid: None,
        })
        .map_err(|r| TestCaseError::fail(r.refused))?;
    }
    let mut rng = Rng::seeded(seed);
    let mut now = 0;
    heat.start(now).map_err(TestCaseError::fail)?;
    let mut accepted = 0;
    for _ in 0..400 {
        if heat.status() == HeatStatus::Over {
            break;
        }
        let s = heat.state().unwrap().clone();
        for seat in 0..seats {
            if let Some(a) = listed(&game, heat.state().unwrap(), seat, &mut rng) {
                heat.act(seat, &a, now);
            }
        }
        for _ in 0..6 {
            let mut json = game.state_json(&s);
            for _ in 0..1 + rng.int(3) {
                mutate(&mut json, &mut rng);
            }
            let Some(read) = G::from_json(&json) else {
                continue;
            };
            accepted += 1;
            let _ = game.phase(&read);
            let _ = game.scores(&read);
            let _ = game.done(&read);
            let _ = game.tiebreak(&read);
            for seat in (0..seats + 1).map(Some).chain([None]) {
                let _ = game.view(&read, seat);
                if let Some(seat) = seat {
                    let _ = game.legal(&read, seat);
                    let _ = game.ready(&read, seat);
                    let _ = game.idle(&read, seat);
                    let _ = G::house(&read, seat, &mut rng);
                    let _ = G::withheld(&read, seat, &mut rng);
                    let _ = game.apply(&read, seat, &garbage(&mut rng), 0);
                    if let Some(a) = listed(&game, &read, seat, &mut rng) {
                        let _ = game.apply(&read, seat, &a, 0);
                    }
                }
            }
            // A few steps on from it, as the engine would take them.
            let mut walk = read;
            for _ in 0..12 {
                if game.done(&walk) {
                    break;
                }
                walk = game.advance(&walk, &mut rng).0;
                let _ = game.view(&walk, Some(0));
                let _ = game.state_json(&walk);
            }
        }
        now = heat.next_at().unwrap_or(now).max(now);
        heat.tick(now);
    }
    Ok(accepted)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 160, .. ProptestConfig::default() })]

    #[test]
    fn roulette_conserves_points_and_never_panics(seats in 2usize..=8, pick: u8, seed: i32, mood: u8) {
        play::<Roulette>(seats, pick, seed, mood)?;
    }

    #[test]
    fn dragon_tiger_conserves_points_and_never_panics(seats in 2usize..=8, pick: u8, seed: i32, mood: u8) {
        play::<DragonTiger>(seats, pick, seed, mood)?;
    }

    #[test]
    fn craps_conserves_points_and_never_panics(seats in 2usize..=8, pick: u8, seed: i32, mood: u8) {
        play::<Craps>(seats, pick, seed, mood)?;
    }

    #[test]
    fn blackjack_conserves_points_and_never_panics(seats in 2usize..=8, pick: u8, seed: i32, mood: u8) {
        play::<Blackjack>(seats, pick, seed, mood)?;
    }

    #[test]
    fn sprint_conserves_points_and_never_panics(seats in 2usize..=6, pick: u8, seed: i32, mood: u8) {
        play::<Sprint>(seats, pick, seed, mood)?;
    }

    #[test]
    fn the_well_conserves_points_and_never_panics(seats in 2usize..=6, pick: u8, seed: i32, mood: u8) {
        play::<Well>(seats, pick, seed, mood)?;
    }

    #[test]
    fn hold_the_line_conserves_light_and_never_panics(seats in 2usize..=6, pick: u8, seed: i32, mood: u8) {
        play::<HoldTheLine>(seats, pick, seed, mood)?;
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]

    #[test]
    fn a_damaged_sprint_state_is_refused_or_played_without_a_panic(seats in 2usize..=6, pick: u8, seed: i32) {
        damaged::<Sprint>(seats, pick, seed)?;
    }

    /// A round never pays more than its pot, never a total past the floor or a burned card, and
    /// never a seat below a deeper seat that is paid nothing.
    #[test]
    fn a_sprint_round_conserves_its_pot_and_pays_nothing_past_the_floor(
        cards in proptest::collection::vec(0i64..=8, 2..=6),
        seed: i32,
        pot in 0i64..=30_000_000,
        floor in 0i64..=16,
        places in 1i64..=3,
        last: bool,
    ) {
        let mut rng = Rng::seeded(seed);
        let kicks: Vec<i64> = cards.iter().map(|_| rng.int(9) as i64).collect();
        let burned: Vec<bool> = cards.iter().map(|_| rng.int(4) == 0).collect();
        let out = sprint::settle(&cards, &kicks, pot, sprint::parts_for(places), last, floor, &burned);
        prop_assert_eq!(out.gains.iter().sum::<i64>() + out.carried + out.lost, pot);
        let rolled = if last { out.carried } else { out.lost };
        prop_assert_eq!(rolled, 0);
        for (s, &burnt) in burned.iter().enumerate() {
            prop_assert!(out.gains[s] >= 0);
            if (floor > 0 && out.totals[s] > floor) || burnt {
                prop_assert_eq!((out.gains[s], out.place[s]), (0, 0));
            }
            for t in 0..cards.len() {
                if out.place[s] > 0 && out.place[t] > 0 && out.totals[s] > out.totals[t] {
                    prop_assert!(out.gains[s] >= out.gains[t]);
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]

    #[test]
    fn a_damaged_state_is_refused_or_played_without_a_panic(seats in 2usize..=8, pick: u8, seed: i32) {
        damaged::<Roulette>(seats, pick, seed)?;
        damaged::<DragonTiger>(seats, pick, seed)?;
        damaged::<Craps>(seats, pick, seed)?;
        damaged::<Blackjack>(seats, pick, seed)?;
        damaged::<Well>(seats.min(6), pick, seed)?;
        damaged::<HoldTheLine>(seats.min(6), pick, seed)?;
    }

    #[test]
    fn options_of_any_shape_are_refused_or_taken(key in "[a-zA-Z]{0,8}", value: i64, known in 0usize..12) {
        let names = ["spins", "ante", "sparks", "finish", "add", "opening", "betMs", "rounds", "shown", "standoff", "pickMs", "rollMs"];
        for o in [
            Json::obj([(key.clone(), Json::Int(value))]),
            Json::obj([(names[known], Json::Int(value))]),
            Json::obj([(names[known], Json::Str(key.clone()))]),
            Json::Arr(vec![Json::Int(value)]),
            Json::Null,
        ] {
            for taken in [Roulette.configure(&o), DragonTiger.configure(&o), Craps.configure(&o)].into_iter().flatten() {
                // What a game takes it gives back unchanged the second time.
                let again = [Roulette.configure(&taken), DragonTiger.configure(&taken), Craps.configure(&taken)];
                prop_assert!(again.iter().any(|a| a.as_ref() == Ok(&taken)));
            }
        }
    }
}

#[test]
fn every_table_reaches_its_tie_round_in_some_heat_and_the_damaged_states_are_not_all_refused() {
    let mut ties = [0, 0, 0, 0];
    for seed in 0..400 {
        // Two seats that play the same thing often end level.
        ties[0] += play::<Roulette>(2, 4, seed, 0).unwrap() as u32;
        ties[1] += play::<DragonTiger>(2, 1, seed, 0).unwrap() as u32;
        ties[2] += play::<Craps>(2, 3, seed, 0).unwrap() as u32;
        ties[3] += play::<Well>(2, 0, seed, 3).unwrap() as u32;
    }
    assert!(ties.iter().all(|t| *t > 0), "tie rounds played: {ties:?}");
    // Sprint orders a level paid place by a draw: two seats on the same cards often end level.
    let mut drawn = 0;
    for seed in 0..200 {
        drawn += sprint_level(seed) as u32;
    }
    assert!(drawn > 0, "no Sprint heat ended level for a paid place");
    let accepted = damaged::<Sprint>(4, 0, 7).unwrap()
        + damaged::<Roulette>(5, 0, 7).unwrap()
        + damaged::<DragonTiger>(5, 0, 7).unwrap()
        + damaged::<Craps>(5, 0, 7).unwrap();
    assert!(accepted > 10, "{accepted} damaged states were read back");
    let well = damaged::<Well>(5, 0, 7).unwrap();
    assert!(well > 2, "{well} damaged Well states were read back");
}

/// A Sprint heat of three seats; whether a level paid place was ordered by the last draw, its
/// keys all different and given only to the level seats.
fn sprint_level(seed: i32) -> bool {
    let game = Sprint::default();
    let config = HeatConfig {
        game: game.id().to_string(),
        seats: 3,
        buy_in: "0".into(),
        payout_bps: mine_core::payout_for(&game, 3).unwrap(),
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        // Places pay one part each when level: no slip and no floor, so equal cards stay level.
        options: obj(&[
            ("pickMs", 1000),
            ("openMs", 10),
            ("payMs", 10),
            ("kick", 0),
            ("floorLo", 0),
            ("floorHi", 0),
        ]),
    };
    let mut heat = Heat::new(game, "h", config, SeedSource::Local(seed.to_string())).unwrap();
    for i in 0..3 {
        heat.join(SeatInit {
            name: format!("s{i}"),
            bot: false,
            key: None,
            paid: None,
        })
        .unwrap();
    }
    let mut rng = Rng::seeded(seed);
    let mut now = 0;
    heat.start(now).unwrap();
    while heat.status() != HeatStatus::Over {
        // Seats 0 and 1 play the same card every round; seat 2 a card drawn.
        let s = heat.state().unwrap().clone();
        if s.stage == sprint::Stage::Pick && s.sealed.iter().all(|&c| c == 0) {
            let hand = sprint::hand_of(&s, 2);
            let common = sprint::hand_of(&s, 0)[0];
            heat.act(0, &Action::new(&format!("c{common}")), now);
            heat.act(1, &Action::new(&format!("c{common}")), now);
            let other = hand[rng.int(hand.len() as u64) as usize];
            heat.act(2, &Action::new(&format!("c{other}")), now);
        }
        now = heat.next_at().unwrap_or(now).max(now) + 1;
        heat.tick(now);
    }
    let s = heat.state().unwrap();
    let order = Sprint::default().tiebreak(s).unwrap();
    let tied = mine_skill::kit::tied_for_paid(&s.scores, 2);
    let mut keys: Vec<i64> = tied.iter().map(|&k| order[k]).collect();
    keys.sort_unstable();
    assert_eq!(keys, (1..=tied.len() as i64).collect::<Vec<_>>());
    assert!((0..3).all(|k| tied.contains(&k) || order[k] == 0));
    !tied.is_empty()
}

#[test]
fn craps_weights_are_the_exact_chances() {
    // Every chance is a whole number over the common denominator, and win, lose and standing off
    // account for every outcome.
    for c in craps::choices() {
        let (win, lose) = craps::chance(c);
        assert!(
            win > 0 && lose > 0 && win + lose <= craps::DENOM,
            "{}",
            c.id()
        );
        let (num, den) = craps::fair(c);
        assert_eq!(num * win, den * (win + lose), "{}", c.id());
    }
    let weight = |id: &str| craps::fair(craps::choice_of(id).unwrap());
    assert_eq!(weight("pass"), (495, 244));
    assert_eq!(weight("dont"), (495, 251));
    assert_eq!(weight("y2"), (7, 1));
    assert_eq!(weight("y4"), (3, 1));
    assert_eq!(weight("y6"), (11, 5));
    assert_eq!(weight("n4"), (3, 2));
    assert_eq!(weight("n2"), (7, 6));
    // Pass and Don't Pass between them win every outcome.
    let (pass, dont) = (
        craps::chance(craps::choice_of("pass").unwrap()),
        craps::chance(craps::choice_of("dont").unwrap()),
    );
    assert_eq!(pass.0 + dont.0, craps::DENOM);
    // Two choices have one weight only when they are the same fraction, so the key the tie round
    // orders by, the weight in millionths, orders exactly as the weights do.
    let all = craps::choices();
    for a in &all {
        for b in &all {
            let (fa, fb) = (craps::fair(*a), craps::fair(*b));
            let exact = (fa.0 * fb.1).cmp(&(fb.0 * fa.1));
            assert_eq!(
                craps::millionths(*a).cmp(&craps::millionths(*b)),
                exact,
                "{} {}",
                a.id(),
                b.id()
            );
        }
    }
}

#[test]
fn craps_rolls_go_on_until_a_seven_or_the_limit() {
    // The owner, 2026-11-14: "you keep rolling until the 7 is rolled. And that's the only thing
    // that can end the sequence". A 2, 3, 11 or 12 first does not end it.
    for first in [2, 3, 11, 12, 4] {
        assert_eq!(craps::end_of(&[first]), None);
        assert_eq!(craps::end_of(&[first, 7]), Some(craps::End::Seven));
    }
    assert_eq!(craps::end_of(&[5, 4, 5]), None);
    assert_eq!(craps::end_of(&[7]), Some(craps::End::Seven));
    assert_eq!(craps::end_of(&vec![6; craps::LIMIT - 1]), None);
    assert_eq!(
        craps::end_of(&vec![6; craps::LIMIT]),
        Some(craps::End::Limit)
    );
    // Pass is decided on the way: a natural, craps, its point again, or a 7 first.
    assert_eq!(craps::pass_of(&[11]), Some(true));
    assert_eq!(craps::pass_of(&[12]), Some(false));
    assert_eq!(craps::pass_of(&[5, 4]), None);
    assert_eq!(craps::pass_of(&[5, 4, 5]), Some(true));
    assert_eq!(craps::pass_of(&[5, 3, 7]), Some(false));
    // Yes 4 against a run of 2, 3, 11 and 12: only the 4 or the 7 decides it.
    let y4 = craps::choice_of("y4").unwrap();
    assert_eq!(craps::fate_of(y4, &[2, 3, 11, 12]), None);
    assert_eq!(
        craps::fate_of(y4, &[2, 3, 11, 12, 4]),
        Some(craps::Outcome3::Win)
    );
    assert_eq!(
        craps::fate_of(y4, &[2, 3, 11, 12, 7]),
        Some(craps::Outcome3::Lose)
    );
    // At the limit, undecided stands off.
    assert_eq!(
        craps::fate_of(y4, &vec![6; craps::LIMIT]),
        Some(craps::Outcome3::Off)
    );
    assert_eq!(craps::LIMIT, 24);
}

#[test]
fn a_craps_split_is_exact_between_choices_and_never_more_than_the_pot() {
    // Pass (495/244) with two sparks beside Yes 4 (3) with none, a 4, a 4 and a 7: both win.
    // Parts over one denominator: Pass 3 x 495/244 = 1485/244, Yes 4 = 732/244.
    let picks = vec![
        Some("pass".to_string()),
        Some("y4".to_string()),
        Some("dont".to_string()),
        None,
    ];
    let out = craps::settle(
        &picks,
        &[[2, 2], [3, 1], [3, 4]],
        1_000,
        250,
        false,
        &[2, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(out.gains, [1_000 * 1485 / 2217, 1_000 * 732 / 2217, 0, 0]);
    assert_eq!(out.gains.iter().sum::<i64>() + out.carried, 1_000);
    // Every pair of choices, every backing, a pot that does not divide: the winners never take
    // more than the split, and what they leave is less than one point a winner.
    let all = craps::choices();
    for a in &all {
        for b in &all {
            for (sa, sb) in [(0, 0), (5, 0), (3, 5)] {
                for rolls in [
                    vec![[3, 4]],
                    vec![[1, 1], [3, 4]],
                    vec![[2, 2], [2, 2], [6, 1]],
                    vec![[4, 5], [1, 2], [3, 4]],
                    vec![[3, 3]; craps::LIMIT],
                    vec![[2, 2]; craps::LIMIT],
                ] {
                    let picks = vec![Some(a.id()), Some(b.id()), None];
                    let out = craps::settle(
                        &picks,
                        &rolls,
                        999_999_937,
                        333_333_312,
                        false,
                        &[sa, sb, 0],
                    )
                    .unwrap();
                    let total: i64 = out.gains.iter().sum();
                    assert_eq!(total + out.carried, out.pot, "{} {}", a.id(), b.id());
                    assert!(out.gains.iter().all(|g| *g >= 0) && out.carried >= 0);
                    let winners = out
                        .results
                        .iter()
                        .filter(|r| **r == Some(craps::Outcome3::Win))
                        .count() as i64;
                    if winners > 0 {
                        assert!(out.carried < winners, "the rounding left {}", out.carried);
                    }
                }
            }
        }
    }
}

#[test]
fn the_double_sum_is_the_machines() {
    // Dragon Tiger's `others`: the sum of each rival's average card as doubles, halved and rounded.
    use mine_skill::double::Double;
    let mut rng = Rng::seeded(11);
    for _ in 0..200_000 {
        let mut exact = Double::ZERO;
        let mut float = 0f64;
        for _ in 0..rng.int(8) {
            let len = 1 + rng.int(8);
            let total = len + rng.int(36);
            exact = exact.plus(Double::int(total).over(len));
            float += total as f64 / len as f64;
        }
        // Math.round: a half goes up.
        let want = (float / 2.0 + 0.5).floor() as i64;
        assert_eq!(exact.half_rounded(), want, "{float}");
    }
}

#[test]
fn hold_the_line_reaches_its_tie_ride_and_its_damaged_states_are_not_all_refused() {
    let mut ties = 0;
    for seed in 0..200 {
        // At one unit of light a level most splits round to nothing: seats end level.
        ties += play::<HoldTheLine>(4, 3, seed, 0).unwrap() as u32;
    }
    assert!(ties > 0, "no tie ride was played");
    // A heat is short (six rides), so fewer damaged states are near enough to whole to be read.
    let accepted: usize = (0..8)
        .map(|seed| damaged::<HoldTheLine>(5, seed as u8, seed).unwrap())
        .sum();
    assert!(accepted > 5, "{accepted} damaged states were read back");
}

/// Hold the Line's options as the configure of any shape takes them, and only those.
#[test]
fn hold_the_line_takes_its_own_options_and_refuses_the_rest() {
    let take = |o: Json| HoldTheLine.configure(&o);
    assert!(take(Json::obj([("levels", Json::Int(6))])).is_ok());
    for bad in [
        Json::obj([("hand", Json::Int(1))]),
        Json::obj([("roll", Json::Int(1))]),
        Json::obj([("levels", Json::Int(10))]),
        Json::obj([("levels", Json::Int(3))]),
        Json::obj([("out", Json::arr([0i64, 0, 0, 0, 0, 0]))]),
        Json::obj([("out", Json::arr([1i64, 1001, 1, 1, 1, 1]))]),
        Json::obj([("out", Json::arr([-1i64, 2, 1, 1, 1, 1]))]),
        Json::obj([("out", Json::from("4,3,3,2,2,2"))]),
        Json::obj([("light", Json::Int(0))]),
        Json::Null,
    ] {
        assert!(take(bad.clone()).is_err(), "{}", bad.canonical());
    }
    let taken = take(Json::obj::<&str>([])).unwrap();
    assert_eq!(take(taken.clone()), Ok(taken));
}

/// A Sprint seat that seals and stays silent takes no place from any seat. It can wait for the
/// others' reveals before choosing to stay silent, so what is played for it must not be aimed:
/// before, its biggest card was ranked, and a silent 8 under a floor of 11 took first place in
/// most rounds, pushed every revealed card down a place and took up to half the pot out of the
/// round (the table layer scores the silent seat nothing). Now it burns: the 8 is spent, out.
#[test]
fn a_silent_sprint_seat_burns_its_biggest_card_and_takes_no_place() {
    let game = Sprint::default();
    let config = HeatConfig {
        game: game.id().to_string(),
        seats: 3,
        buy_in: "0".into(),
        payout_bps: mine_core::payout_for(&game, 3).unwrap(),
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: Json::obj([("floorLo", Json::Int(11)), ("floorHi", Json::Int(11))]),
    };
    let start = game.init(&config, &mut Rng::seeded(1)).unwrap();
    let mut s = game.apply(&start, 0, &Action::new("c7"), 0).unwrap();
    s = game.apply(&s, 2, &Action::new("c3"), 0).unwrap();
    let silent = sprint::withheld(&s, 1);
    assert_eq!(silent, [Action::new(sprint::BURN)]);
    for a in &silent {
        s = game.apply(&s, 1, a, 0).unwrap();
    }
    let (open, _) = game.advance(&s, &mut Rng::seeded(0));
    for seed in 0..64 {
        let (paid, _) = game.advance(&open, &mut Rng::seeded(seed));
        let out = paid.out.expect("the round settled");
        assert_eq!(out.cards[1], 8, "the silent seat's biggest card is spent");
        assert!(out.burned[1]);
        assert_eq!((out.place[1], out.gains[1]), (0, 0), "seed {seed}: {out:?}");
        // The revealed cards keep the places they won among themselves.
        let seven_in = out.totals[0] <= 11;
        assert_eq!(out.place[0], i64::from(seven_in));
        assert_eq!(
            out.gains.iter().sum::<i64>() + out.carried + out.lost,
            out.pot
        );
    }
    // The device seals a burn as one action, and the seat sees it as its own.
    assert_eq!(
        sprint::sealed_list(&start, 1, &[Action::new("c2"), Action::new(sprint::BURN)]),
        Ok(vec![Action::new(sprint::BURN)])
    );
    let mine = game.view(&s, Some(1));
    assert_eq!(mine.get("mine"), Some(&Json::Int(sprint::BURNED)));
    assert_eq!(
        game.view(&s, Some(0)).get("sealed"),
        Some(&Json::arr([true, true, true]))
    );
}
