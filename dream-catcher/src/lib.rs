//! Dream Catcher, ported from the app's `games/dream-catcher/src` (`game.ts`, `wheel.ts`). A money
//! wheel: every seat picks one number in secret, the picks turn over together, and the seats on
//! the number the wheel stops on split its prize. A multiplier pane spins the wheel again with
//! every prize multiplied; a prize nobody takes grows for the next spin.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod float;

use float::{Double, GOLDEN};
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const PITCH: &str = "Pick a number. The seats on the winning number split its prize.";
/// What the keyboard types for each number, by face index.
pub const KEYS: [&str; 6] = ["q", "w", "e", "a", "s", "d"];

/// A pane: a number (its index into `faces`) or a multiplier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Face(usize),
    Times(i64),
}

impl Pane {
    fn to_json(self) -> Json {
        match self {
            Pane::Face(f) => Json::obj([("face", Json::from(f))]),
            Pane::Times(t) => Json::obj([("times", Json::Int(t))]),
        }
    }

    fn from_json(j: &Json) -> Option<Pane> {
        match (j.get("face"), j.get("times")) {
            (Some(f), None) => Some(Pane::Face(usize::try_from(f.as_int()?).ok()?)),
            (None, Some(t)) => Some(Pane::Times(t.as_int()?)),
            _ => None,
        }
    }

    fn label(self, faces: &[i64]) -> String {
        match self {
            Pane::Face(f) => faces[f].to_string(),
            Pane::Times(t) => format!("x{t}"),
        }
    }
}

/// The panes in ring order, as the TypeScript's `layout` puts them: each kind's panes spread
/// evenly round the ring, at `i / count + ((kind * 0.618034) % 1) / count`, in doubles, ties by
/// kind.
pub fn layout(panes: &[i64], multis: &[i64]) -> Vec<Pane> {
    let kinds: Vec<(i64, Pane)> = panes
        .iter()
        .enumerate()
        .map(|(f, &n)| (n, Pane::Face(f)))
        .chain(multis.iter().map(|&t| (1, Pane::Times(t))))
        .collect();
    let mut slots: Vec<(Double, usize, Pane)> = Vec::new();
    for (kind, &(count, pane)) in kinds.iter().enumerate() {
        let count = count as u64;
        let offset = Double::int(kind as u64).times(GOLDEN).frac().over(count);
        for i in 0..count {
            slots.push((Double::int(i).over(count).plus(offset), kind, pane));
        }
    }
    slots.sort_by(|a, b| a.0.order(b.0).then(a.1.cmp(&b.1)));
    slots.into_iter().map(|(_, _, p)| p).collect()
}

/// A fraction as the chain carries it: its value in millionths, rounded half up, under `ppm`
/// (`docs/build/GAMES.md`, "A fraction in a view or a cue").
pub fn ppm(num: i64, den: i64) -> Json {
    if num % den == 0 {
        return Json::Int(num / den);
    }
    Json::obj([(
        "ppm",
        Json::Int((num * 2_000_000 + den).div_euclid(2 * den)),
    )])
}

/// `toLocaleString('en-US')` of a whole number.
fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contest {
    /// The seats on the number share its prize.
    Split,
    /// Only a seat with the number to itself is paid.
    Alone,
}

impl Contest {
    fn as_str(self) -> &'static str {
        match self {
            Contest::Split => "split",
            Contest::Alone => "alone",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub rounds: i64,
    pub faces: Vec<i64>,
    pub panes: Vec<i64>,
    pub multis: Vec<i64>,
    pub points: Vec<i64>,
    pub round_mult: Vec<i64>,
    pub max_chain: i64,
    pub contest: Contest,
    pub alone: i64,
    pub carry: bool,
    pub pick_ms: i64,
    pub spin_ms: i64,
    pub respin_ms: i64,
    pub pay_ms: i64,
}

const OPTION_KEYS: [&str; 14] = [
    "rounds",
    "faces",
    "panes",
    "multis",
    "points",
    "roundMult",
    "maxChain",
    "contest",
    "alone",
    "carry",
    "pickMs",
    "spinMs",
    "respinMs",
    "payMs",
];

fn given<'a>(o: &'a Json, key: &str) -> Option<&'a Json> {
    o.get(key).filter(|v| !v.is_null())
}

