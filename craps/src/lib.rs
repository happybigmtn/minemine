//! Social Craps, ported from the app's `games/craps/src` (`game.ts`, `rules.ts`). One roll is one
//! round: every seat puts a chip on a number, the dice are thrown, and the seats on the number
//! rolled split the pot. One seat alone on it takes the pot three times. A pot nobody won stays
//! for the next roll. Bets are open. The other boards and rule sets are the ones the app's
//! simulation compared these with (`docs/games/reference/craps/SIM.md`).
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod house;
pub mod jsnum;

use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

/// A chip is worth 100 points.
pub const CHIP: i64 = 100;
/// How many of the 36 rolls give each total.
pub const WAYS: [i64; 13] = [0, 0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1];
pub const PITCH: &str =
    "Winners split the pot. Alone on the winning spot, you take it three times.";

const KEYS: &[u8] = b"asdfghjklqw";
const NAMES: [&str; 13] = [
    "", "", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten", "Eleven",
    "Twelve",
];

/// `seven` is the shipped board; the others are the boards the simulation compared it with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Board {
    Seven,
    Five,
    Place,
    Nine,
    Wide,
    Pairs,
    Hilo,
}

const BOARDS: [(Board, &str); 7] = [
    (Board::Seven, "seven"),
    (Board::Five, "five"),
    (Board::Place, "place"),
    (Board::Nine, "nine"),
    (Board::Wide, "wide"),
    (Board::Pairs, "pairs"),
    (Board::Hilo, "hilo"),
];

impl Board {
    pub fn as_str(self) -> &'static str {
        BOARDS
            .iter()
            .find(|(b, _)| *b == self)
            .map_or("", |(_, s)| s)
    }

    pub fn parse(s: &str) -> Option<Board> {
        BOARDS.iter().find(|(_, n)| *n == s).map(|(b, _)| *b)
    }
}

/// A spot a seat can stand on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The action type that puts a chip on it, and its board target.
    pub id: String,
    pub label: String,
    /// The one key that puts a chip on it.
    pub key: String,
    pub totals: Vec<i64>,
    /// Rolls out of 36 that win it.
    pub ways: i64,
}

impl Spot {
    fn to_json(&self) -> Json {
        Json::obj([
            ("id", Json::from(&self.id)),
            ("label", Json::from(&self.label)),
            ("key", Json::from(&self.key)),
            ("totals", Json::arr(self.totals.iter().copied())),
            ("ways", Json::Int(self.ways)),
        ])
    }
}

fn board(spots: &[(&[i64], Option<&str>)]) -> Vec<Spot> {
    spots
        .iter()
        .enumerate()
        .map(|(i, (totals, label))| Spot {
            id: format!("n{}", totals[0]),
            label: label.map_or_else(|| totals[0].to_string(), str::to_string),
            key: (KEYS[i] as char).to_string(),
            totals: totals.to_vec(),
            ways: totals.iter().map(|&t| WAYS[t as usize]).sum(),
        })
        .collect()
}

/// The spots of a board, in order.
pub fn spots_of(b: Board) -> Vec<Spot> {
    let each = |totals: &[i64]| -> Vec<Spot> {
        let one: Vec<[i64; 1]> = totals.iter().map(|&t| [t]).collect();
        board(&one.iter().map(|t| (t.as_slice(), None)).collect::<Vec<_>>())
    };
    match b {
        Board::Seven => each(&[4, 5, 6, 7, 8, 9, 10]),
        Board::Five => each(&[5, 6, 7, 8, 9]),
        Board::Place => each(&[4, 5, 6, 8, 9, 10]),
        Board::Nine => board(&[
            (&[2, 3], Some("2 3")),
            (&[4], None),
            (&[5], None),
            (&[6], None),
            (&[7], None),
            (&[8], None),
            (&[9], None),
            (&[10], None),
            (&[11, 12], Some("11 12")),
        ]),
        Board::Wide => each(&[2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]),
        Board::Pairs => board(&[
            (&[4, 10], Some("4 10")),
            (&[5, 9], Some("5 9")),
            (&[6, 8], Some("6 8")),
            (&[7], None),
        ]),
        Board::Hilo => board(&[
            (&[2, 3, 4, 5, 6], Some("Low")),
            (&[7], None),
            (&[8, 9, 10, 11, 12], Some("High")),
        ]),
    }
}

