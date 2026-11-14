//! Hold the Line (`docs/games/next/hold-the-line.md`; `app/games/hold-the-line/src`). Six seats, one
//! shaft. Each ride every seat seals how deep it will go, 1 to 6. Once the seals open, the round's
//! seed draws the level where the lamp goes out, from public odds (of 16: level 2 four times, 3 and 4
//! three times, 5 and 6 twice, the bottom twice). Each lit level's light is split evenly by the seats
//! still on; a seat steps off after its own depth and keeps what it took; seats still on when the
//! lamp goes out keep nothing. Six rides, 2, 2 and 2; the finish holds three times the light. The
//! top two totals are paid. A tie for a paid place is played off in one more ride among the tied
//! seats, for order only: no points move in it. No sparks are ever held.
//!
//! Points are whole numbers. A level's split is `floor(light / seats on)`; the odd units stay on
//! the level and are lost with the ride. In every ride, what the seats keep, what the lost rides
//! gave up and what is left on the levels add up to the ride's light ([`ride`]).
use crate::kit::{
    kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_ready, kit_round, kit_settle_tie,
    kit_tie, kit_view, part_of, rounds_of, shape_of, tied_for_paid, Keys, Kit, Part, SPARK_CAP,
};
use crate::read;
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const ID: &str = "skill-hold-the-line";
pub const PITCH: &str = "Choose how deep to ride, 1 to 6. Each level\u{2019}s light is split by the seats still on. When the lamp goes out, seats still on keep nothing.";
const PICK_LINE: &str = "HOW DEEP?";
const TIE_LINE: &str = "TIED: ONE MORE RIDE";
/// One key a depth along the home row.
const KEYS: &str = "asdfghjkl";
/// The most levels a shaft has.
pub const MAX_LEVELS: i64 = 9;

/// Deliberate faults in the rules, one at a time, which the differential test against the
/// TypeScript must catch (`chain/conformance/tests/heats.rs`,
/// `the_heats_catch_every_mutation_of_hold_the_line`). Compiled only with the `mutants` feature,
/// which only that test turns on; a validator's build has none of it.
#[cfg(feature = "mutants")]
pub mod mutants {
    use std::sync::atomic::{AtomicU8, Ordering};

    /// The fault in play: 0 for none.
    pub static ON: AtomicU8 = AtomicU8::new(0);

    /// Every fault, by number, and what it gets wrong.
    pub const ALL: &[(u8, &str)] = &[
        (1, "a level's split rounds up"),
        (2, "the dark level pays the seats on it"),
        (3, "a seat that sealed nothing rides to 2"),
        (4, "the finish doubles the light, not triples it"),
        (5, "the lamp goes out one level early"),
        (6, "the tie ride adds to the scores"),
        (
            7,
            "the odd units of a split go to the first seat on the level",
        ),
        (
            8,
            "a seat steps off one level early when counting who is on",
        ),
        (9, "three places are paid from six seats"),
        (10, "the odds are read bottom first"),
        (11, "a seat outside the tie ride rides it at 1"),
    ];

    pub fn set(n: u8) {
        ON.store(n, Ordering::SeqCst);
    }

    pub(crate) fn is(n: u8) -> bool {
        ON.load(Ordering::SeqCst) == n
    }
}

/// Whether deliberate fault `n` is in play: never, without the `mutants` feature.
#[inline]
fn mutant(n: u8) -> bool {
    #[cfg(feature = "mutants")]
    {
        mutants::is(n)
    }
    #[cfg(not(feature = "mutants"))]
    {
        let _ = n;
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Levels in the shaft, and the deepest ride.
    pub levels: i64,
    pub rounds: i64,
    /// The light every level holds at the start of a ride.
    pub light: i64,
    /// What the light is multiplied by in the finish.
    pub finish: i64,
    /// Weights for the level the lamp goes out at: level 2, 3, ... and last the bottom.
    pub out: Vec<i64>,
    pub pick_ms: i64,
    pub show_ms: i64,
}

/// Check a heat's options and fill in the defaults: the TypeScript's `configure`.
pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(
        o,
        &[
            "levels", "rounds", "light", "finish", "out", "pickMs", "showMs",
        ],
    )?;
    let levels = read::option(o, "levels", 2, MAX_LEVELS, 6)?;
    let out = match o.get("out") {
        None => vec![4, 3, 3, 2, 2, 2],
        Some(j) => read::ints(j).unwrap_or_default(),
    };
    if out.len() != levels as usize
        || out.iter().any(|w| !(0..=1000).contains(w))
        || out.iter().sum::<i64>() <= 0
    {
        return Err("out must hold one whole weight from 0 to 1000 for each level from 2 down and one for the bottom, not all 0".into());
    }
    Ok(Options {
        levels,
        rounds: read::option(o, "rounds", 1, 12, 6)?,
        light: read::option(o, "light", 1, 100_000, 60)?,
        finish: read::option(o, "finish", 1, 5, 3)?,
        out,
        pick_ms: read::option(o, "pickMs", 100, 60_000, 15_000)?,
        show_ms: read::option(o, "showMs", 0, 60_000, 11_000)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("levels", Json::Int(self.levels)),
            ("rounds", Json::Int(self.rounds)),
            ("light", Json::Int(self.light)),
            ("finish", Json::Int(self.finish)),
            ("out", read::ints_json(&self.out)),
            ("pickMs", Json::Int(self.pick_ms)),
            ("showMs", Json::Int(self.show_ms)),
        ])
    }
}