fn default_list(key: &str) -> Vec<i64> {
    match key {
        "faces" => vec![1, 2, 5, 10, 20, 40],
        "panes" => vec![9, 6, 3, 2, 1, 1],
        "points" => vec![100, 200, 400, 700, 1100, 1600],
        "roundMult" => vec![1, 1, 1, 1, 2, 2, 2, 2],
        _ => Vec::new(),
    }
}

fn whole_list(
    o: &Json,
    key: &str,
    min: i64,
    max: i64,
    length: Option<usize>,
) -> Result<Vec<i64>, String> {
    let fail = || {
        let n = length.map_or_else(|| "some".to_string(), |n| n.to_string());
        format!("{key} must be a list of {n} whole numbers from {min} to {max}")
    };
    let v = match given(o, key) {
        None => default_list(key),
        Some(v) => v
            .as_arr()
            .ok_or_else(fail)?
            .iter()
            .map(|x| x.as_int().filter(|x| (min..=max).contains(x)))
            .collect::<Option<Vec<i64>>>()
            .ok_or_else(fail)?,
    };
    if v.is_empty() || length.is_some_and(|n| v.len() != n) {
        return Err(fail());
    }
    Ok(v)
}

fn whole(o: &Json, key: &str, min: i64, max: i64, default: i64) -> Result<i64, String> {
    match given(o, key).map(Json::as_int) {
        None => Ok(default),
        Some(Some(v)) if (min..=max).contains(&v) => Ok(v),
        Some(_) => Err(format!("{key} must be a whole number from {min} to {max}")),
    }
}

