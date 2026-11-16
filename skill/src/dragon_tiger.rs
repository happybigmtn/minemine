//! Dragon Tiger on two sides (GDD section 7; `app/games/dragon-tiger/src`). Every seat holds the
//! same eight cards, 1 to 8, in the open, and plays each once. Every round every seat puts the
//! same ante in the pot and plays one card on Dragon or Tiger, sealed. Once the seals open a card
//! is turned for each side: the higher side wins, and its seats split the pot by the cards they
//! played, a spark counting the card again. Eight rounds, 3, 3 and 2; the finish doubles the pot.
//! A tie for a paid place is played off in one more round.
use crate::double::Double;
use crate::kit::{
    can_take, kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_ready, kit_round,
    kit_settle_tie, kit_tie, kit_undo, kit_view, pot_weight, rounds_of, shape_of, tied_for_paid,
    undo_specs, Keys, Kit,
};
use crate::read;
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const ID: &str = "skill-dragon-tiger";
pub const PITCH: &str = "Everyone holds 1 to 8. Play one card on Dragon or Tiger. A card is turned for each: the higher side wins, and its seats split the pot by the cards they played.";
/// Cards in a hand, and rounds in a heat.
pub const HAND: u32 = 8;
/// The turned cards are one suit, ace to king: 1 to 13.
pub const TURN_RANKS: u64 = 13;
const TIE_LINE: &str = "TIED: ONE MORE CARD";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Dragon,
    Tiger,
}

impl Side {
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Dragon => "dragon",
            Side::Tiger => "tiger",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Side::Dragon => "Dragon",
            Side::Tiger => "Tiger",
        }
    }

    fn parse(s: &str) -> Option<Side> {
        match s {
            "dragon" => Some(Side::Dragon),
            "tiger" => Some(Side::Tiger),
            _ => None,
        }
    }

    fn target(self) -> String {
        format!("side:{}", self.as_str())
    }
}

/// The key and action type of a play: `d8` is the 8 on Dragon.
pub fn play_key(card: i64, side: Side) -> String {
    format!("{}{card}", if side == Side::Dragon { 'd' } else { 't' })
}

/// A play read from its key: a `d` or a `t` and one digit from 1 to 9.
pub fn play_of(key: Option<&str>) -> Option<(i64, Side)> {
    let key = key?.as_bytes();
    if key.len() != 2 || !(b'1'..=b'9').contains(&key[1]) {
        return None;
    }
    let side = match key[0] {
        b'd' => Side::Dragon,
        b't' => Side::Tiger,
        _ => return None,
    };
    Some((i64::from(key[1] - b'0'), side))
}