pub fn total_name(total: i64) -> String {
    usize::try_from(total)
        .ok()
        .and_then(|t| NAMES.get(t))
        .filter(|n| !n.is_empty())
        .map_or_else(|| total.to_string(), |n| n.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrapsOptions {
    pub rolls: i64,
    /// Chips every seat puts in the pot each roll, each placed on a different spot.
    pub chips: i64,
    pub board: Board,
    /// Whether a pot nobody won stays for the next roll.
    pub carry: bool,
    /// What the pot is multiplied by when one seat alone wins it.
    pub solo: i64,
    /// Points every seat puts in the pot at each roll.
    pub antes: Vec<i64>,
    pub bet_ms: i64,
    pub throw_ms: i64,
    pub pay_ms: i64,
}

const OPTION_KEYS: [&str; 9] = [
    "rolls", "chips", "board", "carry", "solo", "antes", "betMs", "throwMs", "payMs",
];
const LIMITS: [(&str, i64, i64, i64); 6] = [
    ("rolls", 1, 40, 8),
    ("chips", 1, 3, 1),
    ("solo", 1, 5, 3),
    ("betMs", 100, 60_000, 6000),
    ("throwMs", 0, 60_000, 2000),
    ("payMs", 0, 60_000, 2200),
];

// The TypeScript reads `options[key] ?? DEFAULTS[key]`: null counts as left out.
fn given<'a>(o: &'a Json, key: &str) -> Option<&'a Json> {
    o.get(key).filter(|v| !v.is_null())
}

/// Check a heat's options and fill in the defaults, with the TypeScript's messages. Given its own
/// result it returns the same thing.
pub fn configure(options: &Json) -> Result<CrapsOptions, String> {
    let Some(map) = options.as_obj() else {
        return Err("options is an object".into());
    };
    if let Some(key) = map.keys().find(|k| !OPTION_KEYS.contains(&k.as_str())) {
        return Err(format!("unknown option {key}"));
    }
    let mut whole = [0i64; 6];
    for (i, (key, min, max, default)) in LIMITS.iter().enumerate() {
        whole[i] = match given(options, key).map(Json::as_int) {
            None => *default,
            Some(Some(v)) if (*min..=*max).contains(&v) => v,
            Some(_) => return Err(format!("{key} must be a whole number from {min} to {max}")),
        };
    }
    let [rolls, chips, solo, bet_ms, throw_ms, pay_ms] = whole;
    let names: Vec<&str> = BOARDS.iter().map(|(_, n)| *n).collect();
    let board = match given(options, "board") {
        None => Board::Seven,
        Some(b) => b
            .as_str()
            .and_then(Board::parse)
            .ok_or(format!("board must be one of {}", names.join(", ")))?,
    };
    let carry = match given(options, "carry") {
        None => true,
        Some(c) => c.as_bool().ok_or("carry must be true or false")?,
    };
    let antes = match given(options, "antes") {
        // Left out, every roll's ante is a quarter of a chip more than the last.
        None => (0..rolls).map(|i| CHIP + CHIP / 4 * i).collect(),
        Some(a) => a
            .as_arr()
            .filter(|a| a.len() as i64 == rolls)
            .and_then(|a| {
                a.iter()
                    .map(|x| x.as_int().filter(|x| (1..=100 * CHIP).contains(x)))
                    .collect::<Option<Vec<i64>>>()
            })
            .ok_or(format!(
                "antes must be one whole number from 1 to {} for each roll",
                100 * CHIP
            ))?,
    };
    Ok(CrapsOptions {
        rolls,
        chips,
        board,
        carry,
        solo,
        antes,
        bet_ms,
        throw_ms,
        pay_ms,
    })
}

