//! High Card, the TypeScript engine's reference game (platform/core/test/high-card.ts), ported as
//! a fixture: it exercises what Roulette does not, sealed phases and phases that end early once
//! every live seat is ready. It is not a product.
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, ParamKind, ParamSpec, PhaseKind,
    PhaseSpec, Refusal, Rng, Seat, SeatRange,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    rounds: i64,
    max: i64,
    pick_ms: i64,
    show_ms: i64,
    sealed: bool,
    finale: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    picks: Vec<i64>,
    dead: i64,
    winner: Option<Seat>,
    gain: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Pick,
    Show,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    o: Options,
    seats: usize,
    round: i64,
    stage: Stage,
    lucky: i64,
    picks: Vec<Option<i64>>,
    scores: Vec<i64>,
    last: Option<Round>,
}

const LUCKY_BONUS: i64 = 3;
const KEYS: [&str; 6] = ["rounds", "max", "pickMs", "showMs", "sealed", "finale"];

fn whole(o: &Json, key: &str, default: i64, min: i64, max: i64) -> Result<i64, String> {
    let v = match o.get(key).filter(|v| !v.is_null()) {
        None => Some(default),
        Some(v) => v.as_int(),
    };
    v.filter(|v| (min..=max).contains(v))
        .ok_or(format!("{key} must be a whole number from {min} to {max}"))
}

fn options(options: &Json) -> Result<Options, String> {
    let map = options.as_obj().ok_or("options is an object")?;
    if let Some(key) = map.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(format!("unknown option {key}"));
    }
    let sealed = match options.get("sealed").filter(|v| !v.is_null()) {
        None => true,
        Some(v) => v.as_bool().ok_or("sealed must be true or false")?,
    };
    let rounds = whole(options, "rounds", 6, 1, 50)?;
    Ok(Options {
        rounds,
        max: whole(options, "max", 9, 2, 99)?,
        pick_ms: whole(options, "pickMs", 5000, 100, 60000)?,
        show_ms: whole(options, "showMs", 2500, 0, 60000)?,
        sealed,
        finale: if options.get("finale").is_none() {
            rounds.min(2)
        } else {
            whole(options, "finale", 2, 0, rounds)?
        },
    })
}

fn options_json(o: &Options) -> Json {
    Json::obj([
        ("rounds", Json::Int(o.rounds)),
        ("max", Json::Int(o.max)),
        ("pickMs", Json::Int(o.pick_ms)),
        ("showMs", Json::Int(o.show_ms)),
        ("sealed", Json::Bool(o.sealed)),
        ("finale", Json::Int(o.finale)),
    ])
}

fn round_json(r: &Option<Round>) -> Json {
    r.as_ref().map_or(Json::Null, |r| {
        Json::obj([
            ("picks", Json::arr(r.picks.iter().copied())),
            ("dead", Json::Int(r.dead)),
            ("winner", Json::from(r.winner)),
            ("gain", Json::Int(r.gain)),
        ])
    })
}

fn multiplier(s: &State) -> i64 {
    if s.round >= s.o.rounds - s.o.finale {
        2
    } else {
        1
    }
}

/// `quick` adds the `ready` rule: a seat is ready once it has a pick in.
#[derive(Clone, Copy, Debug)]
pub struct HighCard {
    pub quick: bool,
}

impl GameModule for HighCard {
    type State = State;