/// The level the lamp goes out at, from a draw in `[0, sum of weights)`: `weights[i]` is the
/// weight of level `i + 2`, and the last is the bottom (`levels + 1`).
pub fn out_level(weights: &[i64], draw: i64) -> i64 {
    let mut acc = 0;
    let n = weights.len();
    for i in 0..n {
        acc += weights[if mutant(10) { n - 1 - i } else { i }];
        if draw < acc {
            return i as i64 + if mutant(5) { 1 } else { 2 };
        }
    }
    n as i64 + 1
}

/// One ride, played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ride {
    /// The level the lamp went out at; `levels + 1` when it reached the bottom.
    pub out: i64,
    /// Seats on at each level (index 0 is level 1), lit or not.
    pub on: Vec<i64>,
    /// What each seat on a lit level took from it; 0 where nobody was on or the lamp was out.
    pub each: Vec<i64>,
    /// What every seat keeps from the ride. A seat still on when the lamp went out keeps 0.
    pub gains: Vec<i64>,
    /// What each seat would have kept had the lamp not gone out.
    pub held: Vec<i64>,
    /// Light left on each level: untaken light, and the odd units of a split.
    pub left: Vec<i64>,
}

impl Ride {
    fn to_json(&self) -> Json {
        Json::obj([
            ("out", Json::Int(self.out)),
            ("on", read::ints_json(&self.on)),
            ("each", read::ints_json(&self.each)),
            ("gains", read::ints_json(&self.gains)),
            ("held", read::ints_json(&self.held)),
            ("left", read::ints_json(&self.left)),
        ])
    }

    fn from_json(j: &Json) -> Option<Ride> {
        Some(Ride {
            out: read::int(j, "out")?,
            on: read::ints(j.get("on")?)?,
            each: read::ints(j.get("each")?)?,
            gains: read::ints(j.get("gains")?)?,
            held: read::ints(j.get("held")?)?,
            left: read::ints(j.get("left")?)?,
        })
    }
}

/// Play one ride: `light[k - 1]` on level `k`, `depths[seat]` from 0 (on no level) to the levels,
/// the lamp out at `out`.
pub fn ride(light: &[i64], depths: &[i64], out: i64) -> Ride {
    let mut on = Vec::with_capacity(light.len());
    let mut each = Vec::with_capacity(light.len());
    let mut left = Vec::with_capacity(light.len());
    let mut held = vec![0; depths.len()];
    for (i, &l) in light.iter().enumerate() {
        let k = i as i64 + 1;
        let on_at = |d: i64| if mutant(8) { d > k } else { d >= k };
        let riders = depths.iter().filter(|&&d| on_at(d)).count() as i64;
        on.push(riders);
        if (k >= out && !mutant(2)) || riders == 0 {
            each.push(0);
            left.push(l);
            continue;
        }
        let share = if mutant(1) {
            (l + riders - 1) / riders
        } else {
            l / riders
        };
        each.push(share);
        left.push(l - share * riders);
        let mut first = true;
        for (seat, &d) in depths.iter().enumerate() {
            if on_at(d) {
                held[seat] += share;
                if mutant(7) && first {
                    held[seat] += l - share * riders;
                    first = false;
                }
            }
        }
    }
    let gains = depths
        .iter()
        .zip(&held)
        .map(|(&d, &h)| if d < out || mutant(2) { h } else { 0 })
        .collect();
    Ride {
        out,
        on,
        each,
        gains,
        held,
        left,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pick,
    Show,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Pick => "pick",
            Stage::Show => "show",
            Stage::Done => "done",
        }
    }
}

