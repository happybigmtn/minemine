//! Craps, a shooter's outcome (GDD decisions 134, 136 and 137; `app/games/craps/src`). Every seat
//! puts the same ante in one pot and makes one sealed choice of 22: Pass, Don't Pass, or Yes or
//! No on a number from 2 to 6 or 8 to 12 before a 7. The choices open together, then the shooter
//! rolls, each roll a phase: the come-out, then, if it set a point, rolls until the point or a 7.
//! Winners split the pot by their choices' exact fair weights, a spark counting the weight again.
//! A Yes or No the outcome never decides takes its ante back. A pot nobody won rolls on. A tie for
//! a paid place is played off on one more shooter.
//!
//! **The weights are exact.** A choice weighs `(win + lose) / win` from the shooter's exact
//! chances, a fraction of whole numbers; the split brings every winner's weight to one
//! denominator and divides in `u128`. The one-decimal figure a board shows is display only.
use crate::kit::{
    kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_ready, kit_round, kit_settle_tie,
    kit_tie, kit_undo, kit_view, pot_weight, rounds_of, shape_of, tied_for_paid, undo_specs, Keys,
    Kit,
};
use crate::read;
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const ID: &str = "skill-craps";
pub const PITCH: &str =
    "Pass, Don't Pass, or Yes or No on a number before 7. Winners split the pot by their numbers.";
/// The pause after a roll lands before the next is thrown.
pub const GAP_MS: i64 = 500;

/// How many of the 36 throws give each total, by total.
pub const WAYS: [u128; 13] = [0, 0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1];
/// The numbers a Yes or a No can be on, low to high.
pub const SIDE_NUMBERS: [i64; 10] = [2, 3, 4, 5, 6, 8, 9, 10, 11, 12];
/// The totals that set a point on the come-out.
pub const POINTS: [i64; 6] = [4, 5, 6, 8, 9, 10];
/// 36 times the lowest common multiple of every divisor the chances need (7 to 16): every chance
/// is a whole number over it.
pub const DENOM: u128 = 36 * 720_720;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pass,
    Dont,
    Yes,
    No,
}

/// One of the 22 choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub kind: Kind,
    /// The number of a Yes or a No; 0 for Pass and Don't Pass.
    pub n: i64,
}

impl Choice {
    /// The action type and the board target: `pass`, `dont`, `y6`, `n6`.
    pub fn id(&self) -> String {
        match self.kind {
            Kind::Pass => "pass".into(),
            Kind::Dont => "dont".into(),
            Kind::Yes => format!("y{}", self.n),
            Kind::No => format!("n{}", self.n),
        }
    }

    fn kind_str(&self) -> &'static str {
        match self.kind {
            Kind::Pass => "pass",
            Kind::Dont => "dont",
            Kind::Yes => "yes",
            Kind::No => "no",
        }
    }

    fn label(&self) -> String {
        match self.kind {
            Kind::Pass => "Pass".into(),
            Kind::Dont => "Don't Pass".into(),
            Kind::Yes => format!("Yes {}", self.n),
            Kind::No => format!("No {}", self.n),
        }
    }

    /// One or two letters for the palette: the number's letter is the home row, then q.
    fn keys(&self) -> String {
        let letter = |n: i64| match n {
            2 => 'a',
            3 => 's',
            4 => 'd',
            5 => 'f',
            6 => 'g',
            8 => 'h',
            9 => 'j',
            10 => 'k',
            11 => 'l',
            _ => 'q',
        };
        match self.kind {
            Kind::Pass => "pa".into(),
            Kind::Dont => "dp".into(),
            Kind::Yes => format!("y{}", letter(self.n)),
            Kind::No => format!("n{}", letter(self.n)),
        }
    }

    fn group(&self) -> &'static str {
        match self.kind {
            Kind::Yes => "Yes before 7",
            Kind::No => "No before 7",
            _ => "Line",
        }
    }
}

/// The 22 choices in the table's order: Pass, Don't Pass, Yes 2 to 12, No 2 to 12.
pub fn choices() -> Vec<Choice> {
    let mut out = vec![
        Choice {
            kind: Kind::Pass,
            n: 0,
        },
        Choice {
            kind: Kind::Dont,
            n: 0,
        },
    ];
    out.extend(SIDE_NUMBERS.iter().map(|&n| Choice { kind: Kind::Yes, n }));
    out.extend(SIDE_NUMBERS.iter().map(|&n| Choice { kind: Kind::No, n }));
    out
}

