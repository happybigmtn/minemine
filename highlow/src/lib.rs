//! High or Low, the app's Play Now game, ported from `app/platform/shell/src/games/highlow`.
//! One card is face up; every seat secretly calls the next card high or low; the seats that are
//! right split the round's pot, so being right with the crowd pays little and being right alone
//! pays the lot. The calls are sealed until the card turns.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const RANKS: i64 = 13;
pub const RANK_NAMES: [&str; 13] = [
    "A", "2", "3", "4", "5", "6", "7", "8", "9", "10", "J", "Q", "K",
];
pub const PITCH: &str =
    "Call the next card. The seats that are right split the pot, so right and alone takes it all.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    High,
    Low,
}

impl Side {
    pub fn as_str(self) -> &'static str {
        match self {
            Side::High => "high",
            Side::Low => "low",
        }
    }

    pub fn parse(s: &str) -> Option<Side> {
        match s {
            "high" => Some(Side::High),
            "low" => Some(Side::Low),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub rounds: i64,
    pub pick_ms: i64,
    pub show_ms: i64,
    /// Points the right seats split each round, before the round's multiplier.
    pub pot: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundResult {
    pub from: i64,
    pub next: i64,
    pub side: Side,
    pub picks: Vec<Option<Side>>,
    pub doubled: Vec<bool>,
    pub gains: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pick,
    Show,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighLowState {
    pub options: Options,
    pub seats: usize,
    pub round: i64,
    pub stage: Stage,
    /// The face-up card, 1 (ace, low) to 13 (king).
    pub card: i64,
    pub picks: Vec<Option<Side>>,
    pub doubled: Vec<bool>,
    pub doubles_left: Vec<i64>,
    pub scores: Vec<i64>,
    pub last: Option<RoundResult>,
    pub over: bool,
}

fn int(o: &Json, key: &str, min: i64, max: i64, fallback: i64) -> Result<i64, String> {
    match o.get(key) {
        None => Ok(fallback),
        Some(v) => v
            .as_int()
            .filter(|v| (min..=max).contains(v))
            .ok_or(format!("{key} must be a whole number from {min} to {max}")),
    }
}

/// Check a heat's options and fill in the defaults. Keys it does not know are dropped, as the
/// TypeScript drops them.
pub fn configure(o: &Json) -> Result<Options, String> {
    Ok(Options {
        rounds: int(o, "rounds", 1, 12, 5)?,
        pick_ms: int(o, "pickMs", 500, 60_000, 6000)?,
        show_ms: int(o, "showMs", 500, 60_000, 3200)?,
        pot: int(o, "pot", 1, 1_000_000, 120)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("rounds", Json::Int(self.rounds)),
            ("pickMs", Json::Int(self.pick_ms)),
            ("showMs", Json::Int(self.show_ms)),
            ("pot", Json::Int(self.pot)),
        ])
    }
}

fn multiplier(s: &HighLowState) -> i64 {
    if s.round >= s.options.rounds - 1 {
        2
    } else {
        1
    }
}

/// Chances in 12 that the next card is higher: the next card is never the same rank.
pub fn high_odds(card: i64) -> i64 {
    RANKS - card
}

fn side_json(p: &Option<Side>) -> Json {
    p.map_or(Json::Null, |p| Json::from(p.as_str()))
}

fn sides(v: &[Option<Side>]) -> Json {
    Json::Arr(v.iter().map(side_json).collect())
}

impl RoundResult {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("from", Json::Int(self.from)),
            ("next", Json::Int(self.next)),
            ("side", Json::from(self.side.as_str())),
            ("picks", sides(&self.picks)),
            ("doubled", Json::arr(self.doubled.iter().copied())),
            ("gains", Json::arr(self.gains.iter().copied())),
        ])
    }

    fn from_json(j: &Json) -> Option<RoundResult> {
        Some(RoundResult {
            from: j.get("from")?.as_int()?,
            next: j.get("next")?.as_int()?,
            side: Side::parse(j.get("side")?.as_str()?)?,
            picks: read_sides(j.get("picks")?)?,
            doubled: bools(j.get("doubled")?)?,
            gains: ints(j.get("gains")?)?,
        })
    }
}