impl CrapsOptions {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("rolls", Json::Int(self.rolls)),
            ("chips", Json::Int(self.chips)),
            ("solo", Json::Int(self.solo)),
            ("betMs", Json::Int(self.bet_ms)),
            ("throwMs", Json::Int(self.throw_ms)),
            ("payMs", Json::Int(self.pay_ms)),
            ("board", Json::from(self.board.as_str())),
            ("carry", Json::Bool(self.carry)),
            ("antes", Json::arr(self.antes.iter().copied())),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Bet,
    Throw,
    Pay,
    Done,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Bet => "bet",
            Stage::Throw => "throw",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "bet" => Stage::Bet,
            "throw" => Stage::Throw,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        })
    }
}

/// How one roll came out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub dice: [i64; 2],
    pub total: i64,
    /// The spot the total belongs to, or None when the board has none for it.
    pub spot: Option<String>,
    /// The pot in points, before `times`.
    pub pot: i64,
    pub winners: Vec<Seat>,
    /// What the pot was multiplied by: more than 1 when one seat alone won it.
    pub times: i64,
    /// Points each winner gained.
    pub each: i64,
    /// Nobody won it and it stays for the next roll.
    pub stays: bool,
}

impl Settlement {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("dice", Json::arr(self.dice)),
            ("total", Json::Int(self.total)),
            ("spot", Json::from(self.spot.clone())),
            ("pot", Json::Int(self.pot)),
            ("winners", Json::arr(self.winners.iter().copied())),
            ("times", Json::Int(self.times)),
            ("each", Json::Int(self.each)),
            ("stays", Json::Bool(self.stays)),
        ])
    }

    fn from_json(j: &Json) -> Option<Settlement> {
        Some(Settlement {
            dice: dice(j.get("dice")?)?,
            total: j.get("total")?.as_int()?,
            spot: match j.get("spot")? {
                Json::Null => None,
                s => Some(s.as_str()?.to_string()),
            },
            pot: j.get("pot")?.as_int()?,
            winners: j
                .get("winners")?
                .as_arr()?
                .iter()
                .map(|w| usize::try_from(w.as_int()?).ok())
                .collect::<Option<_>>()?,
            times: j.get("times")?.as_int()?,
            each: j.get("each")?.as_int()?,
            stays: j.get("stays")?.as_bool()?,
        })
    }
}

fn dice(j: &Json) -> Option<[i64; 2]> {
    match j.as_arr()? {
        [a, b] => Some([a.as_int()?, b.as_int()?]),
        _ => None,
    }
}

fn dice_json(d: &Option<[i64; 2]>) -> Json {
    d.map_or(Json::Null, Json::arr)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrapsState {
    pub o: CrapsOptions,
    pub n: usize,
    pub spots: Vec<Spot>,
    pub roll: i64,
    pub stage: Stage,
    /// Chips each seat has still to place this roll.
    pub left: Vec<i64>,
    /// Whether a seat has a chip on a spot, by spot and seat.
    pub on: Vec<Vec<bool>>,
    /// Points left in the pot from rolls nobody won.
    pub kept: i64,
    pub scores: Vec<i64>,
    /// The roll just thrown.
    pub last: Option<Settlement>,
    /// The dice of the roll before it.
    pub dice: Option<[i64; 2]>,
}

/// The pot this roll is played for: every seat's ante for each chip it places, and what stayed.
pub fn pot(s: &CrapsState) -> i64 {
    let ante = s.o.antes.get(s.roll as usize).copied().unwrap_or(0);
    s.kept + s.n as i64 * s.o.chips * ante
}

/// What the pay phase says: the number, and who took the pot.
fn call(out: &Settlement) -> String {
    let name = total_name(out.total).to_uppercase();
    match out.winners.len() {
        0 if out.stays => format!("{name}! THE POT STAYS"),
        0 => format!("{name}! NOBODY ON IT"),
        1 if out.times > 1 => format!("{name}! ALONE: POT x{}", out.times),
        1 => format!("{name}! ALONE ON IT"),
        n => format!("{name}! {n} SPLIT THE POT"),
    }
}

/// Why `seat` cannot put a chip on spot `i` now, or None when it can.
pub fn shut(s: &CrapsState, seat: Seat, i: usize) -> Option<&'static str> {
    if s.stage != Stage::Bet {
        return Some("not now");
    }
    if s.left.get(seat).copied().unwrap_or(0) < 1 {
        return Some(if s.o.chips == 1 {
            "your chip is down"
        } else {
            "your chips are down"
        });
    }
    if s.on[i].get(seat).copied().unwrap_or(false) {
        return Some("your chip is on it");
    }
    None
}