/// The last ride that opened: every seat's depth and where the lamp went out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Last {
    pub depths: Vec<i64>,
    pub out: i64,
}

impl Last {
    fn to_json(&self) -> Json {
        Json::obj([
            ("depths", read::ints_json(&self.depths)),
            ("out", Json::Int(self.out)),
        ])
    }

    fn from_json(j: &Json) -> Option<Last> {
        Some(Last {
            depths: read::ints(j.get("depths")?)?,
            out: read::int(j, "out")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub n: usize,
    /// The ride being played, 0-based; `rounds` while the tie ride is played.
    pub round: u32,
    pub stage: Stage,
    /// The light on each level this ride.
    pub light: Vec<i64>,
    /// Every seat's depth once the ride has opened: 0 for a seat not in it.
    pub depths: Option<Vec<i64>>,
    /// The ride just played, while it shows.
    pub result: Option<Ride>,
    pub scores: Vec<i64>,
    /// Light lost over the heat so far: light nobody reached, the odd units of every split, and
    /// every ride the lamp took. With the scores and the light of a ride in play it is all the
    /// light of the rides begun ([`State::ledger`]). The tie ride's light is not counted.
    pub lost: i64,
    pub last: Option<Last>,
    pub kit: Kit,
}

impl State {
    /// The light of every ride begun so far, and the light not in a score: what was lost, and in
    /// a ride not yet played all of its light. The two differ by exactly the sum of the scores.
    pub fn ledger(&self) -> (i64, i64) {
        let shape = self.kit.shape;
        let begun: i64 = (0..=self.round.min(self.o.rounds as u32 - 1))
            .map(|r| {
                let w = if part_of(shape, r) == Part::Finish {
                    self.o.finish
                } else {
                    1
                };
                self.o.levels * self.o.light * w
            })
            .sum();
        let in_play = if self.stage == Stage::Pick && self.kit.tie.is_none() {
            self.light.iter().sum()
        } else {
            0
        };
        (begun, self.lost + in_play)
    }
}

fn tie_ride(s: &State) -> bool {
    s.kit.tie.is_some()
}

/// The light's weight for a ride: `finish` in the last third, else 1 (the tie ride too).
pub fn weight_of(o: &Options, k: &Kit, round: u32) -> i64 {
    if part_of(k.shape, round) == Part::Finish {
        if mutant(4) {
            2
        } else {
            o.finish
        }
    } else {
        1
    }
}

pub fn light_of(o: &Options, k: &Kit, round: u32) -> Vec<i64> {
    vec![o.light * weight_of(o, k, round); o.levels as usize]
}

/// The kit's next round with no sparks: none is ever held, landed or lost at this table.
fn still(k: Kit) -> Kit {
    let n = k.held.len();
    Kit {
        held: vec![0; n],
        landed: vec![0; n],
        lost: vec![0; n],
        ..k
    }
}

/// The depth an action rides to: `d1` to `d9`, or 0 for anything else.
pub fn depth_of(kind: Option<&str>) -> i64 {
    match kind.map(str::as_bytes) {
        Some([b'd', c @ b'1'..=b'9']) => i64::from(c - b'0'),
        _ => 0,
    }
}

pub fn ride_to(depth: i64) -> Action {
    Action::new(&format!("d{depth}"))
}

fn level_target(level: i64) -> String {
    format!("level:{level}")
}

/// How many places a table of `seats` pays.
pub fn paid_of(seats: usize) -> u8 {
    if seats >= 6 && mutant(9) {
        3
    } else if seats >= 4 {
        2
    } else {
        1
    }
}

/// The light a heat of these options holds in all, rides only: the most the scores can add up to.
pub fn light_in_heat(o: &Options) -> i64 {
    let shape = shape_of(o.rounds as u32);
    (0..o.rounds as u32)
        .map(|r| {
            let w = if part_of(shape, r) == Part::Finish {
                o.finish
            } else {
                1
            };
            o.levels * o.light * w
        })
        .sum()
}

fn fit(cues: Vec<Cue>, ms: i64) -> Vec<Cue> {
    cues.into_iter()
        .map(|mut c| {
            if c.at_ms >= ms {
                c.at_ms = (ms - 1).max(0);
            }
            c
        })
        .collect()
}

/// The lamp goes down, then goes out at its level or strikes the floor; then every seat that
/// kept its ride scores.
fn ride_cues(r: &Ride, levels: i64, phase_ms: i64) -> Vec<Cue> {
    let step = phase_ms / (levels + 3);
    let mut cues = Vec::new();
    for k in 1..=(r.out - 1).min(levels) {
        cues.push(
            Cue::new("draw", k * step, step.min(400))
                .target(level_target(k))
                .amount(r.each[(k - 1) as usize]),
        );
    }
    let end = r.out.min(levels + 1) * step;
    let bottom = r.out > levels;
    cues.push(
        Cue::new("result", end, 800)
            .target(if bottom {
                "bottom".to_string()
            } else {
                level_target(r.out)
            })
            .text(if bottom {
                "The bottom".to_string()
            } else {
                format!("Dark at {}", r.out)
            }),
    );
    for (seat, &g) in r.gains.iter().enumerate() {
        if g > 0 {
            cues.push(Cue::new("score", end + step, 500).seat(seat).amount(g));
        }
    }
    cues.push(Cue::new("rank", end + step + 400, 400));
    cues
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoldTheLine;

impl GameModule for HoldTheLine {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Hold the Line"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: 6,
            default: 6,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        configure(options).map(|o| o.to_json())
    }

    fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<State, String> {
        let o = configure(&config.options)?;
        let n = config.seats;
        let kit = kit_init(n, shape_of(o.rounds as u32), SPARK_CAP);
        Ok(State {
            n,
            round: 0,
            stage: Stage::Pick,
            light: light_of(&o, &kit, 0),
            depths: None,
            result: None,
            scores: vec![0; n],
            lost: 0,
            last: None,
            kit,
            o,
        })
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let ms = match s.stage {
            Stage::Pick => s.o.pick_ms,
            Stage::Show => s.o.show_ms,
            Stage::Done => 0,
        };
        let line = match (s.stage, &s.result) {
            (Stage::Pick, _) if tie_ride(s) => TIE_LINE.to_string(),
            (Stage::Pick, _) => PICK_LINE.to_string(),
            (_, None) => String::new(),
            (_, Some(r)) if r.out > s.o.levels => "THE BOTTOM".to_string(),
            (_, Some(r)) => format!("DARK AT {}", r.out),
        };
        kit_phase(
            &s.kit,
            PhaseSpec {
                id: s.stage.as_str().into(),
                kind: if s.stage == Stage::Pick {
                    PhaseKind::Act
                } else {
                    PhaseKind::Show
                },
                line,
                ms,
                sealed: s.stage == Stage::Pick,
                round: s.round,
                rounds: s.o.rounds as u32,
                multiplier: 1,
                part: None,
                grace_ms: None,
            },
        )
    }

    fn legal(&self, s: &State, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Pick || seat >= s.n || !kit_plays(&s.kit, seat) {
            return Vec::new();
        }
        (1..=s.o.levels)
            .map(|d| ActionSpec {
                kind: format!("d{d}"),
                label: format!("Ride to {d}"),
                keys: KEYS[(d - 1) as usize..d as usize].to_string(),
                group: "Depth".into(),
                params: Vec::new(),
                targets: Some(vec![level_target(d)]),
                target_labels: None,
                blocked: None,
            })
            .collect()
    }

    // A new depth replaces the old one. The same depth again changes nothing: no spark is held.
    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Pick {
            return Err(Refusal::new("not now"));
        }
        if seat >= s.n {
            return Err(Refusal::new("no such seat"));
        }
        if !kit_plays(&s.kit, seat) {
            return Err(Refusal::new("not in this ride"));
        }
        let d = depth_of(Some(&action.kind));
        if d == 0 || d > s.o.levels {
            return Err(Refusal::new("no such depth"));
        }
        Ok(State {
            kit: kit_choose(&s.kit, seat, &action.kind),
            ..s.clone()
        })
    }

    // A seat that sealed nothing steps off at level 1, which is always lit.
    fn idle(&self, s: &State, seat: Seat) -> Vec<Action> {
        if s.stage != Stage::Pick
            || seat >= s.n
            || !kit_plays(&s.kit, seat)
            || s.kit.choice[seat].is_some()
        {
            return Vec::new();
        }
        vec![ride_to(if mutant(3) { 2 } else { 1 })]
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match s.stage {
            Stage::Pick => {
                let depths: Vec<i64> = (0..s.n)
                    .map(|seat| {
                        if !kit_plays(&s.kit, seat) {
                            return i64::from(mutant(11));
                        }
                        match depth_of(s.kit.choice[seat].as_deref()) {
                            0 => 1,
                            d => d,
                        }
                    })
                    .collect();
                // The ride's one draw, after every choice is fixed.
                let total: i64 = s.o.out.iter().sum();
                let out = out_level(&s.o.out, rng.int(total as u64) as i64);
                let r = ride(&s.light, &depths, out);
                let kit = kit_open(&s.kit);
                let cues = fit(ride_cues(&r, s.o.levels, s.o.show_ms), s.o.show_ms);
                let next = if tie_ride(s) {
                    State {
                        stage: Stage::Show,
                        kit: kit_settle_tie(&kit, &r.gains),
                        scores: if mutant(6) {
                            s.scores.iter().zip(&r.gains).map(|(v, g)| v + g).collect()
                        } else {
                            s.scores.clone()
                        },
                        depths: Some(depths),
                        result: Some(r),
                        ..s.clone()
                    }
                } else {
                    let kept: i64 = r.gains.iter().sum();
                    State {
                        stage: Stage::Show,
                        scores: s.scores.iter().zip(&r.gains).map(|(v, g)| v + g).collect(),
                        lost: s.lost + s.light.iter().sum::<i64>() - kept,
                        kit,
                        depths: Some(depths),
                        result: Some(r),
                        ..s.clone()
                    }
                };
                (next, cues)
            }
            Stage::Show => {
                let (Some(depths), Some(r)) = (&s.depths, &s.result) else {
                    return (s.clone(), Vec::new());
                };
                let last = Some(Last {
                    depths: depths.clone(),
                    out: r.out,
                });
                let done = State {
                    stage: Stage::Done,
                    last: last.clone(),
                    ..s.clone()
                };
                if tie_ride(s) {
                    return (done, Vec::new());
                }
                let round = s.round + 1;
                if round >= s.o.rounds as u32 {
                    let tied = tied_for_paid(&s.scores, paid_of(s.n) as usize);
                    if tied.is_empty() {
                        return (done, Vec::new());
                    }
                    let kit = still(kit_tie(&s.kit, &tied));
                    let next_round = rounds_of(kit.shape);
                    let next = State {
                        round: next_round,
                        stage: Stage::Pick,
                        light: light_of(&s.o, &kit, next_round),
                        depths: None,
                        result: None,
                        last,
                        kit,
                        ..s.clone()
                    };
                    return (next, vec![Cue::new("callout", 0, 900).text(TIE_LINE)]);
                }
                let kit = still(kit_round(&s.kit, round));
                let next = State {
                    round,
                    stage: Stage::Pick,
                    light: light_of(&s.o, &kit, round),
                    depths: None,
                    result: None,
                    last,
                    kit,
                    ..s.clone()
                };
                (next, Vec::new())
            }
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let own = seat.filter(|&x| x < s.n);
        let open = s.stage != Stage::Pick;
        let mut kit = kit_view(&s.kit, own, None);
        // No sparks land at this table: the kit's view says so.
        if let Json::Obj(fields) = &mut kit {
            fields.insert("next".into(), Json::Int(0));
        }
        Json::obj([
            (
                "stage",
                Json::from(if s.stage == Stage::Done {
                    "over"
                } else {
                    s.stage.as_str()
                }),
            ),
            ("round", Json::from(s.round)),
            ("rounds", Json::Int(s.o.rounds)),
            ("part", Json::from(part_of(s.kit.shape, s.round).as_str())),
            ("weight", Json::Int(weight_of(&s.o, &s.kit, s.round))),
            ("levels", Json::Int(s.o.levels)),
            ("light", read::ints_json(&s.light)),
            ("out", read::ints_json(&s.o.out)),
            (
                "mine",
                Json::Int(match own {
                    Some(x) if !open => depth_of(s.kit.choice[x].as_deref()),
                    _ => 0,
                }),
            ),
            (
                "sealed",
                Json::arr(s.kit.choice.iter().map(Option::is_some)),
            ),
            (
                "depths",
                match (&s.depths, open) {
                    (Some(d), true) => read::ints_json(d),
                    _ => Json::Null,
                },
            ),
            (
                "result",
                match (&s.result, open) {
                    (Some(r), true) => r.to_json(),
                    _ => Json::Null,
                },
            ),
            ("last", s.last.as_ref().map_or(Json::Null, Last::to_json)),
            (
                "tie",
                s.kit
                    .tie
                    .as_ref()
                    .map_or(Json::Null, |t| read::seats_json(t)),
            ),
            ("kit", kit),
        ])
    }

    fn scores(&self, s: &State) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &State) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, seats: usize) -> Option<u8> {
        Some(paid_of(seats))
    }

    fn ready(&self, s: &State, seat: Seat) -> Option<bool> {
        Some(s.stage != Stage::Pick || seat >= s.n || kit_ready(&s.kit, seat))
    }

    fn tiebreak(&self, s: &State) -> Option<Vec<i64>> {
        Some(s.kit.order.clone())
    }

    fn state_json(&self, s: &State) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("n", Json::from(s.n)),
            ("round", Json::from(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            ("light", read::ints_json(&s.light)),
            (
                "depths",
                s.depths.as_ref().map_or(Json::Null, |d| read::ints_json(d)),
            ),
            (
                "result",
                s.result.as_ref().map_or(Json::Null, Ride::to_json),
            ),
            ("scores", read::ints_json(&s.scores)),
            ("lost", Json::Int(s.lost)),
            ("last", s.last.as_ref().map_or(Json::Null, Last::to_json)),
            ("kit", s.kit.to_json(Keys::Whole)),
        ])
    }
}