/// A play's parts: its card, and for each spark the card again (or, with `by_card` off, one more).
pub fn parts_of(card: i64, sparks: i64, by_card: bool) -> i64 {
    if by_card {
        card * (1 + sparks)
    } else {
        card + sparks
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub ante: i64,
    /// The most sparks a seat holds.
    pub sparks: i64,
    /// 1: a spark counts the card again; 0: a spark is one more part.
    pub spark_card: i64,
    pub pick_ms: i64,
    pub open_ms: i64,
    pub turn_ms: i64,
    pub pay_ms: i64,
}

/// Check a heat's options and fill in the defaults. Narrower than the TypeScript in one way:
/// Dragon's card is never turned before the choice (`shown: 0`), the table's rule.
pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(
        o,
        &[
            "ante",
            "sparks",
            "shown",
            "sparkCard",
            "pickMs",
            "openMs",
            "turnMs",
            "payMs",
        ],
    )?;
    read::option(o, "shown", 0, 0, 0)?;
    Ok(Options {
        ante: read::option(o, "ante", 2, 100_000, 100)?,
        sparks: read::option(o, "sparks", 0, 5, 3)?,
        spark_card: read::option(o, "sparkCard", 0, 1, 1)?,
        pick_ms: read::option(o, "pickMs", 100, 60_000, 13_000)?,
        open_ms: read::option(o, "openMs", 0, 60_000, 1200)?,
        turn_ms: read::option(o, "turnMs", 0, 60_000, 4000)?,
        pay_ms: read::option(o, "payMs", 0, 60_000, 3800)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("ante", Json::Int(self.ante)),
            ("sparks", Json::Int(self.sparks)),
            ("shown", Json::Int(0)),
            ("sparkCard", Json::Int(self.spark_card)),
            ("pickMs", Json::Int(self.pick_ms)),
            ("openMs", Json::Int(self.open_ms)),
            ("turnMs", Json::Int(self.turn_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

/// What a seat played, opened: its card, side, the sparks it backed them with and its parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Play {
    pub card: i64,
    pub side: Side,
    pub sparks: i64,
    pub parts: i64,
}

impl Play {
    fn to_json(self) -> Json {
        Json::obj([
            ("card", Json::Int(self.card)),
            ("side", Json::from(self.side.as_str())),
            ("sparks", Json::Int(self.sparks)),
            ("parts", Json::Int(self.parts)),
        ])
    }

    fn from_json(j: &Json) -> Option<Play> {
        Some(Play {
            card: read::int(j, "card")?,
            side: Side::parse(j.get("side")?.as_str()?)?,
            sparks: read::int(j, "sparks")?,
            parts: read::int(j, "parts")?,
        })
    }
}

fn plays_json(plays: &[Option<Play>]) -> Json {
    Json::Arr(
        plays
            .iter()
            .map(|p| p.map_or(Json::Null, Play::to_json))
            .collect(),
    )
}

fn plays_from(j: &Json) -> Option<Vec<Option<Play>>> {
    read::lists(j, |p| read::nullable(p, Play::from_json))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub plays: Vec<Option<Play>>,
    pub dragon: i64,
    pub tiger: i64,
    pub winner: Side,
    /// The parts the pot is split into: the winning side's. 0 when nobody was on it.
    pub parts: i64,
    pub gains: Vec<i64>,
    pub pot: i64,
    pub carried: i64,
    pub lost: i64,
}

impl Outcome {
    fn to_json(&self) -> Json {
        Json::obj([
            ("plays", plays_json(&self.plays)),
            (
                "turned",
                Json::obj([
                    ("dragon", Json::Int(self.dragon)),
                    ("tiger", Json::Int(self.tiger)),
                ]),
            ),
            ("winner", Json::from(self.winner.as_str())),
            ("parts", Json::Int(self.parts)),
            ("gains", read::ints_json(&self.gains)),
            ("pot", Json::Int(self.pot)),
            ("carried", Json::Int(self.carried)),
            ("lost", Json::Int(self.lost)),
        ])
    }

    fn from_json(j: &Json) -> Option<Outcome> {
        let turned = j.get("turned")?;
        Some(Outcome {
            plays: plays_from(j.get("plays")?)?,
            dragon: read::int(turned, "dragon")?,
            tiger: read::int(turned, "tiger")?,
            winner: Side::parse(j.get("winner")?.as_str()?)?,
            parts: read::int(j, "parts")?,
            gains: read::ints(j.get("gains")?)?,
            pot: read::int(j, "pot")?,
            carried: read::int(j, "carried")?,
            lost: read::int(j, "lost")?,
        })
    }
}

/// The two cards turned after the seats seal: two different cards of one suit, so one side is
/// always higher.
pub fn turn(rng: &mut Rng) -> (i64, i64) {
    let dragon = 1 + rng.int(TURN_RANKS) as i64;
    let mut tiger = 1 + rng.int(TURN_RANKS - 1) as i64;
    if tiger >= dragon {
        tiger += 1;
    }
    (dragon, tiger)
}

/// Settle a round. The higher turned card's side wins. Its seats split the pot by part,
/// `floor(pot × parts / all parts)` each. What rounding leaves stays in the pot; so does a pot
/// whose side nobody played. After the last round what would stay is lost.
pub fn settle(plays: &[Option<Play>], turned: (i64, i64), pot: i64, last: bool) -> Outcome {
    let winner = if turned.0 > turned.1 {
        Side::Dragon
    } else {
        Side::Tiger
    };
    let on = |p: &Option<Play>| p.filter(|p| p.side == winner);
    let parts: i64 = plays.iter().filter_map(on).map(|p| p.parts).sum();
    let gains: Vec<i64> = plays
        .iter()
        .map(|p| match on(p) {
            // At most the pot, so it fits.
            Some(p) if parts > 0 => {
                (i128::from(pot) * i128::from(p.parts) / i128::from(parts)) as i64
            }
            _ => 0,
        })
        .collect();
    let rest = pot - gains.iter().sum::<i64>();
    Outcome {
        plays: plays.to_vec(),
        dragon: turned.0,
        tiger: turned.1,
        winner,
        parts,
        gains,
        pot,
        carried: if last { 0 } else { rest },
        lost: if last { rest } else { 0 },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pick,
    Open,
    Turn,
    Pay,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Pick => "pick",
            Stage::Open => "open",
            Stage::Turn => "turn",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub n: usize,
    pub round: u32,
    pub stage: Stage,
    /// The cards each seat has played, in round order (the tie round's card is not kept).
    pub played: Vec<Vec<i64>>,
    pub scores: Vec<i64>,
    pub pot: i64,
    /// Every seat's play, from the open on.
    pub opened: Option<Vec<Option<Play>>>,
    /// The round's outcome, from the turn on.
    pub out: Option<Outcome>,
    pub kit: Kit,
}

fn tie_round(s: &State) -> bool {
    s.kit.tie.is_some()
}

/// What every seat puts in this round: the ante, doubled in the finish; nothing in the tie round.
pub fn stake(s: &State) -> i64 {
    if tie_round(s) {
        0
    } else {
        s.o.ante * pot_weight(s.kit.shape, s.round)
    }
}

/// A seat's cards left, low to high. In the tie round the tied seats hold 1 to 8 afresh.
pub fn hand_of(s: &State, seat: Seat) -> Vec<i64> {
    match &s.kit.tie {
        Some(tie) if tie.contains(&seat) => (1..=i64::from(HAND)).collect(),
        Some(_) => Vec::new(),
        None => (1..=i64::from(HAND))
            .filter(|r| !s.played[seat].contains(r))
            .collect(),
    }
}

/// How many places a table of `seats` pays.
pub fn paid_of(seats: usize) -> u8 {
    if seats >= 6 {
        3
    } else if seats >= 4 {
        2
    } else {
        1
    }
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

#[allow(clippy::float_arithmetic)]
fn open_cues(opened: &[Option<Play>], phase_ms: i64) -> Vec<Cue> {
    // `Math.min(130, Math.floor(phaseMs * 0.8 / n))` in the TypeScript.
    let n = (opened.len() as f64).max(1.0);
    let step = ((phase_ms as f64 * 0.8) / n).floor().min(130.0) as i64;
    opened
        .iter()
        .enumerate()
        .filter_map(|(seat, p)| {
            let p = (*p)?;
            let mut cue = Cue::new("reach", seat as i64 * step, 340)
                .seat(seat)
                .target(p.side.target());
            if p.sparks > 0 {
                cue = cue.amount(p.sparks);
            }
            Some(cue)
        })
        .collect()
}

/// Levels in a shaft of the reveal's picture: ace at the top, king at the bottom.
const LEVELS: f64 = 13.0;
/// A step's drop in the reveal's picture.
const DROP_MS: f64 = 90.0;

/// `Math.round` for the non-negative times here: a half rounds up.
#[allow(clippy::float_arithmetic)]
fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// The reveal's schedule (`app/games/dragon-tiger/src/reveal.ts`, `plan`), in the TypeScript's
/// floating-point steps: when the lamps are let down, when the lower card's lamp stops, and the
/// strike. Display only: the cards were turned when the turn phase began.
struct TurnPlan {
    hold: f64,
    low: i64,
    loser: Side,
    winner: Side,
    stop: f64,
    strike: f64,
}

#[allow(clippy::float_arithmetic)]
fn plan(dragon: i64, tiger: i64, turn_ms: i64) -> TurnPlan {
    let winner = if dragon > tiger {
        Side::Dragon
    } else {
        Side::Tiger
    };
    let loser = if winner == Side::Dragon {
        Side::Tiger
    } else {
        Side::Dragon
    };
    let low = dragon.min(tiger).min(LEVELS as i64 - 1).max(1);
    let t = turn_ms as f64;
    let full = turn_ms >= 3900;
    let hold = if full { 400.0 } else { (t * 0.09).min(250.0) };
    let fall_ms = if full { 400.0 } else { (t * 0.11).min(300.0) };
    let even = ((t - 300.0 - hold - fall_ms) / LEVELS).clamp(0.0, 150.0);
    let step_of = |i: i64| {
        if full {
            240.0 - 7.0 * (i - 1) as f64
        } else {
            even
        }
    };
    let mut at = hold;
    for i in 1..=low + 1 {
        at += step_of(i);
    }
    let drop = DROP_MS.min(step_of(low + 1));
    TurnPlan {
        hold,
        low,
        loser,
        winner,
        stop: at - drop,
        strike: at + fall_ms,
    }
}

#[allow(clippy::float_arithmetic)]
fn turn_cues(out: &Outcome, phase_ms: i64) -> Vec<Cue> {
    let p = plan(out.dragon, out.tiger, phase_ms);
    let turned = |side: Side| {
        if side == Side::Dragon {
            out.dragon
        } else {
            out.tiger
        }
    };
    vec![
        Cue::new("lower", js_round(p.hold), js_round(p.strike - p.hold)).amount(p.low),
        Cue::new("turn", js_round(p.stop), 420)
            .target(p.loser.target())
            .amount(turned(p.loser)),
        Cue::new("turn", js_round(p.strike), 420)
            .target(p.winner.target())
            .amount(turned(p.winner)),
        Cue::new("result", js_round(p.strike), 400)
            .target(out.winner.target())
            .text(format!("{} wins", out.winner.name())),
    ]
}

/// The pay beat follows the pour: the first 1.8 s (at the default 3.8 s pay), then each winner's
/// light rises on the gauge. At a shorter pay it is shorter.
#[allow(clippy::float_arithmetic)]
fn pay_cues(out: &Outcome, phase_ms: i64) -> Vec<Cue> {
    let k = (phase_ms as f64 / 3800.0).min(1.0);
    let land = js_round(1800.0 * k);
    let mut cues = Vec::new();
    if out.parts == 0 {
        cues.push(
            Cue::new("carry", 0, 700)
                .target("pot")
                .amount(out.carried + out.lost),
        );
    }
    for (seat, &g) in out.gains.iter().enumerate() {
        if let (true, Some(p)) = (g > 0, out.plays[seat]) {
            cues.push(
                Cue::new("win", land + seat as i64 * 30, 600)
                    .seat(seat)
                    .amount(g)
                    .target(out.winner.target())
                    .text(format!("{} of {} parts", p.parts, out.parts)),
            );
        }
    }
    for (seat, &g) in out.gains.iter().enumerate() {
        if g > 0 {
            cues.push(
                Cue::new("score", land + 50, js_round(900.0 * k))
                    .seat(seat)
                    .amount(g),
            );
        }
    }
    cues.push(Cue::new("rank", js_round(2700.0 * k), 400));
    cues
}

fn ante_cues(n: usize, amount: i64, landed: &[i64]) -> Vec<Cue> {
    let mut cues = Vec::new();
    if amount > 0 {
        for seat in 0..n {
            cues.push(
                Cue::new("ante", seat as i64 * 40, 320)
                    .seat(seat)
                    .target("pot")
                    .amount(amount),
            );
        }
    }
    for (seat, &k) in landed.iter().enumerate() {
        if k > 0 {
            cues.push(Cue::new("spark", 120, 600).seat(seat).amount(k));
        }
    }
    cues
}

/// The parts the other seats are expected to put on one side, in whole parts: each other seat
/// that plays this round, playing the average of its cards left, half of it. A display value; the
/// TypeScript sums the averages as doubles, and `Double` gives the same sum.
pub fn others_on(s: &State, seat: Option<Seat>) -> i64 {
    let mut sum = Double::ZERO;
    for k in 0..s.n {
        if Some(k) == seat || !kit_plays(&s.kit, k) {
            continue;
        }
        let left = hand_of(s, k);
        if !left.is_empty() {
            let total: i64 = left.iter().sum();
            sum = sum.plus(Double::int(total as u64).over(left.len() as u64));
        }
    }
    sum.half_rounded()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragonTiger;

impl GameModule for DragonTiger {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Dragon Tiger"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: 8,
            default: 8,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        configure(options).map(|o| o.to_json())
    }

    fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<State, String> {
        let o = configure(&config.options)?;
        let n = config.seats;
        let kit = kit_init(n, shape_of(HAND), o.sparks);
        Ok(State {
            n,
            round: 0,
            stage: Stage::Pick,
            played: vec![Vec::new(); n],
            scores: vec![0; n],
            pot: n as i64 * o.ante * pot_weight(kit.shape, 0),
            opened: None,
            out: None,
            kit,
            o,
        })
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let ms = match s.stage {
            Stage::Pick => s.o.pick_ms,
            Stage::Open => s.o.open_ms,
            Stage::Turn => s.o.turn_ms,
            Stage::Pay => s.o.pay_ms,
            Stage::Done => 0,
        };
        let line = match s.stage {
            Stage::Pay | Stage::Done => s.out.as_ref().map_or_else(String::new, |r| {
                format!("{} WINS", r.winner.name().to_uppercase())
            }),
            Stage::Pick if tie_round(s) => TIE_LINE.to_string(),
            Stage::Pick => "CHOOSE".to_string(),
            Stage::Open | Stage::Turn => "SEALED".to_string(),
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
                rounds: HAND,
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
        let hand = hand_of(s, seat);
        let mut specs = Vec::new();
        for (side, keys) in [(Side::Dragon, "qwertyui"), (Side::Tiger, "asdfghjk")] {
            for &card in &hand {
                specs.push(ActionSpec {
                    kind: play_key(card, side),
                    label: format!("Play {card} on {}", side.name()),
                    keys: keys[card as usize - 1..card as usize].to_string(),
                    group: side.name().into(),
                    params: Vec::new(),
                    targets: Some(vec![format!("card{card}"), side.target()]),
                    target_labels: None,
                    blocked: None,
                });
            }
        }
        specs.extend(undo_specs(&s.kit, seat));
        specs
    }

    // A new card or side replaces the play; the same play again backs it with a spark.
    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Pick {
            return Err(Refusal::new("not now"));
        }
        if seat >= s.n {
            return Err(Refusal::new("no such seat"));
        }
        if !kit_plays(&s.kit, seat) {
            return Err(Refusal::new("not in this round"));
        }
        if action.kind == "undo" {
            return Ok(State {
                kit: kit_undo(&s.kit, seat)?,
                ..s.clone()
            });
        }
        let Some((card, _)) = play_of(Some(&action.kind)) else {
            return Err(Refusal::new("no such card"));
        };
        if !hand_of(s, seat).contains(&card) {
            return Err(Refusal::new("played already"));
        }
        Ok(State {
            kit: kit_choose(&s.kit, seat, &action.kind),
            ..s.clone()
        })
    }

    // A seat that played nothing plays its lowest card on Dragon: every card is played once.
    fn idle(&self, s: &State, seat: Seat) -> Vec<Action> {
        if s.stage != Stage::Pick
            || seat >= s.n
            || !kit_plays(&s.kit, seat)
            || s.kit.choice[seat].is_some()
        {
            return Vec::new();
        }
        hand_of(s, seat)
            .first()
            .map(|&card| vec![Action::new(&play_key(card, Side::Dragon))])
            .unwrap_or_default()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match s.stage {
            Stage::Pick => {
                let opened: Vec<Option<Play>> = (0..s.n)
                    .map(|seat| {
                        if !kit_plays(&s.kit, seat) {
                            return None;
                        }
                        let (card, side) = play_of(s.kit.choice[seat].as_deref())
                            .or_else(|| Some((*hand_of(s, seat).first()?, Side::Dragon)))?;
                        let sparks = s.kit.backed[seat];
                        Some(Play {
                            card,
                            side,
                            sparks,
                            parts: parts_of(card, sparks, s.o.spark_card == 1),
                        })
                    })
                    .collect();
                let cues = fit(open_cues(&opened, s.o.open_ms), s.o.open_ms);
                let next = State {
                    stage: Stage::Open,
                    opened: Some(opened),
                    kit: kit_open(&s.kit),
                    ..s.clone()
                };
                (next, cues)
            }
            Stage::Open => {
                // The turned cards are drawn now, after every seat has sealed.
                let plays = s.opened.clone().unwrap_or_default();
                let pot = if tie_round(s) { 0 } else { s.pot };
                let out = settle(&plays, turn(rng), pot, s.round == HAND - 1);
                let cues = fit(turn_cues(&out, s.o.turn_ms), s.o.turn_ms);
                let next = State {
                    stage: Stage::Turn,
                    out: Some(out),
                    ..s.clone()
                };
                (next, cues)
            }
            Stage::Turn => {
                let Some(out) = &s.out else {
                    return (s.clone(), Vec::new());
                };
                if let Some(tied) = &s.kit.tie {
                    let keys: Vec<i64> = out
                        .plays
                        .iter()
                        .enumerate()
                        .map(|(seat, p)| match p {
                            Some(p) if tied.contains(&seat) && p.side == out.winner => p.parts,
                            _ => 0,
                        })
                        .collect();
                    let next = State {
                        stage: Stage::Pay,
                        kit: kit_settle_tie(&s.kit, &keys),
                        ..s.clone()
                    };
                    return (next, vec![Cue::new("rank", 60, 400)]);
                }
                let next = State {
                    stage: Stage::Pay,
                    scores: s
                        .scores
                        .iter()
                        .zip(&out.gains)
                        .map(|(v, g)| v + g)
                        .collect(),
                    ..s.clone()
                };
                (next, fit(pay_cues(out, s.o.pay_ms), s.o.pay_ms))
            }
            Stage::Pay => {
                let done = |played: Vec<Vec<i64>>| State {
                    stage: Stage::Done,
                    played,
                    ..s.clone()
                };
                if tie_round(s) {
                    return (done(s.played.clone()), Vec::new());
                }
                let Some(out) = &s.out else {
                    return (s.clone(), Vec::new());
                };
                let played: Vec<Vec<i64>> = s
                    .played
                    .iter()
                    .enumerate()
                    .map(|(seat, p)| {
                        let mut p = p.clone();
                        if let Some(Some(play)) = out.plays.get(seat) {
                            p.push(play.card);
                        }
                        p
                    })
                    .collect();
                let round = s.round + 1;
                if round >= HAND {
                    let tied = tied_for_paid(&s.scores, paid_of(s.n) as usize);
                    if tied.is_empty() {
                        return (done(played), Vec::new());
                    }
                    let kit = kit_tie(&s.kit, &tied);
                    let next = State {
                        round: rounds_of(kit.shape),
                        stage: Stage::Pick,
                        played,
                        pot: 0,
                        opened: None,
                        out: None,
                        kit,
                        ..s.clone()
                    };
                    return (next, vec![Cue::new("callout", 0, 900).text(TIE_LINE)]);
                }
                let kit = kit_round(&s.kit, round);
                let mut next = State {
                    round,
                    stage: Stage::Pick,
                    played,
                    opened: None,
                    out: None,
                    pot: 0,
                    kit,
                    ..s.clone()
                };
                next.pot = out.carried + s.n as i64 * stake(&next);
                let cues = fit(ante_cues(s.n, stake(&next), &next.kit.landed), s.o.pick_ms);
                (next, cues)
            }
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let own = seat.filter(|&x| x < s.n);
        let turned = matches!(s.stage, Stage::Turn | Stage::Pay | Stage::Done);
        let left: Vec<Vec<i64>> = (0..s.n).map(|k| hand_of(s, k)).collect();
        let card_key = |r: &i64| format!("c{r}");
        let can = can_take(
            &left
                .iter()
                .map(|l| l.iter().map(card_key).collect())
                .collect::<Vec<Vec<String>>>(),
        );
        let spent: Vec<String> = own.map_or_else(Vec::new, |x| {
            (1..=i64::from(HAND))
                .filter(|r| !left[x].contains(r))
                .map(|r| card_key(&r))
                .collect()
        });
        let mine = own
            .filter(|_| s.stage == Stage::Pick)
            .and_then(|x| play_of(s.kit.choice[x].as_deref()));
        let mut sides = [0i64; 2];
        for c in &s.kit.last {
            match play_of(c.as_deref()) {
                Some((_, Side::Dragon)) => sides[0] += 1,
                Some((_, Side::Tiger)) => sides[1] += 1,
                None => {}
            }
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
            ("rounds", Json::from(HAND)),
            ("weight", Json::Int(pot_weight(s.kit.shape, s.round))),
            ("ante", Json::Int(stake(s))),
            ("pot", Json::Int(s.pot)),
            (
                "rolled",
                Json::Int(if tie_round(s) {
                    0
                } else {
                    (s.pot - s.n as i64 * stake(s)).max(0)
                }),
            ),
            ("ranks", Json::arr(1..=i64::from(HAND))),
            (
                "left",
                Json::Arr(left.iter().map(|l| read::ints_json(l)).collect()),
            ),
            (
                "hand",
                own.map_or_else(|| Json::Arr(Vec::new()), |x| read::ints_json(&left[x])),
            ),
            (
                "mine",
                mine.map_or(Json::Null, |(card, side)| {
                    Json::obj([
                        ("card", Json::Int(card)),
                        ("side", Json::from(side.as_str())),
                    ])
                }),
            ),
            (
                "sealed",
                Json::arr(s.kit.choice.iter().map(Option::is_some)),
            ),
            (
                "plays",
                match (&s.opened, s.stage) {
                    (Some(plays), stage) if stage != Stage::Pick => plays_json(plays),
                    _ => Json::Null,
                },
            ),
            (
                "result",
                match (&s.out, turned) {
                    (Some(out), true) => out.to_json(),
                    _ => Json::Null,
                },
            ),
            (
                "sides",
                Json::obj([
                    ("dragon", Json::Int(sides[0])),
                    ("tiger", Json::Int(sides[1])),
                ]),
            ),
            ("others", Json::Int(others_on(s, own))),
            (
                "tie",
                s.kit
                    .tie
                    .as_ref()
                    .map_or(Json::Null, |t| read::seats_json(t)),
            ),
            ("dragon", Json::Null),
            ("byCard", Json::Bool(s.o.spark_card == 1)),
            ("kit", kit_view(&s.kit, own, Some((can, spent)))),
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
            (
                "played",
                Json::Arr(s.played.iter().map(|p| read::ints_json(p)).collect()),
            ),
            ("scores", read::ints_json(&s.scores)),
            ("pot", Json::Int(s.pot)),
            (
                "opened",
                s.opened.as_ref().map_or(Json::Null, |p| plays_json(p)),
            ),
            ("out", s.out.as_ref().map_or(Json::Null, Outcome::to_json)),
            ("dragon", Json::Null),
            ("kit", s.kit.to_json(Keys::Whole)),
        ])
    }
}

/// The sum of every seat's ante over the heat: the most the scores can add up to.
pub fn antes(o: &Options, seats: usize) -> i64 {
    let shape = shape_of(HAND);
    (0..HAND)
        .map(|r| o.ante * pot_weight(shape, r) * seats as i64)
        .sum()
}

/// `state_json` read back. None if the JSON is not a state this game writes, or holds amounts no
/// heat of these options could reach.
pub fn state_from_json(j: &Json) -> Option<State> {
    let o = configure(j.get("o")?).ok()?;
    let n = read::index(j, "n")?;
    if !(2..=8).contains(&n) || !j.get("dragon")?.is_null() {
        return None;
    }
    let s = State {
        n,
        round: u32::try_from(read::int(j, "round")?).ok()?,
        stage: match j.get("stage")?.as_str()? {
            "pick" => Stage::Pick,
            "open" => Stage::Open,
            "turn" => Stage::Turn,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        },
        played: read::lists(j.get("played")?, read::ints)?,
        scores: read::ints(j.get("scores")?)?,
        pot: read::int(j, "pot")?,
        opened: read::nullable(j.get("opened")?, plays_from)?,
        out: read::nullable(j.get("out")?, Outcome::from_json)?,
        kit: Kit::from_json(j.get("kit")?, n, Keys::Whole)?,
        o,
    };
    let most = antes(&s.o, n);
    let play_ok = |p: &Option<Play>| {
        p.is_none_or(|p| {
            (1..=9).contains(&p.card) && (0..=5).contains(&p.sparks) && (0..=64).contains(&p.parts)
        })
    };
    let sized = s.scores.len() == n
        && s.played.len() == n
        && s.played.iter().all(|p| {
            p.len() <= HAND as usize && p.iter().all(|c| (1..=i64::from(HAND)).contains(c))
        })
        && s.opened.as_ref().is_none_or(|p| p.len() == n)
        && s.out
            .as_ref()
            .is_none_or(|out| out.plays.len() == n && out.gains.len() == n);
    let bounded = (0..=most).contains(&s.pot)
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && s.opened.as_ref().is_none_or(|p| p.iter().all(play_ok))
        && s.out.as_ref().is_none_or(|out| {
            out.plays.iter().all(play_ok)
                && (0..=most).contains(&out.pot)
                && (0..=most).contains(&out.carried)
                && (0..=most).contains(&out.lost)
                && out.gains.iter().all(|g| (0..=most).contains(g))
        })
        && s.kit.shape == shape_of(HAND)
        && s.kit.cap == s.o.sparks;
    (sized && bounded && DragonTiger.state_json(&s) == *j).then_some(s)
}