    fn id(&self) -> &'static str {
        "high-card"
    }

    fn name(&self) -> &'static str {
        "High Card"
    }

    fn pitch(&self) -> &'static str {
        "Highest number nobody else picked wins the round."
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: 8,
            default: 6,
        }
    }

    fn configure(&self, o: &Json) -> Result<Json, String> {
        options(o).map(|o| options_json(&o))
    }

    fn init(&self, config: &HeatConfig, rng: &mut Rng) -> Result<State, String> {
        let o = options(&config.options)?;
        Ok(State {
            seats: config.seats,
            round: 0,
            stage: Stage::Pick,
            lucky: 1 + rng.int(o.max as u64) as i64,
            picks: vec![None; config.seats],
            scores: vec![0; config.seats],
            last: None,
            o,
        })
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let pick = s.stage == Stage::Pick;
        let line = if pick {
            "PICK A NUMBER"
        } else if s.last.as_ref().and_then(|l| l.winner).is_none() {
            "NOBODY WINS"
        } else {
            "HIGH CARD WINS"
        };
        PhaseSpec {
            id: if pick { "pick" } else { "show" }.into(),
            kind: if pick {
                PhaseKind::Act
            } else {
                PhaseKind::Show
            },
            line: line.into(),
            ms: if pick { s.o.pick_ms } else { s.o.show_ms },
            sealed: pick && s.o.sealed,
            round: s.round as u32,
            rounds: s.o.rounds as u32,
            multiplier: multiplier(s),
            part: None,
            grace_ms: None,
        }
    }

    fn legal(&self, s: &State, _seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Pick {
            return Vec::new();
        }
        let n = ParamSpec {
            min: Some(1),
            max: Some(s.o.max),
            ..ParamSpec::new("n", ParamKind::Amount)
        };
        vec![ActionSpec {
            kind: "pick".into(),
            label: "Pick a number".into(),
            keys: "p".into(),
            group: "Play".into(),
            params: vec![n],
            targets: None,
            target_labels: None,
            blocked: None,
        }]
    }

    fn apply(&self, s: &State, seat: Seat, action: &Action, _ms_in: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Pick || action.kind != "pick" {
            return Err(Refusal::new("not now"));
        }
        let Some(n) = action.int("n") else {
            return Err(Refusal::new("whole numbers only"));
        };
        let mut next = s.clone();
        if let Some(pick) = next.picks.get_mut(seat) {
            *pick = Some(n);
        }
        Ok(next)
    }

    fn idle(&self, _s: &State, _seat: Seat) -> Vec<Action> {
        vec![Action::new("pick").with_int("n", 1)]
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        if s.stage == Stage::Show {
            let round = s.round + 1;
            let over = round >= s.o.rounds;
            let state = State {
                round: if over { s.round } else { round },
                stage: if over { Stage::Done } else { Stage::Pick },
                picks: vec![None; s.picks.len()],
                ..s.clone()
            };
            let cues = if !over && multiplier(&state) > 1 && multiplier(s) == 1 {
                vec![Cue::new("callout", 0, 900).text("DOUBLE POINTS")]
            } else {
                Vec::new()
            };
            return (state, cues);
        }
        let picks: Vec<i64> = s.picks.iter().map(|p| p.unwrap_or(1)).collect();
        let dead = 1 + rng.int(s.o.max as u64) as i64;
        let mut winner: Option<Seat> = None;
        for (seat, &p) in picks.iter().enumerate() {
            let alone = picks.iter().filter(|&&q| q == p).count() == 1;
            if p != dead && alone && winner.is_none_or(|w| p > picks[w]) {
                winner = Some(seat);
            }
        }
        let gain = winner.map_or(0, |w| {
            (picks[w] + if picks[w] == s.lucky { LUCKY_BONUS } else { 0 }) * multiplier(s)
        });
        let mut scores = s.scores.clone();
        if let Some(w) = winner {
            scores[w] += gain;
        }
        let mut cues: Vec<Cue> = picks
            .iter()
            .enumerate()
            .map(|(seat, &p)| {
                Cue::new("reveal", seat as i64 * 120, 300)
                    .seat(seat)
                    .amount(p)
                    .target(format!("n{p}"))
            })
            .collect();
        let flip_at = picks.len() as i64 * 120 + 200;
        cues.push(
            Cue::new("draw", flip_at, 400)
                .target(format!("n{dead}"))
                .amount(dead)
                .text("DEAD"),
        );
        match winner {
            None => cues.push(Cue::new("callout", flip_at + 500, 900).text("NOBODY WINS")),
            Some(w) => {
                cues.push(Cue::new("win", flip_at + 500, 700).seat(w).amount(gain));
                cues.push(Cue::new("score", flip_at + 700, 500).seat(w).amount(gain));
            }
        }
        (
            State {
                stage: Stage::Show,
                scores,
                last: Some(Round {
                    picks,
                    dead,
                    winner,
                    gain,
                }),
                ..s.clone()
            },
            cues,
        )
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let hide = s.stage == Stage::Pick && s.o.sealed;
        Json::obj([
            ("round", Json::Int(s.round)),
            ("max", Json::Int(s.o.max)),
            ("lucky", Json::Int(s.lucky)),
            (
                "picks",
                Json::Arr(
                    s.picks
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            if hide && Some(i) != seat {
                                Json::Null
                            } else {
                                Json::from(*p)
                            }
                        })
                        .collect(),
                ),
            ),
            (
                "locked",
                Json::Arr(s.picks.iter().map(|p| Json::Bool(p.is_some())).collect()),
            ),
            ("last", round_json(&s.last)),
        ])
    }

    fn scores(&self, s: &State) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &State) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, _seats: usize) -> Option<u8> {
        self.quick.then_some(2)
    }

    fn ready(&self, s: &State, seat: Seat) -> Option<bool> {
        self.quick
            .then(|| s.picks.get(seat).is_some_and(Option::is_some))
    }

    fn state_json(&self, s: &State) -> Json {
        let stage = match s.stage {
            Stage::Pick => "pick",
            Stage::Show => "show",
            Stage::Done => "done",
        };
        Json::obj([
            ("o", options_json(&s.o)),
            ("seats", Json::from(s.seats)),
            ("round", Json::Int(s.round)),
            ("stage", Json::from(stage)),
            ("lucky", Json::Int(s.lucky)),
            (
                "picks",
                Json::Arr(s.picks.iter().map(|p| Json::from(*p)).collect()),
            ),
            ("scores", Json::arr(s.scores.iter().copied())),
            ("last", round_json(&s.last)),
        ])
    }
}