/// A fraction as the chain carries it: its value in millionths, rounded half up, under `ppm`.
/// The chain's JSON holds whole numbers only; the TypeScript's float `num / den` is compared in
/// this form (`chain/conformance/gen/gen.ts`, `canon`) and the client's seam turns it back.
pub fn ppm(num: i64, den: i64) -> Json {
    if num % den == 0 {
        return Json::Int(num / den);
    }
    Json::obj([(
        "ppm",
        Json::Int((num * 2_000_000 + den).div_euclid(2 * den)),
    )])
}

fn throw_dice(s: &CrapsState, rng: &mut Rng) -> Settlement {
    let dice = [1 + rng.int(6) as i64, 1 + rng.int(6) as i64];
    let total = dice[0] + dice[1];
    let w = s.spots.iter().position(|x| x.totals.contains(&total));
    let winners: Vec<Seat> = w.map_or_else(Vec::new, |w| {
        (0..s.n).filter(|&seat| s.on[w][seat]).collect()
    });
    let times = if winners.len() == 1 { s.o.solo } else { 1 };
    let pot = pot(s);
    Settlement {
        dice,
        total,
        spot: w.map(|w| s.spots[w].id.clone()),
        pot,
        each: if winners.is_empty() {
            0
        } else {
            (pot * times).div_euclid(winners.len() as i64)
        },
        stays: winners.is_empty() && s.o.carry && s.roll + 1 < s.o.rolls,
        winners,
        times,
    }
}

