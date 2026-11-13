//! What the conformance vectors cannot reach: the heat's refusals around its lifecycle, a seed
//! that arrives late, and a game that breaks its contract.
use mine_core::{
    Action, ActionSpec, Cue, GameModule, Heat, HeatConfig, HeatEvent, HeatStatus, Json, PhaseKind,
    PhaseSpec, Refusal, Rng, Seat, SeatInit, SeatRange, SeedSource,
};

/// Three act phases of one round each. With `broken`, it scores one seat too few after the first.
#[derive(Clone, Copy)]
struct Counter {
    broken: bool,
}

impl GameModule for Counter {
    type State = (u32, Vec<i64>);

    fn id(&self) -> &'static str {
        "counter"
    }
    fn name(&self) -> &'static str {
        "Counter"
    }
    fn pitch(&self) -> &'static str {
        "Count."
    }
    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: 4,
            default: 2,
        }
    }
    fn configure(&self, options: &Json) -> Result<Json, String> {
        Ok(options.clone())
    }
    fn init(&self, config: &HeatConfig, _rng: &mut Rng) -> Result<Self::State, String> {
        Ok((0, vec![0; config.seats]))
    }
    fn phase(&self, s: &Self::State) -> PhaseSpec {
        PhaseSpec {
            id: "count".into(),
            kind: PhaseKind::Act,
            line: "COUNT".into(),
            ms: 1000,
            sealed: false,
            round: s.0,
            rounds: 3,
            multiplier: 1,
            part: None,
            grace_ms: None,
        }
    }
    fn legal(&self, _s: &Self::State, _seat: Seat) -> Vec<ActionSpec> {
        vec![ActionSpec {
            kind: "add".into(),
            label: "Add".into(),
            keys: "a".into(),
            group: "Play".into(),
            params: Vec::new(),
            targets: None,
            target_labels: None,
            blocked: None,
        }]
    }
    fn apply(
        &self,
        s: &Self::State,
        seat: Seat,
        _action: &Action,
        _ms_in: i64,
    ) -> Result<Self::State, Refusal> {
        let mut next = s.clone();
        next.1[seat] += 1;
        Ok(next)
    }
    fn idle(&self, _s: &Self::State, _seat: Seat) -> Vec<Action> {
        Vec::new()
    }
    fn advance(&self, s: &Self::State, rng: &mut Rng) -> (Self::State, Vec<Cue>) {
        let mut next = (s.0 + 1, s.1.clone());
        next.1[0] += rng.int(10) as i64;
        if self.broken {
            next.1.pop();
        }
        (next, Vec::new())
    }
    fn view(&self, s: &Self::State, _seat: Option<Seat>) -> Json {
        Json::arr(s.1.iter().copied())
    }
    fn scores(&self, s: &Self::State) -> Vec<i64> {
        s.1.clone()
    }
    fn done(&self, s: &Self::State) -> bool {
        s.0 >= 3
    }
    fn state_json(&self, s: &Self::State) -> Json {
        Json::arr(s.1.iter().copied())
    }
}

fn config(seats: usize) -> HeatConfig {
    HeatConfig {
        game: "counter".into(),
        seats,
        buy_in: "0".into(),
        payout_bps: vec![10_000],
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: Json::obj::<&str>([]),
    }
}

fn seat(name: &str) -> SeatInit {
    SeatInit {
        name: name.into(),
        ..SeatInit::default()
    }
}

fn heat(game: Counter, seats: usize, seeds: SeedSource) -> Heat<Counter> {
    Heat::new(game, "h", config(seats), seeds).expect("a good config")
}