/// A choice by its id. None for anything that is not one of the 22.
pub fn choice_of(id: &str) -> Option<Choice> {
    let side = |kind, rest: &str| {
        let n: i64 = rest.parse().ok()?;
        (SIDE_NUMBERS.contains(&n) && rest == n.to_string()).then_some(Choice { kind, n })
    };
    match id {
        "pass" => Some(Choice {
            kind: Kind::Pass,
            n: 0,
        }),
        "dont" => Some(Choice {
            kind: Kind::Dont,
            n: 0,
        }),
        _ => match id.split_at_checked(1)? {
            ("y", rest) => side(Kind::Yes, rest),
            ("n", rest) => side(Kind::No, rest),
            _ => None,
        },
    }
}

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// The exact chance of a choice winning and losing, as whole numbers over [`DENOM`], worked out
/// by the shooter's structure: the come-out, then for a point p a race between the rolls that
/// matter. Yes N against point p: N first wins, p first stands off, 7 first loses, in the ratio
/// ways(N) : ways(p) : 6.
pub fn chance(c: Choice) -> (u128, u128) {
    let l = DENOM / 36;
    let mut pass = (WAYS[7] + WAYS[11]) * l;
    for p in POINTS {
        let w = WAYS[p as usize];
        pass += w * w * l / (w + 6);
    }
    match c.kind {
        Kind::Pass => (pass, DENOM - pass),
        Kind::Dont => (DENOM - pass, pass),
        Kind::Yes | Kind::No => {
            let wn = WAYS[c.n as usize];
            let mut win = wn * l;
            let mut lose = 6 * l;
            for p in POINTS {
                if p == c.n {
                    continue;
                }
                let wp = WAYS[p as usize];
                let den = wn + wp + 6;
                win += wp * wn * l / den;
                lose += wp * 6 * l / den;
            }
            if c.kind == Kind::Yes {
                (win, lose)
            } else {
                (lose, win)
            }
        }
    }
}

/// A choice's exact fair weight, `(win + lose) / win` among decided outcomes, in lowest terms.
pub fn fair(c: Choice) -> (u128, u128) {
    let (win, lose) = chance(c);
    let g = gcd(win + lose, win);
    ((win + lose) / g, win / g)
}

/// A weight in millionths, a half rounded up: how the state and a view carry the one-decimal
/// figure's source, and the tie round's key.
pub fn millionths(c: Choice) -> i64 {
    let (num, den) = fair(c);
    ((2 * num * 1_000_000 + den) / (2 * den)) as i64
}

fn weight_json(c: Choice) -> Json {
    let v = millionths(c);
    if v % 1_000_000 == 0 {
        Json::Int(v / 1_000_000)
    } else {
        Json::obj([("ppm", Json::Int(v))])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Natural,
    Craps,
    Made,
    Out,
}

impl End {
    fn as_str(self) -> &'static str {
        match self {
            End::Natural => "natural",
            End::Craps => "craps",
            End::Made => "made",
            End::Out => "out",
        }
    }

    fn parse(s: &str) -> Option<End> {
        match s {
            "natural" => Some(End::Natural),
            "craps" => Some(End::Craps),
            "made" => Some(End::Made),
            "out" => Some(End::Out),
            _ => None,
        }
    }

    /// A few plain words for how an outcome ended.
    pub fn words(self) -> &'static str {
        match self {
            End::Natural => "Natural",
            End::Craps => "Craps",
            End::Made => "Point made",
            End::Out => "Seven out",
        }
    }
}

/// The point a come-out set, or None.
pub fn point_of(totals: &[i64]) -> Option<i64> {
    totals.first().copied().filter(|c| POINTS.contains(c))
}