/// The state as `state_json` writes it, read back. None if it is not one.
pub fn state_from_json(j: &Json) -> Option<CrapsState> {
    let o = configure(j.get("o")?).ok()?;
    let ints = |key: &str| -> Option<Vec<i64>> {
        j.get(key)?.as_arr()?.iter().map(Json::as_int).collect()
    };
    let s = CrapsState {
        spots: spots_of(o.board),
        n: usize::try_from(j.get("n")?.as_int()?).ok()?,
        roll: j.get("roll")?.as_int()?,
        stage: Stage::parse(j.get("stage")?.as_str()?)?,
        left: ints("left")?,
        on: j
            .get("on")?
            .as_arr()?
            .iter()
            .map(|row| row.as_arr()?.iter().map(Json::as_bool).collect())
            .collect::<Option<_>>()?,
        kept: j.get("kept")?.as_int()?,
        scores: ints("scores")?,
        last: match j.get("last")? {
            Json::Null => None,
            l => Some(Settlement::from_json(l)?),
        },
        dice: match j.get("dice")? {
            Json::Null => None,
            d => Some(dice(d)?),
        },
        o,
    };
    (Craps.state_json(&s) == *j).then_some(s)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Craps;

impl GameModule for Craps {
    type State = CrapsState;

    fn id(&self) -> &'static str {
        "craps"
    }

    fn name(&self) -> &'static str {
        "Social Craps"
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

    fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<CrapsState, String> {
        let o = configure(&config.options)?;
        let n = config.seats;
        let spots = spots_of(o.board);
        Ok(CrapsState {
            n,
            roll: 0,
            stage: Stage::Bet,
            left: vec![o.chips; n],
            on: vec![vec![false; n]; spots.len()],
            spots,
            kept: 0,
            scores: vec![0; n],
            last: None,
            dice: None,
            o,
        })
    }

    fn phase(&self, s: &CrapsState) -> PhaseSpec {
        let (id, kind, ms, line) = match s.stage {
            Stage::Bet => (
                "bet",
                PhaseKind::Act,
                s.o.bet_ms,
                "PICK A NUMBER".to_string(),
            ),
            Stage::Throw => (
                "throw",
                PhaseKind::Show,
                s.o.throw_ms,
                "DICE OUT".to_string(),
            ),
            _ => (
                "pay",
                PhaseKind::Show,
                s.o.pay_ms,
                s.last.as_ref().map_or_else(|| "PAY".to_string(), call),
            ),
        };
        PhaseSpec {
            id: id.into(),
            kind,
            line,
            ms,
            sealed: false,
            round: s.roll as u32,
            rounds: s.o.rolls as u32,
            multiplier: 1,
            part: None,
            grace_ms: None,
        }
    }

    fn legal(&self, s: &CrapsState, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Bet {
            return Vec::new();
        }
        s.spots
            .iter()
            .enumerate()
            .map(|(i, spot)| ActionSpec {
                kind: spot.id.clone(),
                label: format!("Chip on {}", spot.label),
                keys: spot.key.clone(),
                group: "Numbers".into(),
                params: Vec::new(),
                targets: Some(vec![spot.id.clone()]),
                target_labels: None,
                blocked: shut(s, seat, i).map(str::to_string),
            })
            .collect()
    }

    fn apply(
        &self,
        s: &CrapsState,
        seat: Seat,
        action: &Action,
        _ms_in: i64,
    ) -> Result<CrapsState, Refusal> {
        let Some(i) = s.spots.iter().position(|x| x.id == action.kind) else {
            return Err(Refusal::new("unknown action"));
        };
        if seat >= s.n {
            return Err(Refusal::new("no such seat"));
        }
        if let Some(why) = shut(s, seat, i) {
            return Err(Refusal::new(why));
        }
        let mut next = s.clone();
        next.left[seat] -= 1;
        next.on[i][seat] = true;
        Ok(next)
    }

    fn idle(&self, _: &CrapsState, _: Seat) -> Vec<Action> {
        Vec::new()
    }

    fn advance(&self, s: &CrapsState, rng: &mut Rng) -> (CrapsState, Vec<Cue>) {
        match s.stage {
            Stage::Bet => {
                let out = throw_dice(s, rng);
                // `Math.round(throwMs * 0.7)`, with the TypeScript's float product.
                let air = jsnum::round(jsnum::mul(s.o.throw_ms, jsnum::POINT_SEVEN));
                let mut land = Cue::new("land", air, s.o.throw_ms - air).amount(out.total);
                if let Some(spot) = &out.spot {
                    land = land.target(spot.clone());
                }
                let dice = Json::obj([("dice", Json::arr(out.dice))]);
                let cues = vec![
                    Cue::new("throw", 0, air).data(dice.clone()),
                    land.data(dice),
                ];
                (
                    CrapsState {
                        stage: Stage::Throw,
                        last: Some(out),
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Throw => {
                let Some(out) = s.last.clone() else {
                    return (s.clone(), Vec::new());
                };
                let mut cues = Vec::new();
                if out.stays {
                    cues.push(Cue::new("stays", 0, 900).amount(out.pot));
                }
                let spot = out.spot.clone().unwrap_or_default();
                for &seat in &out.winners {
                    let text = if out.times > 1 {
                        format!("Alone on it: pot x{}", out.times)
                    } else if out.winners.len() > 1 {
                        format!("{} split the pot", out.winners.len())
                    } else {
                        "Alone on it".to_string()
                    };
                    let size = ppm(out.each.min(24 * CHIP), 24 * CHIP);
                    cues.push(
                        Cue::new("win", 200, 1400)
                            .seat(seat)
                            .target(spot.clone())
                            .amount(out.each)
                            .text(text)
                            .data(Json::obj([("size", size)])),
                    );
                    cues.push(Cue::new("score", 700, 600).seat(seat).amount(out.each));
                }
                cues.push(Cue::new("rank", 1200, 400));
                let scores = s
                    .scores
                    .iter()
                    .enumerate()
                    .map(|(seat, x)| {
                        x + if out.winners.contains(&seat) {
                            out.each
                        } else {
                            0
                        }
                    })
                    .collect();
                (
                    CrapsState {
                        stage: Stage::Pay,
                        scores,
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Pay => {
                if s.roll + 1 >= s.o.rolls {
                    return (
                        CrapsState {
                            stage: Stage::Done,
                            ..s.clone()
                        },
                        Vec::new(),
                    );
                }
                let last = s.last.as_ref();
                (
                    CrapsState {
                        stage: Stage::Bet,
                        roll: s.roll + 1,
                        kept: last.filter(|l| l.stays).map_or(0, |l| l.pot),
                        left: vec![s.o.chips; s.n],
                        on: vec![vec![false; s.n]; s.spots.len()],
                        last: None,
                        dice: last.map(|l| l.dice),
                        ..s.clone()
                    },
                    Vec::new(),
                )
            }
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &CrapsState, seat: Option<Seat>) -> Json {
        let mine = seat.filter(|&k| k < s.n);
        let shown = matches!(s.stage, Stage::Pay | Stage::Done);
        let dice = if s.stage == Stage::Throw {
            s.dice
        } else {
            s.last.as_ref().map(|l| l.dice).or(s.dice)
        };
        Json::obj([
            ("roll", Json::Int(s.roll)),
            ("rolls", Json::Int(s.o.rolls)),
            ("stage", Json::from(s.stage.as_str())),
            ("solo", Json::Int(s.o.solo)),
            ("chips", Json::Int(s.o.chips)),
            ("pot", Json::Int(pot(s))),
            ("stayed", Json::Int(s.kept)),
            (
                "spots",
                Json::Arr(
                    s.spots
                        .iter()
                        .map(|x| {
                            Json::obj([
                                ("id", Json::from(&x.id)),
                                ("label", Json::from(&x.label)),
                                ("key", Json::from(&x.key)),
                                ("ways", Json::Int(x.ways)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "on",
                Json::Arr(
                    s.on.iter()
                        .map(|row| Json::arr((0..row.len()).filter(|&k| row[k])))
                        .collect(),
                ),
            ),
            (
                "me",
                mine.map_or(Json::Null, |k| {
                    Json::obj([
                        ("left", Json::Int(s.left[k])),
                        ("on", Json::arr(s.on.iter().map(|row| row[k]))),
                    ])
                }),
            ),
            (
                "last",
                if shown {
                    s.last.as_ref().map_or(Json::Null, Settlement::to_json)
                } else {
                    Json::Null
                },
            ),
            ("dice", dice_json(&dice)),
        ])
    }

    fn scores(&self, s: &CrapsState) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &CrapsState) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, _: usize) -> Option<u8> {
        Some(2)
    }

    fn ready(&self, s: &CrapsState, seat: Seat) -> Option<bool> {
        Some(s.stage != Stage::Bet || s.left.get(seat).copied().unwrap_or(0) < 1)
    }

    fn state_json(&self, s: &CrapsState) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("n", Json::from(s.n)),
            (
                "spots",
                Json::Arr(s.spots.iter().map(Spot::to_json).collect()),
            ),
            ("roll", Json::Int(s.roll)),
            ("stage", Json::from(s.stage.as_str())),
            ("left", Json::arr(s.left.iter().copied())),
            (
                "on",
                Json::Arr(
                    s.on.iter()
                        .map(|row| Json::arr(row.iter().copied()))
                        .collect(),
                ),
            ),
            ("kept", Json::Int(s.kept)),
            ("scores", Json::arr(s.scores.iter().copied())),
            (
                "last",
                s.last.as_ref().map_or(Json::Null, Settlement::to_json),
            ),
            ("dice", dice_json(&s.dice)),
        ])
    }
}