#[test]
fn a_heat_refuses_what_its_stage_does_not_allow() {
    let mut h = heat(Counter { broken: false }, 3, SeedSource::Local("m".into()));
    assert_eq!(
        h.act(0, &Action::new("add"), 0).0,
        Some(Refusal::new("not started"))
    );
    assert_eq!(h.trim(None), Some(Refusal::new("counter needs 2 seats")));
    assert_eq!(h.join(seat("a")), Ok(0));
    assert_eq!(h.start(0), Err("1 of 3 seats are taken".into()));
    assert_eq!(h.join(seat("b")), Ok(1));
    assert_eq!(h.trim(None), None);
    assert_eq!(h.config().seats, 2);
    assert!(h.view(None, 0).is_none() && h.log().is_none());
    assert_eq!(h.start(0).map(|e| e.len()), Ok(1));
    assert_eq!(h.join(seat("c")), Err(Refusal::new("already started")));
    assert_eq!(h.trim(None), Some(Refusal::new("already started")));
    assert_eq!(h.start(0), Err("already started".into()));
    assert!(Heat::new(
        Counter { broken: false },
        "h",
        HeatConfig {
            payout_bps: vec![6_000, 5_000],
            ..config(2)
        },
        SeedSource::Local("m".into())
    )
    .is_err());
    assert!(Heat::new(
        Counter { broken: false },
        "h",
        HeatConfig {
            buy_in: "01".into(),
            ..config(2)
        },
        SeedSource::Local("m".into())
    )
    .is_err());
}

#[test]
fn a_heat_waits_for_a_seed_and_takes_each_only_once() {
    let mut h = heat(
        Counter { broken: false },
        2,
        SeedSource::Fixed {
            init: [1; 32],
            rounds: Vec::new(),
        },
    );
    h.join(seat("a")).unwrap();
    h.join(seat("b")).unwrap();
    h.start(0).unwrap();
    assert_eq!(h.tick(1000), vec![HeatEvent::Closed { at: 1000, round: 0 }]);
    assert_eq!(
        (h.status(), h.seed_wanted(), h.next_at()),
        (HeatStatus::Seed, Some(0), None)
    );
    assert!(
        h.tick(5000).is_empty(),
        "a heat without its seed does not move"
    );
    assert_eq!(
        h.act(0, &Action::new("add"), 1200).0,
        Some(Refusal::new("closed"))
    );
    assert!(h.set_round_seed(0, [2; 32]));
    assert!(!h.set_round_seed(0, [3; 32]), "a round's seed is set once");
    let events = h.tick(1500);
    assert!(
        matches!(
            events[..],
            [HeatEvent::Phase {
                at: 1500,
                index: 1,
                ..
            }]
        ),
        "the next phase starts when the seed came"
    );
    assert_eq!(h.next_at(), Some(2500));
}

#[test]
fn a_game_that_breaks_its_contract_ends_the_heat_as_a_fault() {
    let mut h = heat(Counter { broken: true }, 2, SeedSource::Local("m".into()));
    h.join(seat("a")).unwrap();
    h.join(seat("b")).unwrap();
    h.start(0).unwrap();
    let events = h.tick(1000);
    assert_eq!(
        events,
        vec![HeatEvent::Fault {
            at: 1000,
            why: "counter scored 1 seats of 2".into()
        }]
    );
    assert_eq!(h.status(), HeatStatus::Over);
    assert!(h.result().is_none() && h.fault().is_some());
    assert_eq!(
        h.act(0, &Action::new("add"), 1100).0,
        Some(Refusal::new("heat over"))
    );
    assert!(h.tick(9000).is_empty());
}

#[test]
fn the_same_seeds_and_actions_give_the_same_heat() {
    let play = || {
        let mut h = heat(
            Counter { broken: false },
            2,
            SeedSource::Local("same".into()),
        );
        h.join(seat("a")).unwrap();
        h.join(seat("b")).unwrap();
        h.start(0).unwrap();
        h.act(1, &Action::new("add"), 300);
        h.tick(10_000);
        h.result().cloned().expect("the heat ended")
    };
    assert_eq!(play(), play());
    assert_eq!(play().log_hash, mine_core::hash_log(&play().log));
}