/// `state_json` read back. None if the JSON is not a state this game writes, or holds amounts no
/// heat of these options could reach.
pub fn state_from_json(j: &Json) -> Option<State> {
    let o = configure(j.get("o")?).ok()?;
    let n = read::index(j, "n")?;
    if !(2..=6).contains(&n) {
        return None;
    }
    let s = State {
        n,
        round: u32::try_from(read::int(j, "round")?).ok()?,
        stage: match j.get("stage")?.as_str()? {
            "pick" => Stage::Pick,
            "show" => Stage::Show,
            "done" => Stage::Done,
            _ => return None,
        },
        light: read::ints(j.get("light")?)?,
        depths: read::nullable(j.get("depths")?, read::ints)?,
        result: read::nullable(j.get("result")?, Ride::from_json)?,
        scores: read::ints(j.get("scores")?)?,
        lost: read::int(j, "lost")?,
        last: read::nullable(j.get("last")?, Last::from_json)?,
        kit: Kit::from_json(j.get("kit")?, n, Keys::Whole)?,
        o,
    };
    let levels = s.o.levels as usize;
    let most = light_in_heat(&s.o);
    let level_light = s.o.light * s.o.finish;
    let depth_ok = |d: &i64| (0..=s.o.levels).contains(d);
    let out_ok = |out: i64| (2..=s.o.levels + 1).contains(&out);
    let ride_ok = |r: &Ride| {
        out_ok(r.out)
            && r.on.len() == levels
            && r.each.len() == levels
            && r.left.len() == levels
            && r.gains.len() == n
            && r.held.len() == n
            && r.on.iter().all(|c| (0..=n as i64).contains(c))
            && r.each.iter().all(|v| (0..=level_light).contains(v))
            && r.left.iter().all(|v| (0..=level_light).contains(v))
            && r.held
                .iter()
                .all(|v| (0..=levels as i64 * level_light).contains(v))
            && r.gains.iter().zip(&r.held).all(|(g, h)| *g == 0 || g == h)
    };
    let sized = s.scores.len() == n
        && s.light.len() == levels
        && s.depths
            .as_ref()
            .is_none_or(|d| d.len() == n && d.iter().all(depth_ok))
        && s.last
            .as_ref()
            .is_none_or(|l| l.depths.len() == n && l.depths.iter().all(depth_ok) && out_ok(l.out));
    let bounded = s.light.iter().all(|l| (1..=level_light).contains(l))
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && (0..=most).contains(&s.lost)
        && s.result.as_ref().is_none_or(ride_ok)
        && s.kit.shape == shape_of(s.o.rounds as u32)
        && s.kit.cap == SPARK_CAP
        && s.kit.held.iter().chain(&s.kit.backed).all(|&h| h == 0)
        && s.round <= rounds_of(s.kit.shape);
    (sized && bounded && HoldTheLine.state_json(&s) == *j).then_some(s)
}