/// Check a heat's options and fill in the defaults, with the TypeScript's messages.
pub fn configure(options: &Json) -> Result<Options, String> {
    let Some(map) = options.as_obj() else {
        return Err("options is an object".into());
    };
    if let Some(key) = map.keys().find(|k| !OPTION_KEYS.contains(&k.as_str())) {
        return Err(format!("unknown option {key}"));
    }
    let rounds = whole(options, "rounds", 1, 40, 8)?;
    let faces = whole_list(options, "faces", 1, 999, None)?;
    let mut unique = faces.clone();
    unique.sort_unstable();
    unique.dedup();
    if faces.len() < 2 || faces.len() > KEYS.len() || unique.len() != faces.len() {
        return Err(format!(
            "faces must be 2 to {} different numbers",
            KEYS.len()
        ));
    }
    let contest = match given(options, "contest") {
        None => Contest::Split,
        Some(c) => match c.as_str() {
            Some("split") => Contest::Split,
            Some("alone") => Contest::Alone,
            _ => return Err("contest must be one of split, alone".into()),
        },
    };
    // A list left out follows the round count: the second half of the spins count double.
    let round_mult = if options.get("roundMult").is_none() && rounds != 8 {
        (0..rounds)
            .map(|r| if rounds > 1 && 2 * r >= rounds { 2 } else { 1 })
            .collect()
    } else {
        whole_list(options, "roundMult", 1, 10, Some(rounds as usize))?
    };
    // Another set of faces without its own points pays each face 100 times its number.
    let points = if options.get("points").is_none() && options.get("faces").is_some() {
        faces.iter().map(|f| f * 100).collect()
    } else {
        whole_list(options, "points", 1, 1_000_000, Some(faces.len()))?
    };
    let multis = match options.get("multis") {
        None => vec![2, 3],
        Some(m) => m
            .as_arr()
            .filter(|m| m.len() <= 6)
            .and_then(|m| {
                m.iter()
                    .map(|x| x.as_int().filter(|x| (2..=10).contains(x)))
                    .collect::<Option<Vec<i64>>>()
            })
            .ok_or("multis must be up to 6 whole numbers from 2 to 10")?,
    };
    let carry = match given(options, "carry") {
        None => true,
        Some(c) => c.as_bool().ok_or("carry must be true or false")?,
    };
    Ok(Options {
        panes: whole_list(options, "panes", 1, 60, Some(faces.len()))?,
        rounds,
        faces,
        multis,
        points,
        round_mult,
        max_chain: whole(options, "maxChain", 0, 4, 2)?,
        contest,
        alone: whole(options, "alone", 100, 400, 100)?,
        carry,
        pick_ms: whole(options, "pickMs", 100, 60_000, 5000)?,
        spin_ms: whole(options, "spinMs", 0, 60_000, 3600)?,
        respin_ms: whole(options, "respinMs", 0, 60_000, 2400)?,
        pay_ms: whole(options, "payMs", 0, 60_000, 1600)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        let list = |v: &[i64]| Json::arr(v.iter().copied());
        Json::obj([
            ("rounds", Json::Int(self.rounds)),
            ("faces", list(&self.faces)),
            ("panes", list(&self.panes)),
            ("multis", list(&self.multis)),
            ("points", list(&self.points)),
            ("roundMult", list(&self.round_mult)),
            ("maxChain", Json::Int(self.max_chain)),
            ("contest", Json::from(self.contest.as_str())),
            ("alone", Json::Int(self.alone)),
            ("carry", Json::Bool(self.carry)),
            ("pickMs", Json::Int(self.pick_ms)),
            ("spinMs", Json::Int(self.spin_ms)),
            ("respinMs", Json::Int(self.respin_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pick,
    Spin,
    Pay,
    Done,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Pick => "pick",
            Stage::Spin => "spin",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "pick" => Stage::Pick,
            "spin" => Stage::Spin,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Award {
    pub seat: Seat,
    pub points: i64,
}

/// A finished spin, public to everyone. Faces are indexes into `faces`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpinRecord {
    pub round: i64,
    pub face: usize,
    /// The product of the multiplier stops before the number.
    pub chain: i64,
    pub prize: i64,
    pub picks: Vec<usize>,
    pub awards: Vec<Award>,
    /// Nobody took it and it was added to the number's next prize.
    pub carried: bool,
}

impl SpinRecord {
    fn to_json(&self) -> Json {
        Json::obj([
            ("round", Json::Int(self.round)),
            ("face", Json::from(self.face)),
            ("chain", Json::Int(self.chain)),
            ("prize", Json::Int(self.prize)),
            ("picks", Json::arr(self.picks.iter().copied())),
            (
                "awards",
                Json::Arr(
                    self.awards
                        .iter()
                        .map(|a| {
                            Json::obj([
                                ("seat", Json::from(a.seat)),
                                ("points", Json::Int(a.points)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("carried", Json::Bool(self.carried)),
        ])
    }

    fn from_json(j: &Json) -> Option<SpinRecord> {
        let idx = |x: &Json| usize::try_from(x.as_int()?).ok();
        Some(SpinRecord {
            round: j.get("round")?.as_int()?,
            face: idx(j.get("face")?)?,
            chain: j.get("chain")?.as_int()?,
            prize: j.get("prize")?.as_int()?,
            picks: j
                .get("picks")?
                .as_arr()?
                .iter()
                .map(idx)
                .collect::<Option<_>>()?,
            awards: j
                .get("awards")?
                .as_arr()?
                .iter()
                .map(|a| {
                    Some(Award {
                        seat: idx(a.get("seat")?)?,
                        points: a.get("points")?.as_int()?,
                    })
                })
                .collect::<Option<_>>()?,
            carried: j.get("carried")?.as_bool()?,
        })
    }
}

fn record_json(r: &Option<SpinRecord>) -> Json {
    r.as_ref().map_or(Json::Null, SpinRecord::to_json)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub seats: usize,
    pub wheel: Vec<Pane>,
    pub round: i64,
    pub stage: Stage,
    /// The face each seat is on. None until it picks.
    pub picks: Vec<Option<usize>>,
    /// Points added to each face's prize by spins nobody won.
    pub carried: Vec<i64>,
    /// The multiplier stops of this spin so far.
    pub chain: Vec<i64>,
    /// The pane of this spin's latest stop.
    pub stop: Option<usize>,
    pub scores: Vec<i64>,
    pub result: Option<SpinRecord>,
    pub last: Option<SpinRecord>,
    /// The face each earlier spin ended on.
    pub stops: Vec<usize>,
}

fn chain_of(s: &State) -> i64 {
    s.chain.iter().product()
}

fn target_of(face: i64) -> String {
    format!("num-{face}")
}

fn pick_type(face: i64) -> String {
    format!("pick-{face}")
}

/// What each face pays this spin, to share.
pub fn prizes(s: &State) -> Vec<i64> {
    let m = s.o.round_mult.get(s.round as usize).copied().unwrap_or(1);
    s.o.points
        .iter()
        .zip(&s.carried)
        .map(|(p, c)| (p + c) * m * chain_of(s))
        .collect()
}

/// What each seat on a number takes of `prize`.
pub fn shares(o: &Options, prize: i64, seats: &[Seat]) -> Vec<Award> {
    match seats {
        [] => Vec::new(),
        [seat] => vec![Award {
            seat: *seat,
            points: (prize * o.alone).div_euclid(100),
        }],
        _ if o.contest == Contest::Alone => Vec::new(),
        _ => {
            let points = prize.div_euclid(seats.len() as i64);
            if points > 0 {
                seats.iter().map(|&seat| Award { seat, points }).collect()
            } else {
                Vec::new()
            }
        }
    }
}

fn draw_stop(s: &State, chain: usize, rng: &mut Rng) -> usize {
    loop {
        let pane = rng.int(s.wheel.len() as u64) as usize;
        // Past the limit a multiplier pane is spun through, so the spin still ends on a number.
        if matches!(s.wheel[pane], Pane::Face(_)) || (chain as i64) < s.o.max_chain {
            return pane;
        }
    }
}

fn spin_cues(s: &State, pane: usize, from: i64, ms: i64) -> Vec<Cue> {
    let p = s.wheel[pane];
    let label = p.label(&s.o.faces);
    let settle = (ms / 4).min(500);
    let land = match p {
        Pane::Face(f) => target_of(s.o.faces[f]),
        Pane::Times(_) => format!("pane-{pane}"),
    };
    let mut cues = vec![
        Cue::new("spin", from, ms - settle)
            .target(format!("pane-{pane}"))
            .amount(pane as i64)
            .text(label.clone()),
        Cue::new("stop", from + ms - settle, settle)
            .target(land)
            .amount(pane as i64)
            .text(label),
    ];
    if let Pane::Times(t) = p {
        cues.push(
            Cue::new("multiply", from + ms - settle, settle)
                .amount(t)
                .text(format!("x{t}")),
        );
    }
    cues
}

/// The parts of one a house seat's chances are counted in.
pub const MIX_PARTS: i128 = 1024;

/// What a seat on a number takes, in 8,400ths of its prize, when `k` other seats are on it: the
/// whole prize times `alone` / 100 alone, else an equal part (nothing in the `alone` contest).
/// 8,400 is divisible by every count of seats from one to eight.
fn take(o: &Options, k: usize) -> i128 {
    match (k, o.contest) {
        (0, _) => 84 * i128::from(o.alone),
        (_, Contest::Alone) => 0,
        _ => 8_400 / (k as i128 + 1),
    }
}

/// The one-round equilibrium of the wheel: the chance, in [`MIX_PARTS`], that a seat picks each
/// number when every seat of the table picks with those chances and no seat gains by changing
/// them. A number's worth is its panes times its prize; a seat on it expects its worth times its
/// [`take`] over the binomial count of the others there. At the equilibrium every number picked
/// is worth the same, `level`, and a number worth less even alone is never picked. Found in whole
/// numbers: for a level, each number's chance is the most at which it is still worth the level
/// (a halving: its worth falls as its chance rises), and the level is the highest at which the
/// chances add up to at least one (a halving over the chance of the number worth most, whose
/// worth at that chance is the level). With x = q P the expected take
/// times P^(n - 1) is `sum C(n - 1, k) x^k (P - x)^(n - 1 - k) take(k)`, exact in i128 for every
/// table the game allows (a worth under 2^30).
pub fn equilibrium(s: &State) -> Vec<i128> {
    let o = &s.o;
    let m = s.seats.clamp(1, 8) - 1;
    let p = MIX_PARTS;
    let prize = prizes(s);
    let worth: Vec<i128> = (0..o.faces.len())
        .map(|f| i128::from(o.panes[f].max(0)) * i128::from(prize[f].max(0)))
        .collect();
    let choose = |n: usize, k: usize| -> i128 {
        (0..k).fold(1, |c, i| c * (n - i) as i128 / (i as i128 + 1))
    };
    let value = |f: usize, x: i128| -> i128 {
        let expect: i128 = (0..=m)
            .map(|k| choose(m, k) * x.pow(k as u32) * (p - x).pow((m - k) as u32) * take(o, k))
            .sum();
        worth[f] * expect
    };
    // The most chance at which a number is still worth `level`.
    let chance = |f: usize, level: i128| -> i128 {
        if value(f, 0) < level || worth[f] == 0 {
            return 0;
        }
        let (mut lo, mut hi) = (0, p);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if value(f, mid) >= level {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        if value(f, hi) >= level {
            hi
        } else {
            lo
        }
    };
    let total = |level: i128| -> i128 { (0..worth.len()).map(|f| chance(f, level)).sum() };
    // The level is what the number worth most is worth at its own chance, so halving over that
    // chance finds it in a few steps: the lower the level, the more the chances add up to.
    let Some(top) = (0..worth.len()).max_by_key(|&f| (worth[f], std::cmp::Reverse(f))) else {
        return Vec::new();
    };
    let (mut lo, mut hi) = (0, p);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if total(value(top, mid)) >= p {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let level = value(top, hi);
    (0..worth.len()).map(|f| chance(f, level)).collect()
}

/// The house seats' play since `lane/fair`: the one-round equilibrium of the wheel
/// ([`equilibrium`]), drawn by each house seat on its own from the chain's seed when the picks
/// open. A seat that knows it knows the chances and not the draws, and at those chances every
/// number it might pick is worth the same to it: there is nothing to read, and seven house seats
/// do not land together. It needs no memory of earlier spins (the prizes, carries and multipliers
/// it reads are in the state), where `dodge`, its play until then, read the last spin's picks and
/// the app's `dodge` the last three. It is the chain's own strategy, pinned by this crate's tests,
/// not by the TypeScript. Integer only: the draw is a whole number under the chances' sum.
pub fn house(s: &State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some() {
        return Vec::new();
    }
    let chances = equilibrium(s);
    let sum: i128 = chances.iter().sum();
    if sum <= 0 {
        return Vec::new();
    }
    let mut at = rng.int(sum as u64) as i128;
    for (f, &c) in chances.iter().enumerate() {
        if at < c {
            return vec![Action::new(&pick_type(s.o.faces[f]))];
        }
        at -= c;
    }
    Vec::new()
}

/// The app's `dodge` preset, the house seats' play until `lane/fair`, kept as a person's
/// strategy for the measurement (`chain/fair`): the SIM.md's
/// strongest preset (paid 35.3% where 25% is fair, `docs/games/reference/dream-catcher/SIM.md`).
/// It weighs each number by what it is worth (its chance times its prize) shared with the rivals
/// it expects there, and takes the best, with a draw of up to 15% either way on each number so
/// two seats reading the same table do not land together. The app remembers the last three spins;
/// the chain's state holds the last one, so the house remembers one. Before any spin it expects
/// the rivals to pick by worth. Integer only: the noise is a whole number from 850 to 1150 per
/// thousand, and the `alone` contest's `exp(-rivals)` is a table in millionths.
pub fn dodge(s: &State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some() {
        return Vec::new();
    }
    const EXP: [i128; 8] = [
        1_000_000, 367_879, 135_335, 49_787, 18_316, 6_738, 2_479, 912,
    ];
    let prize = prizes(s);
    let worth: Vec<i128> = (0..s.o.faces.len())
        .map(|f| i128::from(s.o.panes[f]) * i128::from(prize[f]))
        .collect();
    let total: i128 = worth.iter().sum();
    let rivals = s.seats.saturating_sub(1) as i128;
    // Each face's score as a fraction (numerator, denominator).
    let score = |f: usize, noise: i128| -> (i128, i128) {
        match &s.last {
            Some(last) => {
                let others = last
                    .picks
                    .iter()
                    .enumerate()
                    .filter(|&(k, &p)| k != seat && p == f)
                    .count();
                match s.o.contest {
                    Contest::Split => (worth[f] * noise, 1 + others as i128),
                    Contest::Alone => (worth[f] * noise * EXP[others.min(7)], 1_000_000),
                }
            }
            None => (worth[f] * total * noise, total + rivals * worth[f]),
        }
    };
    let mut best: Option<(usize, (i128, i128))> = None;
    for f in 0..s.o.faces.len() {
        let noise = 850 + rng.int(301) as i128;
        let (n, d) = score(f, noise);
        if best.is_none_or(|(_, (bn, bd))| n * bd > bn * d) {
            best = Some((f, (n, d)));
        }
    }
    best.map_or_else(Vec::new, |(f, _)| {
        vec![Action::new(&pick_type(s.o.faces[f]))]
    })
}

/// The state as `state_json` writes it, read back. None if it is not one.
pub fn state_from_json(j: &Json) -> Option<State> {
    let idx = |x: &Json| usize::try_from(x.as_int()?).ok();
    let ints = |key: &str| -> Option<Vec<i64>> {
        j.get(key)?.as_arr()?.iter().map(Json::as_int).collect()
    };
    let record = |key: &str| -> Option<Option<SpinRecord>> {
        match j.get(key)? {
            Json::Null => Some(None),
            r => Some(Some(SpinRecord::from_json(r)?)),
        }
    };
    let s = State {
        o: configure(j.get("o")?).ok()?,
        seats: idx(j.get("seats")?)?,
        wheel: j
            .get("wheel")?
            .as_arr()?
            .iter()
            .map(Pane::from_json)
            .collect::<Option<_>>()?,
        round: j.get("round")?.as_int()?,
        stage: Stage::parse(j.get("stage")?.as_str()?)?,
        picks: j
            .get("picks")?
            .as_arr()?
            .iter()
            .map(|p| match p {
                Json::Null => Some(None),
                p => idx(p).map(Some),
            })
            .collect::<Option<_>>()?,
        carried: ints("carried")?,
        chain: ints("chain")?,
        stop: match j.get("stop")? {
            Json::Null => None,
            p => Some(idx(p)?),
        },
        scores: ints("scores")?,
        result: record("result")?,
        last: record("last")?,
        stops: j
            .get("stops")?
            .as_arr()?
            .iter()
            .map(idx)
            .collect::<Option<_>>()?,
    };
    let fits = s.wheel == layout(&s.o.panes, &s.o.multis)
        && s.picks.iter().flatten().all(|&p| p < s.o.faces.len())
        && s.stop.is_none_or(|p| p < s.wheel.len());
    (fits && DreamCatcher.state_json(&s) == *j).then_some(s)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DreamCatcher;

impl GameModule for DreamCatcher {
    type State = State;

    fn id(&self) -> &'static str {
        "dream-catcher"
    }

    fn name(&self) -> &'static str {
        "Dream Catcher"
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
        Ok(State {
            seats: n,
            wheel: layout(&o.panes, &o.multis),
            round: 0,
            stage: Stage::Pick,
            picks: vec![None; n],
            carried: vec![0; o.faces.len()],
            chain: Vec::new(),
            stop: None,
            scores: vec![0; n],
            result: None,
            last: None,
            stops: Vec::new(),
            o,
        })
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let o = &s.o;
        let (id, kind, line, ms) = match s.stage {
            Stage::Pick => (
                "pick",
                PhaseKind::Act,
                "PICK A NUMBER".to_string(),
                o.pick_ms,
            ),
            Stage::Spin if !s.chain.is_empty() => (
                "spin",
                PhaseKind::Show,
                format!("PRIZES x{}", chain_of(s)),
                o.respin_ms,
            ),
            Stage::Spin => ("spin", PhaseKind::Show, "SPINNING".to_string(), o.spin_ms),
            Stage::Pay => {
                let line = match &s.result {
                    Some(r) => {
                        let n = o.faces[r.face];
                        match r.awards.as_slice() {
                            [] => format!("NOBODY WINS {n}"),
                            [a] => format!("{n} PAYS {}", grouped(a.points)),
                            [a, ..] => format!("{n} PAYS {} EACH", grouped(a.points)),
                        }
                    }
                    None => String::new(),
                };
                ("pay", PhaseKind::Show, line, o.pay_ms)
            }
            Stage::Done => ("over", PhaseKind::Show, "HEAT OVER".to_string(), 0),
        };
        PhaseSpec {
            id: id.into(),
            kind,
            line,
            ms,
            sealed: s.stage == Stage::Pick,
            round: s.round.min(o.rounds - 1) as u32,
            rounds: o.rounds as u32,
            multiplier: o.round_mult.get(s.round as usize).copied().unwrap_or(1),
            part: None,
            grace_ms: None,
        }
    }

    fn legal(&self, s: &State, _: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Pick {
            return Vec::new();
        }
        let pays = prizes(s);
        s.o.faces
            .iter()
            .enumerate()
            .map(|(f, &n)| ActionSpec {
                kind: pick_type(n),
                label: format!("Pick {n}: pays {} to share", grouped(pays[f])),
                keys: KEYS[f].into(),
                group: "Pick a number".into(),
                params: Vec::new(),
                targets: Some(vec![target_of(n)]),
                target_labels: None,
                blocked: None,
            })
            .collect()
    }

    fn apply(&self, s: &State, seat: Seat, a: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Pick {
            return Err(Refusal::new("not now"));
        }
        let Some(face) = s.o.faces.iter().position(|&n| pick_type(n) == a.kind) else {
            return Err(Refusal::new("no such number"));
        };
        if seat >= s.seats {
            return Err(Refusal::new("no such seat"));
        }
        let mut next = s.clone();
        next.picks[seat] = Some(face);
        Ok(next)
    }

    // The default lives in advance: a silent seat stays on the number it was on.
    fn idle(&self, _: &State, _: Seat) -> Vec<Action> {
        Vec::new()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        let faces = &s.o.faces;
        match s.stage {
            Stage::Pick => {
                // A seat that picked nothing stays where it was; on the first spin, the lowest.
                let picks: Vec<Option<usize>> = (0..s.seats)
                    .map(|seat| {
                        Some(s.picks[seat].unwrap_or_else(|| {
                            s.last
                                .as_ref()
                                .and_then(|l| l.picks.get(seat).copied())
                                .unwrap_or(0)
                        }))
                    })
                    .collect();
                let stop = draw_stop(s, 0, rng);
                let gap = (s.o.spin_ms / (4 * s.seats as i64)).min(70);
                let mut cues: Vec<Cue> = picks
                    .iter()
                    .enumerate()
                    .map(|(seat, p)| {
                        Cue::new("drop", seat as i64 * gap, 260)
                            .seat(seat)
                            .target(target_of(faces[p.unwrap_or(0)]))
                    })
                    .collect();
                cues.extend(spin_cues(s, stop, 0, s.o.spin_ms));
                (
                    State {
                        stage: Stage::Spin,
                        picks,
                        stop: Some(stop),
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Spin => {
                let Some(stop) = s.stop else {
                    return (s.clone(), Vec::new());
                };
                match s.wheel[stop] {
                    Pane::Times(t) => {
                        let mut chain = s.chain.clone();
                        chain.push(t);
                        let next = draw_stop(s, chain.len(), rng);
                        (
                            State {
                                chain,
                                stop: Some(next),
                                ..s.clone()
                            },
                            spin_cues(s, next, 0, s.o.respin_ms),
                        )
                    }
                    Pane::Face(face) => {
                        let prize = prizes(s)[face];
                        let picks: Vec<usize> = s.picks.iter().map(|p| p.unwrap_or(0)).collect();
                        let on: Vec<Seat> =
                            (0..picks.len()).filter(|&k| picks[k] == face).collect();
                        let awards = shares(&s.o, prize, &on);
                        let mut scores = s.scores.clone();
                        for a in &awards {
                            scores[a.seat] += a.points;
                        }
                        let unpaid = awards.is_empty() && s.o.carry;
                        let mut carried = s.carried.clone();
                        carried[face] = if unpaid {
                            carried[face] + s.o.points[face]
                        } else {
                            0
                        };
                        let target = target_of(faces[face]);
                        let mut cues: Vec<Cue> = awards
                            .iter()
                            .flat_map(|a| {
                                [
                                    Cue::new("win", 0, 600)
                                        .seat(a.seat)
                                        .amount(a.points)
                                        .data(Json::obj([("split", Json::from(awards.len()))])),
                                    Cue::new("score", 400, 500).seat(a.seat).amount(a.points),
                                ]
                            })
                            .collect();
                        if awards.is_empty() {
                            cues.push(
                                Cue::new(if unpaid { "carry" } else { "nobody" }, 0, 500)
                                    .target(target)
                                    .amount(prize),
                            );
                        } else {
                            cues.push(Cue::new("rank", 800, 400));
                        }
                        let record = SpinRecord {
                            round: s.round,
                            face,
                            chain: chain_of(s),
                            prize,
                            picks,
                            awards,
                            carried: unpaid,
                        };
                        (
                            State {
                                stage: Stage::Pay,
                                scores,
                                carried,
                                result: Some(record),
                                ..s.clone()
                            },
                            cues,
                        )
                    }
                }
            }
            Stage::Pay => {
                let round = s.round + 1;
                if round >= s.o.rounds {
                    return (
                        State {
                            stage: Stage::Done,
                            last: s.result.clone(),
                            ..s.clone()
                        },
                        Vec::new(),
                    );
                }
                let mut stops = s.stops.clone();
                stops.extend(s.result.as_ref().map(|r| r.face));
                let m = s.o.round_mult[round as usize];
                let mut cues = Vec::new();
                if Some(&m) != s.o.round_mult.get(s.round as usize) {
                    let text = match m {
                        2 => "Every prize is doubled".to_string(),
                        1 => "Prizes are back to normal".to_string(),
                        _ => format!("Every prize is times {m}"),
                    };
                    cues.push(Cue::new("callout", 0, 900).amount(m).text(text));
                }
                (
                    State {
                        round,
                        stage: Stage::Pick,
                        last: s.result.clone(),
                        result: None,
                        stops,
                        picks: vec![None; s.seats],
                        chain: Vec::new(),
                        stop: None,
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let o = &s.o;
        let secret = s.stage == Stage::Pick;
        let total: i64 = o.panes.iter().sum();
        let stop = s.stop.map_or(Json::Null, |pane| {
            let p = s.wheel[pane];
            let (face, times) = match p {
                Pane::Face(f) => (Json::from(f), Json::Null),
                Pane::Times(t) => (Json::Null, Json::Int(t)),
            };
            Json::obj([
                ("pane", Json::from(pane)),
                ("label", Json::from(p.label(&o.faces))),
                ("face", face),
                ("times", times),
            ])
        });
        Json::obj([
            ("stage", Json::from(s.stage.as_str())),
            ("faces", Json::arr(o.faces.iter().copied())),
            ("targets", Json::arr(o.faces.iter().map(|&n| target_of(n)))),
            ("keys", Json::arr(KEYS[..o.faces.len()].iter().copied())),
            (
                "wheel",
                Json::arr(s.wheel.iter().map(|p| p.label(&o.faces))),
            ),
            (
                "chance",
                Json::Arr(o.panes.iter().map(|&p| ppm(p, total)).collect()),
            ),
            ("contest", Json::from(o.contest.as_str())),
            ("alone", Json::Int(o.alone)),
            ("prize", Json::arr(prizes(s))),
            ("grown", Json::arr(s.carried.iter().map(|&c| c > 0))),
            ("chain", Json::Int(chain_of(s))),
            (
                "picks",
                Json::Arr(
                    s.picks
                        .iter()
                        .enumerate()
                        .map(|(i, p)| match p {
                            Some(p) if !secret || Some(i) == seat => Json::from(*p),
                            _ => Json::Null,
                        })
                        .collect(),
                ),
            ),
            ("ready", Json::arr(s.picks.iter().map(Option::is_some))),
            ("stop", stop),
            ("result", record_json(&s.result)),
            ("last", record_json(&s.last)),
            ("stops", Json::arr(s.stops.iter().copied())),
        ])
    }

    fn scores(&self, s: &State) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &State) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, _: usize) -> Option<u8> {
        Some(2)
    }

    fn ready(&self, s: &State, seat: Seat) -> Option<bool> {
        Some(s.stage == Stage::Pick && s.picks.get(seat).copied().flatten().is_some())
    }

    fn state_json(&self, s: &State) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("seats", Json::from(s.seats)),
            (
                "wheel",
                Json::Arr(s.wheel.iter().map(|p| p.to_json()).collect()),
            ),
            ("round", Json::Int(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            (
                "picks",
                Json::Arr(
                    s.picks
                        .iter()
                        .map(|p| p.map_or(Json::Null, Json::from))
                        .collect(),
                ),
            ),
            ("carried", Json::arr(s.carried.iter().copied())),
            ("chain", Json::arr(s.chain.iter().copied())),
            ("stop", s.stop.map_or(Json::Null, Json::from)),
            ("scores", Json::arr(s.scores.iter().copied())),
            ("result", record_json(&s.result)),
            ("last", record_json(&s.last)),
            ("stops", Json::arr(s.stops.iter().copied())),
        ])
    }
}