/// How the outcome ended, or None while it goes on.
pub fn end_of(totals: &[i64]) -> Option<End> {
    let (&c, &last) = (totals.first()?, totals.last()?);
    if totals.len() == 1 {
        return match c {
            7 | 11 => Some(End::Natural),
            2 | 3 | 12 => Some(End::Craps),
            _ => None,
        };
    }
    if last == 7 {
        Some(End::Out)
    } else if last == c {
        Some(End::Made)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome3 {
    Win,
    Lose,
    Off,
}

impl Outcome3 {
    fn as_str(self) -> &'static str {
        match self {
            Outcome3::Win => "win",
            Outcome3::Lose => "lose",
            Outcome3::Off => "off",
        }
    }

    fn parse(s: &str) -> Option<Outcome3> {
        match s {
            "win" => Some(Outcome3::Win),
            "lose" => Some(Outcome3::Lose),
            "off" => Some(Outcome3::Off),
            _ => None,
        }
    }
}

/// What a finished outcome does to a choice. Pass wins on a come-out 7 or 11 or a point made;
/// Don't Pass on a come-out 2, 3 or 12 or a seven out. Yes N wins if N is rolled before a 7; No N
/// wins if a 7 comes first. A Yes or No whose number and 7 both never come stands off.
pub fn resolve(c: Choice, totals: &[i64], end: End) -> Outcome3 {
    let won = |yes: bool| if yes { Outcome3::Win } else { Outcome3::Lose };
    match c.kind {
        Kind::Pass => won(matches!(end, End::Natural | End::Made)),
        Kind::Dont => won(matches!(end, End::Craps | End::Out)),
        Kind::Yes | Kind::No => {
            // A 7 always ends the outcome, so a number rolled at all was rolled before it.
            let seen = totals.contains(&c.n);
            let seven = totals.contains(&7);
            if !seen && !seven {
                Outcome3::Off
            } else {
                won((c.kind == Kind::Yes) == seen)
            }
        }
    }
}

/// How one round came out. Every figure is a whole number of points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub picks: Vec<Option<String>>,
    pub rolls: Vec<[i64; 2]>,
    pub totals: Vec<i64>,
    pub end: End,
    pub results: Vec<Option<Outcome3>>,
    /// What each seat takes from the pot: a share, its own ante back on standing off, or 0.
    pub gains: Vec<i64>,
    pub pot: i64,
    /// The pot after the seats that stood off took their antes back: what the winners split.
    pub split: i64,
    pub carried: i64,
    pub lost: i64,
}

fn totals_of(rolls: &[[i64; 2]]) -> Vec<i64> {
    rolls.iter().map(|d| d[0] + d[1]).collect()
}

/// Settle a finished outcome. Seats that stand off take their own `ante` back out of the pot. The
/// winning seats divide the rest in proportion to their parts, `floor(split × part / all parts)`
/// each, where a seat's parts are its choice's exact weight, once more for each spark. What the
/// rounding leaves, or the whole split when nobody won, rolls into the next round; in the last
/// round it is lost. None while the outcome has not ended.
pub fn settle(
    picks: &[Option<String>],
    rolls: &[[i64; 2]],
    pot: i64,
    ante: i64,
    last: bool,
    backing: &[i64],
) -> Option<Outcome> {
    let totals = totals_of(rolls);
    let end = end_of(&totals)?;
    let chosen: Vec<Option<Choice>> = picks
        .iter()
        .map(|p| p.as_deref().and_then(choice_of))
        .collect();
    let results: Vec<Option<Outcome3>> = chosen
        .iter()
        .map(|c| c.map(|c| resolve(c, &totals, end)))
        .collect();
    let off = results
        .iter()
        .filter(|r| **r == Some(Outcome3::Off))
        .count() as i64;
    let split = pot - off * ante;
    // Each winner's parts as an exact fraction (its weight, once more for each spark), brought to
    // one denominator so the split is whole numbers of points with no rounding between choices.
    let fracs: Vec<(u128, u128)> = chosen
        .iter()
        .enumerate()
        .map(|(seat, c)| match (c, results[seat]) {
            (Some(c), Some(Outcome3::Win)) => {
                let (num, den) = fair(*c);
                let sparks = backing.get(seat).copied().unwrap_or(0).clamp(0, 5) as u128;
                (num * (1 + sparks), den)
            }
            _ => (0, 1),
        })
        .collect();
    let den = fracs
        .iter()
        .filter(|f| f.0 != 0)
        .fold(1u128, |l, f| l / gcd(l, f.1) * f.1);
    let parts: Vec<u128> = fracs.iter().map(|f| f.0 * (den / f.1)).collect();
    let whole: u128 = parts.iter().sum();
    let pool = u128::try_from(split).unwrap_or(0);
    let gains: Vec<i64> = results
        .iter()
        .enumerate()
        .map(|(seat, r)| match r {
            Some(Outcome3::Off) => ante,
            _ if whole == 0 => 0,
            // At most the split, so it fits.
            _ => (pool * parts[seat] / whole) as i64,
        })
        .collect();
    let won: i64 = results
        .iter()
        .zip(&gains)
        .filter(|(r, _)| **r == Some(Outcome3::Win))
        .map(|(_, g)| g)
        .sum();
    let left = split - won;
    Some(Outcome {
        picks: picks.to_vec(),
        rolls: rolls.to_vec(),
        totals,
        end,
        results,
        gains,
        pot,
        split,
        carried: if last { 0 } else { left },
        lost: if last { left } else { 0 },
    })
}

fn rolls_json(rolls: &[[i64; 2]]) -> Json {
    Json::Arr(rolls.iter().map(|d| Json::arr([d[0], d[1]])).collect())
}