fn ints(j: &Json) -> Option<Vec<i64>> {
    j.as_arr()?.iter().map(Json::as_int).collect()
}

fn bools(j: &Json) -> Option<Vec<bool>> {
    j.as_arr()?.iter().map(Json::as_bool).collect()
}

fn read_sides(j: &Json) -> Option<Vec<Option<Side>>> {
    j.as_arr()?
        .iter()
        .map(|p| match p {
            Json::Null => Some(None),
            p => Side::parse(p.as_str()?).map(Some),
        })
        .collect()
}

/// The state as `state_json` writes it, read back. None if it is not one.
pub fn state_from_json(j: &Json) -> Option<HighLowState> {
    let last = match j.get("last")? {
        Json::Null => None,
        r => Some(RoundResult::from_json(r)?),
    };
    let s = HighLowState {
        options: configure(j.get("options")?).ok()?,
        seats: usize::try_from(j.get("seats")?.as_int()?).ok()?,
        round: j.get("round")?.as_int()?,
        stage: match j.get("stage")?.as_str()? {
            "pick" => Stage::Pick,
            "show" => Stage::Show,
            _ => return None,
        },
        card: j.get("card")?.as_int()?,
        picks: read_sides(j.get("picks")?)?,
        doubled: bools(j.get("doubled")?)?,
        doubles_left: ints(j.get("doublesLeft")?)?,
        scores: ints(j.get("scores")?)?,
        last,
        over: j.get("over")?.as_bool()?,
    };
    (HighLow.state_json(&s) == *j).then_some(s)
}

fn spec(kind: &str, label: &str, keys: &str, group: &str) -> ActionSpec {
    ActionSpec {
        kind: kind.into(),
        label: label.into(),
        keys: keys.into(),
        group: group.into(),
        params: Vec::new(),
        targets: Some(vec![kind.to_string()]),
        target_labels: None,
        blocked: None,
    }
}

/// The parts of one a house seat's chance of the likely side is counted in.
pub const MIX_PARTS: i128 = 1024;

/// The one-round equilibrium of the split: the chance, in [`MIX_PARTS`], that a seat calls the
/// likely side when every seat of `seats` does so with that chance and none gains by changing it.
/// `likely` and `other` are each side's ranks out of the twelve the next card can be.
///
/// With the others on the likely side each with chance q, a seat there expects the pot over one
/// more than a binomial count, (1 - (1 - q)^n) / (n q), and on the other side (1 - q^n) / (n (1 -
/// q)). The edge `likely (1 - (1 - q)^n) / q - other (1 - q^n) / (1 - q)` falls as q rises; the
/// chance is where it crosses zero, found by halving in whole numbers: with q = x / P the edge
/// times x (P - x) P^(n - 1) is `likely (P^n - (P - x)^n) (P - x) - other (P^n - x^n) x`, exact in
/// i128 at every seat count. Dragon Tiger's house (`mine_dragon_tiger::equilibrium`) is the same
/// rule with each side's pot multiplied.
pub fn equilibrium(likely: i64, other: i64, seats: usize) -> i128 {
    let n = seats.clamp(1, 8) as u32;
    let (wl, wo) = (i128::from(likely), i128::from(other));
    // At the ends the edge is wl n - wo (nobody else on the likely side) and wl - wo n (everyone).
    if wl - wo * i128::from(n) >= 0 {
        return MIX_PARTS;
    }
    if wl * i128::from(n) - wo <= 0 {
        return 0;
    }
    let p = MIX_PARTS;
    let edge =
        |x: i128| wl * (p.pow(n) - (p - x).pow(n)) * (p - x) - wo * (p.pow(n) - x.pow(n)) * x;
    let (mut lo, mut hi) = (0, p);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if edge(mid) > 0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// The house's play since `lane/fair`: the one-round equilibrium mix ([`equilibrium`]), drawn by
/// each house seat on its own from the chain's seed when the calls open, and a double in the last
/// round, as before. A seat that knows it knows the chance and not the draw, and at that chance
/// either call is worth the same to it: there is nothing to read. `contrarian`, its play until
/// then, was a fixed mix far from it (three in ten on the likely side where the equilibrium is
/// about three in four), and a seat that knew it called the likely side and was paid for it
/// (`docs/build/GAMES.md`, section 7). It is the chain's own strategy, pinned by this crate's
/// tests, not by the TypeScript. Integer only: the draw is `rng.int(MIX_PARTS) < chance`.
pub fn house(s: &HighLowState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.over || s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some() {
        return Vec::new();
    }
    let high = high_odds(s.card);
    let low = RANKS - 1 - high;
    let (likely, other, odds) = if high * 2 >= RANKS - 1 {
        (Side::High, Side::Low, (high, low))
    } else {
        (Side::Low, Side::High, (low, high))
    };
    let x = equilibrium(odds.0, odds.1, s.seats);
    let side = if (rng.int(MIX_PARTS as u64) as i128) < x {
        likely
    } else {
        other
    };
    let mut actions = vec![Action::new(side.as_str())];
    if s.doubles_left.get(seat).copied().unwrap_or(0) > 0 && multiplier(s) > 1 {
        actions.push(Action::new("double"));
    }
    actions
}

/// The app's `contrarian` preset (`games/highlow/game.ts`, `below` 0.9), the house's play until
/// `lane/fair`, kept as a person's strategy for the measurement (`chain/fair`). When
/// the likely side's chance is under nine in ten it calls the other side seven times in ten;
/// otherwise the likely side; and it doubles in the last round. A call that is a function of the
/// card alone (the `odds` preset) is read by every seat before it seals its own, whatever the
/// chain hides; this one is a draw the chain makes after the calls are sealed
/// (`docs/build/GAMES.md`, "A house seat's move is drawn after the close"). Against a crowd on the
/// likely side it is also the better call: at 9 in 12 with seven others on the likely side, the
/// likely side is worth 0.75 x 120 / 8 = 11 points, the other side alone 0.25 x 120 = 30.
/// Integer only: the roll is `rng.int(10) < 7` where the app draws a fraction under 0.7.
pub fn contrarian(s: &HighLowState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.over || s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some() {
        return Vec::new();
    }
    let odds = high_odds(s.card);
    let (likely, other) = if odds * 2 >= RANKS - 1 {
        (Side::High, Side::Low)
    } else {
        (Side::Low, Side::High)
    };
    let best = odds.max(RANKS - 1 - odds);
    // chance < 0.9, with chance = best / 12.
    let side = if best * 10 < 9 * (RANKS - 1) && rng.int(10) < 7 {
        other
    } else {
        likely
    };
    let mut actions = vec![Action::new(side.as_str())];
    if s.doubles_left.get(seat).copied().unwrap_or(0) > 0 && multiplier(s) > 1 {
        actions.push(Action::new("double"));
    }
    actions
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HighLow;

impl GameModule for HighLow {
    type State = HighLowState;

    fn id(&self) -> &'static str {
        "highlow"
    }

    fn name(&self) -> &'static str {
        "High or Low"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: 8,
            default: 6,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        configure(options).map(|o| o.to_json())
    }

    fn init(&self, config: &HeatConfig, rng: &mut Rng) -> Result<HighLowState, String> {
        let options = configure(&config.options)?;
        let n = config.seats;
        Ok(HighLowState {
            options,
            seats: n,
            round: 0,
            stage: Stage::Pick,
            // The first card is a middle one, so the first call is a real choice.
            card: 5 + rng.int(5) as i64,
            picks: vec![None; n],
            doubled: vec![false; n],
            doubles_left: vec![1; n],
            scores: vec![0; n],
            last: None,
            over: false,
        })
    }

    fn phase(&self, s: &HighLowState) -> PhaseSpec {
        let (round, rounds, multiplier) = (
            s.round.min(s.options.rounds - 1) as u32,
            s.options.rounds as u32,
            multiplier(s),
        );
        match (s.stage, &s.last) {
            (Stage::Show, Some(r)) => PhaseSpec {
                id: "show".into(),
                kind: PhaseKind::Show,
                line: format!(
                    "{}! {} WINS",
                    RANK_NAMES[(r.next - 1) as usize],
                    if r.side == Side::High { "HIGH" } else { "LOW" }
                ),
                ms: s.options.show_ms,
                sealed: false,
                round,
                rounds,
                multiplier,
                part: None,
                grace_ms: None,
            },
            _ => PhaseSpec {
                id: "pick".into(),
                kind: PhaseKind::Act,
                line: format!(
                    "HIGHER OR LOWER THAN {}?",
                    RANK_NAMES[(s.card - 1).clamp(0, 12) as usize]
                ),
                ms: s.options.pick_ms,
                sealed: true,
                round,
                rounds,
                multiplier,
                part: None,
                grace_ms: None,
            },
        }
    }

    fn legal(&self, s: &HighLowState, seat: Seat) -> Vec<ActionSpec> {
        if s.over || s.stage != Stage::Pick {
            return Vec::new();
        }
        let picked = s.picks.get(seat).copied().flatten().is_some();
        let mut double = spec("double", "Double", "d", "Power");
        if s.doubled.get(seat).copied().unwrap_or(false) {
            double.blocked = Some("Your double is on.".into());
        } else if s.doubles_left.get(seat).copied().unwrap_or(0) <= 0 {
            double.blocked = Some("You used your double.".into());
        } else if !picked {
            double.blocked = Some("Call high or low first.".into());
        }
        vec![
            spec("high", "High", "h", "Call"),
            spec("low", "Low", "l", "Call"),
            double,
        ]
    }

    fn apply(
        &self,
        s: &HighLowState,
        seat: Seat,
        action: &Action,
        _ms_in: i64,
    ) -> Result<HighLowState, Refusal> {
        if s.over || s.stage != Stage::Pick {
            return Err(Refusal::new("Wait for the next card."));
        }
        if seat >= s.seats {
            return Err(Refusal::new("No such seat."));
        }
        if let Some(side) = Side::parse(&action.kind) {
            let mut next = s.clone();
            next.picks[seat] = Some(side);
            return Ok(next);
        }
        if action.kind == "double" {
            if s.doubled[seat] {
                return Err(Refusal::new("Your double is on."));
            }
            if s.doubles_left[seat] <= 0 {
                return Err(Refusal::new("You used your double."));
            }
            if s.picks[seat].is_none() {
                return Err(Refusal::new("Call high or low first."));
            }
            let mut next = s.clone();
            next.doubled[seat] = true;
            next.doubles_left[seat] -= 1;
            return Ok(next);
        }
        Err(Refusal::new("Call high or low."))
    }

    // A seat that says nothing makes no call and scores nothing this round.
    fn idle(&self, _: &HighLowState, _: Seat) -> Vec<Action> {
        Vec::new()
    }

    fn advance(&self, s: &HighLowState, rng: &mut Rng) -> (HighLowState, Vec<Cue>) {
        if s.over {
            return (s.clone(), Vec::new());
        }
        if s.stage == Stage::Show {
            let round = s.round + 1;
            let n = s.seats;
            let card = s.last.as_ref().map_or(s.card, |r| r.next);
            return (
                HighLowState {
                    round,
                    stage: Stage::Pick,
                    card,
                    picks: vec![None; n],
                    doubled: vec![false; n],
                    over: round >= s.options.rounds,
                    ..s.clone()
                },
                Vec::new(),
            );
        }
        let draw = 1 + rng.int((RANKS - 1) as u64) as i64;
        let next = if draw >= s.card { draw + 1 } else { draw };
        let side = if next > s.card { Side::High } else { Side::Low };
        let winners: Vec<Seat> = (0..s.picks.len())
            .filter(|&seat| s.picks[seat] == Some(side))
            .collect();
        let share = if winners.is_empty() {
            0
        } else {
            (s.options.pot * multiplier(s)).div_euclid(winners.len() as i64)
        };
        let gains: Vec<i64> = (0..s.picks.len())
            .map(|seat| {
                if s.picks[seat] == Some(side) {
                    share * if s.doubled[seat] { 2 } else { 1 }
                } else {
                    0
                }
            })
            .collect();
        let scores: Vec<i64> = s
            .scores
            .iter()
            .enumerate()
            .map(|(seat, v)| v + gains.get(seat).copied().unwrap_or(0))
            .collect();
        let mut cues = vec![Cue::new("reveal", 250, 500).target("card").data(Json::obj([
            ("card", Json::Int(next)),
            ("side", Json::from(side.as_str())),
        ]))];
        for (seat, p) in s.picks.iter().enumerate() {
            let Some(p) = p else { continue };
            let gain = gains[seat];
            cues.push(if gain > 0 {
                Cue::new("win", 900, 600)
                    .seat(seat)
                    .amount(gain)
                    .target(side.as_str())
            } else {
                Cue::new("lose", 900, 400).seat(seat).target(p.as_str())
            });
        }
        match winners.len() {
            1 => cues.push(
                Cue::new("callout", 900, 1200)
                    .seat(winners[0])
                    .text("ALONE! TAKES THE POT"),
            ),
            0 => cues.push(Cue::new("callout", 900, 1200).text("NOBODY CALLED IT")),
            _ => {}
        }
        // One score cue a winner, so the table holds each gain back until its light arrives.
        for &seat in &winners {
            cues.push(Cue::new("score", 1500, 500).seat(seat).amount(gains[seat]));
        }
        cues.push(Cue::new("rank", 1900, 500));
        let last = RoundResult {
            from: s.card,
            next,
            side,
            picks: s.picks.clone(),
            doubled: s.doubled.clone(),
            gains,
        };
        (
            HighLowState {
                stage: Stage::Show,
                scores,
                last: Some(last),
                ..s.clone()
            },
            cues,
        )
    }

    fn view(&self, s: &HighLowState, seat: Option<Seat>) -> Json {
        let shown = s.stage == Stage::Show;
        let at = |seat: Seat| s.picks.get(seat).copied().flatten();
        Json::obj([
            ("card", Json::Int(s.card)),
            ("pot", Json::Int(s.options.pot * multiplier(s))),
            ("highOdds", Json::Int(high_odds(s.card))),
            ("myPick", side_json(&seat.and_then(at))),
            (
                "myDouble",
                Json::Bool(
                    seat.and_then(|x| s.doubled.get(x).copied())
                        .unwrap_or(false),
                ),
            ),
            (
                "doublesLeft",
                Json::Int(
                    seat.and_then(|x| s.doubles_left.get(x).copied())
                        .unwrap_or(0),
                ),
            ),
            ("locked", Json::arr(s.picks.iter().map(Option::is_some))),
            (
                "result",
                if shown {
                    s.last.as_ref().map_or(Json::Null, RoundResult::to_json)
                } else {
                    Json::Null
                },
            ),
        ])
    }

    fn scores(&self, s: &HighLowState) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &HighLowState) -> bool {
        s.over
    }

    fn state_json(&self, s: &HighLowState) -> Json {
        Json::obj([
            ("options", s.options.to_json()),
            ("seats", Json::from(s.seats)),
            ("round", Json::Int(s.round)),
            (
                "stage",
                Json::from(if s.stage == Stage::Pick {
                    "pick"
                } else {
                    "show"
                }),
            ),
            ("card", Json::Int(s.card)),
            ("picks", sides(&s.picks)),
            ("doubled", Json::arr(s.doubled.iter().copied())),
            ("doublesLeft", Json::arr(s.doubles_left.iter().copied())),
            ("scores", Json::arr(s.scores.iter().copied())),
            (
                "last",
                s.last.as_ref().map_or(Json::Null, RoundResult::to_json),
            ),
            ("over", Json::Bool(s.over)),
        ])
    }
}