fn rolls_from(j: &Json) -> Option<Vec<[i64; 2]>> {
    read::lists(j, |d| {
        let d = read::ints(d)?;
        (d.len() == 2 && d.iter().all(|v| (1..=6).contains(v))).then(|| [d[0], d[1]])
    })
}

fn results_json(results: &[Option<Outcome3>]) -> Json {
    Json::Arr(
        results
            .iter()
            .map(|r| r.map_or(Json::Null, |r| Json::from(r.as_str())))
            .collect(),
    )
}

impl Outcome {
    fn to_json(&self) -> Json {
        Json::obj([
            ("picks", read::choices_json(&self.picks)),
            ("rolls", rolls_json(&self.rolls)),
            ("totals", read::ints_json(&self.totals)),
            ("end", Json::from(self.end.as_str())),
            ("results", results_json(&self.results)),
            ("gains", read::ints_json(&self.gains)),
            ("pot", Json::Int(self.pot)),
            ("split", Json::Int(self.split)),
            ("carried", Json::Int(self.carried)),
            ("lost", Json::Int(self.lost)),
        ])
    }

    fn from_json(j: &Json) -> Option<Outcome> {
        Some(Outcome {
            picks: read::choices(j.get("picks")?)?,
            rolls: rolls_from(j.get("rolls")?)?,
            totals: read::ints(j.get("totals")?)?,
            end: End::parse(j.get("end")?.as_str()?)?,
            results: read::lists(j.get("results")?, |r| {
                read::nullable(r, |r| Outcome3::parse(r.as_str()?))
            })?,
            gains: read::ints(j.get("gains")?)?,
            pot: read::int(j, "pot")?,
            split: read::int(j, "split")?,
            carried: read::int(j, "carried")?,
            lost: read::int(j, "lost")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub rounds: i64,
    /// Points every seat puts in the pot each round, before the round's weight.
    pub ante: i64,
    /// The most sparks a seat holds.
    pub sparks: i64,
    /// What the pot is multiplied by in the finish.
    pub finish: i64,
    /// 1: dots under each choice for the seats that took it last round; 0: none.
    pub marks: i64,
    pub bet_ms: i64,
    pub open_ms: i64,
    /// How long the dice take to land, each roll. Every roll then holds [`GAP_MS`].
    pub roll_ms: i64,
    pub pay_ms: i64,
}

/// Check a heat's options and fill in the defaults. Narrower than the TypeScript: only the
/// table's rule is played (exact weights, an undecided Yes or No takes its ante back, nothing
/// thrown before the seal), so `rounded`, `standoff` and `comeout` take their defaults only.
pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(
        o,
        &[
            "rounds", "ante", "sparks", "finish", "rounded", "standoff", "marks", "comeout",
            "betMs", "openMs", "rollMs", "payMs",
        ],
    )?;
    read::option(o, "rounded", 0, 0, 0)?;
    read::option(o, "standoff", 1, 1, 1)?;
    read::option(o, "comeout", 0, 0, 0)?;
    Ok(Options {
        rounds: read::option(o, "rounds", 1, 30, 8)?,
        ante: read::option(o, "ante", 1, 100_000, 100)?,
        sparks: read::option(o, "sparks", 1, 5, 3)?,
        finish: read::option(o, "finish", 1, 5, 2)?,
        marks: read::option(o, "marks", 0, 1, 1)?,
        bet_ms: read::option(o, "betMs", 100, 60_000, 12_000)?,
        open_ms: read::option(o, "openMs", 0, 60_000, 1500)?,
        roll_ms: read::option(o, "rollMs", 0, 60_000, 420)?,
        pay_ms: read::option(o, "payMs", 0, 60_000, 4200)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("rounds", Json::Int(self.rounds)),
            ("ante", Json::Int(self.ante)),
            ("sparks", Json::Int(self.sparks)),
            ("finish", Json::Int(self.finish)),
            ("rounded", Json::Int(0)),
            ("standoff", Json::Int(1)),
            ("marks", Json::Int(self.marks)),
            ("comeout", Json::Int(0)),
            ("betMs", Json::Int(self.bet_ms)),
            ("openMs", Json::Int(self.open_ms)),
            ("rollMs", Json::Int(self.roll_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Bet,
    Open,
    Roll,
    Pay,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Bet => "bet",
            Stage::Open => "open",
            Stage::Roll => "roll",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }
}

/// The last round's rolls and how it ended, for the table to show at rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Last {
    pub totals: Vec<i64>,
    pub end: End,
}

impl Last {
    fn to_json(&self) -> Json {
        Json::obj([
            ("totals", read::ints_json(&self.totals)),
            ("end", Json::from(self.end.as_str())),
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub n: usize,
    pub round: u32,
    pub stage: Stage,
    pub scores: Vec<i64>,
    /// The pot this round is played for: every seat's ante and what rolled in.
    pub pot: i64,
    /// Whether the choices have opened this round.
    pub opened: bool,
    /// This round's rolls so far. A roll is drawn when its phase begins, never earlier.
    pub rolls: Vec<[i64; 2]>,
    /// This round's settlement, once the outcome has ended.
    pub out: Option<Outcome>,
    pub last: Option<Last>,
    /// Every earlier round's choices as they opened, oldest first.
    pub history: Vec<Vec<Option<String>>>,
    /// Every earlier round's totals, oldest first.
    pub outcomes: Vec<Vec<i64>>,
    pub kit: Kit,
}

fn tie_round(s: &State) -> bool {
    s.kit.tie.is_some()
}

fn weight(s: &State) -> i64 {
    if !tie_round(s) && pot_weight(s.kit.shape, s.round) > 1 {
        s.o.finish
    } else {
        1
    }
}

/// What every seat puts in this round: nothing in the tie round.
pub fn stake(s: &State) -> i64 {
    if tie_round(s) {
        0
    } else {
        s.o.ante * weight(s)
    }
}

/// Two paid places from four seats, else one.
pub fn paid_of(seats: usize) -> u8 {
    if seats >= 4 {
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

fn open_cues(picks: &[Option<String>], phase_ms: i64, sparks: &[i64]) -> Vec<Cue> {
    let mut cues: Vec<Cue> = Vec::new();
    for (seat, p) in picks.iter().enumerate() {
        if let Some(p) = p {
            let mut cue = Cue::new("reach", 100 + cues.len() as i64 * 150, 300)
                .seat(seat)
                .target(p.clone());
            if sparks[seat] > 0 {
                cue = cue.amount(sparks[seat]);
            }
            cues.push(cue);
        }
    }
    fit(cues, phase_ms)
}

fn roll_cues(d: [i64; 2], phase_ms: i64, roll_ms: i64) -> Vec<Cue> {
    let total = d[0] + d[1];
    let land = roll_ms.min(phase_ms - 1).max(0);
    fit(
        vec![
            Cue::new("die", 0, land)
                .amount(total)
                .data(Json::obj([("dice", Json::arr([d[0], d[1]]))])),
            Cue::new("land", land, 300).amount(total).target("dice"),
        ],
        phase_ms,
    )
}

/// `Math.round` for the non-negative times here: a half rounds up.
fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// The pay on the pour's timeline: the verdict for the first second; the seats that stood off get
/// their light back first; each winner's light lands on the gauge. The times are for a 4.2 s pay
/// and shrink with a shorter one.
fn pay_cues(out: &Outcome, phase_ms: i64) -> Vec<Cue> {
    let k = (phase_ms as f64 / 4200.0).min(1.0);
    let at = |ms: f64| js_round(ms * k);
    let mut cues = vec![Cue::new("callout", 0, 900).text(out.end.words())];
    if !out.results.contains(&Some(Outcome3::Win)) {
        cues.push(
            Cue::new("carry", at(1000.0), 700)
                .target("pot")
                .amount(out.carried + out.lost),
        );
    }
    for (seat, r) in out.results.iter().enumerate() {
        let gain = out.gains[seat];
        match r {
            Some(Outcome3::Win) if gain > 0 => {
                cues.push(
                    Cue::new("win", at(2400.0), 700)
                        .seat(seat)
                        .target("trough")
                        .amount(gain),
                );
                cues.push(Cue::new("score", at(2400.0), 900).seat(seat).amount(gain));
            }
            Some(Outcome3::Off) if gain > 0 => cues.push(
                Cue::new("score", at(300.0), 500)
                    .seat(seat)
                    .amount(gain)
                    .data(Json::obj([("tone", Json::from("plain"))])),
            ),
            _ => {}
        }
    }
    cues.push(Cue::new("rank", at(3500.0), 400));
    fit(cues, phase_ms)
}

fn ante_cues(n: usize, amount: i64, callout: Option<&str>, landed: &[i64]) -> Vec<Cue> {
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
    if let Some(text) = callout {
        cues.push(Cue::new("callout", 0, 900).text(text));
    }
    for (seat, &k) in landed.iter().enumerate() {
        if k > 0 {
            cues.push(Cue::new("spark", 120, 600).seat(seat).amount(k));
        }
    }
    cues
}

fn roll_line(totals: &[i64]) -> String {
    match (end_of(totals), point_of(totals)) {
        (Some(end), _) => end.words().to_uppercase(),
        (None, Some(p)) => format!("POINT {p}"),
        (None, None) => "COME-OUT".to_string(),
    }
}

fn histories_json(h: &[Vec<Option<String>>]) -> Json {
    Json::Arr(h.iter().map(|p| read::choices_json(p)).collect())
}

fn outcomes_json(o: &[Vec<i64>]) -> Json {
    Json::Arr(o.iter().map(|t| read::ints_json(t)).collect())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Craps;

impl GameModule for Craps {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Craps"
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
        let kit = kit_init(n, shape_of(o.rounds as u32), o.sparks);
        let mut s = State {
            n,
            round: 0,
            stage: Stage::Bet,
            scores: vec![0; n],
            pot: 0,
            opened: false,
            rolls: Vec::new(),
            out: None,
            last: None,
            history: Vec::new(),
            outcomes: Vec::new(),
            kit,
            o,
        };
        s.pot = n as i64 * stake(&s);
        Ok(s)
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let tie = tie_round(s);
        let (id, kind, line, ms, sealed) = match s.stage {
            Stage::Bet => (
                "bet".to_string(),
                PhaseKind::Act,
                if tie {
                    "TIED: ONE MORE SHOOTER"
                } else {
                    "CHOOSE"
                }
                .to_string(),
                s.o.bet_ms,
                true,
            ),
            Stage::Open => (
                "open".to_string(),
                PhaseKind::Show,
                "SEALED".to_string(),
                s.o.open_ms,
                false,
            ),
            // Each roll is its own phase, so the table's clock and cues restart with it.
            Stage::Roll => (
                format!("roll{}", s.rolls.len()),
                PhaseKind::Show,
                roll_line(&totals_of(&s.rolls)),
                s.o.roll_ms + GAP_MS,
                false,
            ),
            Stage::Pay | Stage::Done => (
                s.stage.as_str().to_string(),
                PhaseKind::Show,
                s.out
                    .as_ref()
                    .map_or_else(|| "PAY".to_string(), |out| out.end.words().to_uppercase()),
                if s.stage == Stage::Pay { s.o.pay_ms } else { 0 },
                false,
            ),
        };
        kit_phase(
            &s.kit,
            PhaseSpec {
                id,
                kind,
                line,
                ms,
                sealed,
                round: s.round,
                rounds: s.o.rounds as u32,
                multiplier: 1,
                part: None,
                grace_ms: None,
            },
        )
    }

    // One action for each choice: one tap is the whole choice; the same tap again backs it.
    fn legal(&self, s: &State, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Bet || seat >= s.n || !kit_plays(&s.kit, seat) {
            return Vec::new();
        }
        let mut specs: Vec<ActionSpec> = choices()
            .iter()
            .map(|c| ActionSpec {
                kind: c.id(),
                label: c.label(),
                keys: c.keys(),
                group: c.group().into(),
                params: Vec::new(),
                targets: Some(vec![c.id()]),
                target_labels: None,
                blocked: None,
            })
            .collect();
        specs.extend(undo_specs(&s.kit, seat));
        specs
    }

    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Bet {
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
        if choice_of(&action.kind).is_none() {
            return Err(Refusal::new("no such choice"));
        }
        Ok(State {
            kit: kit_choose(&s.kit, seat, &action.kind),
            ..s.clone()
        })
    }

    // A seat that chooses nothing sits the round out. Its ante is in the pot all the same.
    fn idle(&self, _: &State, _: Seat) -> Vec<Action> {
        Vec::new()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match s.stage {
            Stage::Bet => {
                // Nothing is drawn at the close: the come-out is drawn when its own phase begins.
                let cues = open_cues(&s.kit.choice, s.o.open_ms, &s.kit.backed);
                let next = State {
                    stage: Stage::Open,
                    opened: true,
                    kit: kit_open(&s.kit),
                    ..s.clone()
                };
                (next, cues)
            }
            Stage::Open | Stage::Roll => {
                let ended = s.stage == Stage::Roll || !s.rolls.is_empty();
                let settled = s.kit.opened.as_ref().filter(|_| ended).and_then(|op| {
                    if tie_round(s) {
                        settle(&op.choice, &s.rolls, 0, 0, true, &op.backed)
                    } else {
                        let last = i64::from(s.round) == s.o.rounds - 1;
                        settle(&op.choice, &s.rolls, s.pot, stake(s), last, &op.backed)
                    }
                });
                if let Some(out) = settled {
                    if let Some(tied) = &s.kit.tie {
                        // The tie shooter's order: a winning choice ranks by its weight.
                        let keys: Vec<i64> = out
                            .picks
                            .iter()
                            .enumerate()
                            .map(|(seat, p)| {
                                let won = out.results[seat] == Some(Outcome3::Win);
                                match p.as_deref().and_then(choice_of) {
                                    Some(c) if won && tied.contains(&seat) => millionths(c),
                                    _ => 0,
                                }
                            })
                            .collect();
                        let cues = vec![
                            Cue::new("callout", 0, 900).text(out.end.words()),
                            Cue::new("rank", 600, 400),
                        ];
                        let next = State {
                            stage: Stage::Pay,
                            kit: kit_settle_tie(&s.kit, &keys),
                            out: Some(out),
                            ..s.clone()
                        };
                        return (next, cues);
                    }
                    let cues = pay_cues(&out, s.o.pay_ms);
                    let next = State {
                        stage: Stage::Pay,
                        scores: s
                            .scores
                            .iter()
                            .zip(&out.gains)
                            .map(|(v, g)| v + g)
                            .collect(),
                        out: Some(out),
                        ..s.clone()
                    };
                    return (next, cues);
                }
                // The next roll, from the round's randomness, at its own moment.
                let d = [1 + rng.int(6) as i64, 1 + rng.int(6) as i64];
                let mut rolls = s.rolls.clone();
                rolls.push(d);
                let cues = roll_cues(d, s.o.roll_ms + GAP_MS, s.o.roll_ms);
                let next = State {
                    stage: Stage::Roll,
                    rolls,
                    ..s.clone()
                };
                (next, cues)
            }
            Stage::Pay => {
                let Some(out) = &s.out else {
                    return (s.clone(), Vec::new());
                };
                let mut history = s.history.clone();
                history.push(out.picks.clone());
                let mut outcomes = s.outcomes.clone();
                outcomes.push(out.totals.clone());
                let last = Some(Last {
                    totals: out.totals.clone(),
                    end: out.end,
                });
                let done = State {
                    stage: Stage::Done,
                    history: history.clone(),
                    outcomes: outcomes.clone(),
                    last: last.clone(),
                    ..s.clone()
                };
                if tie_round(s) {
                    return (done, Vec::new());
                }
                let round = s.round + 1;
                let fresh = State {
                    stage: Stage::Bet,
                    opened: false,
                    rolls: Vec::new(),
                    out: None,
                    last,
                    history,
                    outcomes,
                    pot: 0,
                    ..s.clone()
                };
                if i64::from(round) >= s.o.rounds {
                    // A tie for a paid place is played off: one more shooter among the tied seats.
                    let tied = tied_for_paid(&s.scores, paid_of(s.n) as usize);
                    if tied.is_empty() {
                        return (done, Vec::new());
                    }
                    let kit = kit_tie(&s.kit, &tied);
                    let next = State {
                        round: rounds_of(kit.shape),
                        kit,
                        ..fresh
                    };
                    return (
                        next,
                        vec![Cue::new("callout", 0, 900).text("TIED: ONE MORE SHOOTER")],
                    );
                }
                let mut next = State {
                    round,
                    kit: kit_round(&s.kit, round),
                    ..fresh
                };
                next.pot = out.carried + s.n as i64 * stake(&next);
                let callout = if weight(&next) > weight(s) {
                    Some("POT DOUBLES")
                } else if i64::from(round) == s.o.rounds - 1 {
                    Some("LAST ROUND")
                } else {
                    None
                };
                let cues = fit(
                    ante_cues(s.n, stake(&next), callout, &next.kit.landed),
                    s.o.bet_ms,
                );
                (next, cues)
            }
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let own = seat.filter(|&x| x < s.n);
        let mine = own.and_then(|x| s.kit.choice[x].clone());
        let totals = totals_of(&s.rolls);
        let op = s.kit.opened.as_ref().filter(|_| s.opened);
        let shown = matches!(s.stage, Stage::Pay | Stage::Done);
        let mut kit = kit_view(&s.kit, own, None);
        if s.o.marks == 0 {
            if let Json::Obj(map) = &mut kit {
                map.insert("marks".to_string(), Json::obj::<String>([]));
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
            ("rounds", Json::Int(s.o.rounds)),
            ("weight", Json::Int(weight(s))),
            ("ante", Json::Int(stake(s))),
            ("pot", Json::Int(s.pot)),
            ("rolled", Json::Int((s.pot - s.n as i64 * stake(s)).max(0))),
            (
                "choices",
                Json::Arr(
                    choices()
                        .iter()
                        .map(|c| {
                            Json::obj([
                                ("id", Json::from(c.id())),
                                ("kind", Json::from(c.kind_str())),
                                ("n", Json::Int(c.n)),
                                ("x", weight_json(*c)),
                                ("keys", Json::from(c.keys())),
                                ("label", Json::from(c.label())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "sealed",
                Json::arr(s.kit.choice.iter().map(Option::is_some)),
            ),
            ("mine", mine.clone().map_or(Json::Null, Json::from)),
            (
                "picks",
                op.map_or(Json::Null, |o| read::choices_json(&o.choice)),
            ),
            ("rolls", rolls_json(&s.rolls)),
            ("point", point_of(&totals).map_or(Json::Null, Json::Int)),
            (
                "end",
                end_of(&totals).map_or(Json::Null, |e| Json::from(e.as_str())),
            ),
            (
                "result",
                match (&s.out, shown) {
                    (Some(out), true) => Json::obj([
                        ("results", results_json(&out.results)),
                        ("gains", read::ints_json(&out.gains)),
                        ("pot", Json::Int(out.pot)),
                        ("split", Json::Int(out.split)),
                        ("carried", Json::Int(out.carried)),
                        ("lost", Json::Int(out.lost)),
                    ]),
                    _ => Json::Null,
                },
            ),
            ("last", s.last.as_ref().map_or(Json::Null, Last::to_json)),
            ("history", histories_json(&s.history)),
            ("outcomes", outcomes_json(&s.outcomes)),
            ("ifWin", Json::Int(if mine.is_some() { s.pot } else { 0 })),
            ("back", Json::Bool(true)),
            (
                "sparks",
                op.map_or(Json::Null, |o| read::ints_json(&o.backed)),
            ),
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
        Some(s.stage != Stage::Bet || seat >= s.n || kit_ready(&s.kit, seat))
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
            ("scores", read::ints_json(&s.scores)),
            ("pot", Json::Int(s.pot)),
            ("opened", Json::Bool(s.opened)),
            ("rolls", rolls_json(&s.rolls)),
            ("out", s.out.as_ref().map_or(Json::Null, Outcome::to_json)),
            ("last", s.last.as_ref().map_or(Json::Null, Last::to_json)),
            ("history", histories_json(&s.history)),
            ("outcomes", outcomes_json(&s.outcomes)),
            ("kit", s.kit.to_json(Keys::Millionths)),
        ])
    }
}

/// The sum of every seat's ante over the heat: the most the scores can add up to.
pub fn antes(o: &Options, seats: usize) -> i64 {
    let shape = shape_of(o.rounds as u32);
    (0..o.rounds as u32)
        .map(|r| {
            let w = if pot_weight(shape, r) > 1 {
                o.finish
            } else {
                1
            };
            o.ante * w * seats as i64
        })
        .sum()
}

/// `state_json` read back. None if the JSON is not a state this game writes, or holds amounts no
/// heat of these options could reach.
pub fn state_from_json(j: &Json) -> Option<State> {
    let o = configure(j.get("o")?).ok()?;
    let n = read::index(j, "n")?;
    if !(2..=8).contains(&n) {
        return None;
    }
    let s = State {
        n,
        round: u32::try_from(read::int(j, "round")?).ok()?,
        stage: match j.get("stage")?.as_str()? {
            "bet" => Stage::Bet,
            "open" => Stage::Open,
            "roll" => Stage::Roll,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        },
        scores: read::ints(j.get("scores")?)?,
        pot: read::int(j, "pot")?,
        opened: j.get("opened")?.as_bool()?,
        rolls: rolls_from(j.get("rolls")?)?,
        out: read::nullable(j.get("out")?, Outcome::from_json)?,
        last: read::nullable(j.get("last")?, |l| {
            Some(Last {
                totals: read::ints(l.get("totals")?)?,
                end: End::parse(l.get("end")?.as_str()?)?,
            })
        })?,
        history: read::lists(j.get("history")?, read::choices)?,
        outcomes: read::lists(j.get("outcomes")?, read::ints)?,
        kit: Kit::from_json(j.get("kit")?, n, Keys::Millionths)?,
        o,
    };
    let most = antes(&s.o, n);
    let sized = s.scores.len() == n
        && s.out.as_ref().is_none_or(|out| {
            out.picks.len() == n && out.results.len() == n && out.gains.len() == n
        });
    let bounded = (0..=most).contains(&s.pot)
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && s.out.as_ref().is_none_or(|out| {
            (0..=most).contains(&out.pot)
                && (0..=most).contains(&out.split)
                && (0..=most).contains(&out.carried)
                && (0..=most).contains(&out.lost)
                && out.gains.iter().all(|g| (0..=most).contains(g))
        })
        && s.kit.shape == shape_of(s.o.rounds as u32)
        && s.kit.cap == s.o.sparks;
    (sized && bounded && Craps.state_json(&s) == *j).then_some(s)
}
