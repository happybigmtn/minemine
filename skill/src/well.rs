//! The Well (`docs/games/next/the-well.md`; `app/games/the-well/src`). Every seat holds the same
//! buckets, 1 to 7, in the open, and uses each once. Every round every seat puts the same ante in
//! the pot and seals one bucket: its ask. Once the seals open the water is drawn, 0 to 20, and
//! poured from the smallest ask up: a level drinks in full while the well can fill every seat on
//! it, the first level it cannot fill shares what is left, and bigger asks get nothing. The seats
//! that drank split the pot by measures drunk. Six rounds, 2, 2 and 2; the finish doubles the pot.
//! No sparks. A tie for a paid place is played off in one more pour, every bucket in hand.
//!
//! A share at the short level can be half a measure, so a part is a measure times the number of
//! seats on the short level: whole numbers only, the same split.
//!
//! [`WellWith`] takes a rule mutation as a parameter so the differential test can show that the
//! recorded heats catch each one (`chain/conformance/tests/heats.rs`). The table is [`Well`], with
//! none: every mutation branch is a comparison of a constant, folded away.
use crate::kit::{
    can_take, kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_ready, kit_round,
    kit_settle_tie, kit_tie, kit_view, part_of, rounds_of, shape_of, tied_for_paid, Keys, Kit,
    Part,
};
use crate::read;
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const ID: &str = "skill-the-well";
pub const PITCH: &str = "Seven buckets, each used once. Small asks drink first. When the well runs short, bigger asks get nothing.";
/// The action of a seat that spills its biggest bucket: spent, and poured nowhere. What is played
/// for a seat that seals and never reveals.
pub const SPILL: &str = "spill";
/// The most seats at a table.
pub const MAX_SEATS: usize = 6;
const TIE_LINE: &str = "TIED: ONE MORE POUR";
/// One key a bucket along the home row.
const KEYS: &str = "asdfghjkl";

/// Rule mutations the differential test must catch. Never used by the table.
pub mod mutant {
    pub const NONE: u8 = 0;
    /// Every share rounded up instead of down.
    pub const ROUND_UP: u8 = 1;
    /// The level that runs short gets nothing.
    pub const SHORT_GETS_NOTHING: u8 = 2;
    /// The water drawn one higher.
    pub const WATER_PLUS_ONE: u8 = 3;
    /// Drinkers share evenly, one part each.
    pub const EVEN_SHARES: u8 = 4;
    /// A seat that chose nothing asks with its biggest bucket.
    pub const IDLE_BIGGEST: u8 = 5;
    /// The finish's weight ignored.
    pub const NO_FINISH: u8 = 6;
    /// The tie round's order left unset.
    pub const NO_TIE_ORDER: u8 = 7;
    /// What the last round leaves rolls on instead of being lost.
    pub const ROLL_AFTER_LAST: u8 = 8;
    /// A spilled bucket poured as an ask.
    pub const SPILL_POURED: u8 = 9;
    /// A spill spends the smallest bucket, not the biggest.
    pub const SPILL_SPENDS_SMALLEST: u8 = 10;
    pub const ALL: [u8; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
}

/// The key and action type of an ask: `a3` asks with the 3.
pub fn ask_key(bucket: i64) -> String {
    format!("a{bucket}")
}

/// A bucket read from its key: `a` and one digit from 1 to 9.
pub fn bucket_of(key: Option<&str>) -> Option<i64> {
    let key = key?.as_bytes();
    (key.len() == 2 && key[0] == b'a' && (b'1'..=b'9').contains(&key[1]))
        .then(|| i64::from(key[1] - b'0'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub ante: i64,
    /// The biggest bucket: a hand is 1 to `top`.
    pub top: i64,
    /// Rounds in a heat, at most `top`.
    pub rounds: i64,
    /// The water is a whole number from `lo` to `hi`, each as likely.
    pub lo: i64,
    pub hi: i64,
    /// What the finish multiplies the pot by.
    pub finish: i64,
    pub ask_ms: i64,
    pub pour_ms: i64,
    pub pay_ms: i64,
}

/// Check a heat's options and fill in the defaults, as the TypeScript's `configure` does.
pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(
        o,
        &[
            "ante", "top", "rounds", "lo", "hi", "finish", "askMs", "pourMs", "payMs",
        ],
    )?;
    let top = read::option(o, "top", 2, 9, 7)?;
    let lo = read::option(o, "lo", 0, 100, 0)?;
    Ok(Options {
        ante: read::option(o, "ante", 1, 100_000, 100)?,
        top,
        rounds: read::option(o, "rounds", 1, top, 6)?,
        lo,
        hi: read::option(o, "hi", lo, 100, 20)?,
        finish: read::option(o, "finish", 1, 5, 2)?,
        ask_ms: read::option(o, "askMs", 100, 60_000, 12_000)?,
        pour_ms: read::option(o, "pourMs", 0, 60_000, 6000)?,
        pay_ms: read::option(o, "payMs", 0, 60_000, 3000)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("ante", Json::Int(self.ante)),
            ("top", Json::Int(self.top)),
            ("rounds", Json::Int(self.rounds)),
            ("lo", Json::Int(self.lo)),
            ("hi", Json::Int(self.hi)),
            ("finish", Json::Int(self.finish)),
            ("askMs", Json::Int(self.ask_ms)),
            ("pourMs", Json::Int(self.pour_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

/// A pour of the water over the asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poured {
    /// Each seat's parts of the pot: measures drunk, times `scale`.
    pub parts: Vec<i64>,
    /// The number of seats on the short level, or 1.
    pub scale: i64,
    /// The first level that did not drink in full.
    pub dry_at: Option<i64>,
    /// Water left after the pour.
    pub left: i64,
}

/// Pour `water` over the asks (None: the seat asks nothing). From the smallest level up, a level
/// drinks in full if the well holds its ask for every seat on it. The first level it cannot fill
/// shares what is left evenly; bigger asks get nothing.
pub fn pour(asks: &[Option<i64>], water: i64) -> Poured {
    pour_with::<{ mutant::NONE }>(asks, water)
}

fn pour_with<const M: u8>(asks: &[Option<i64>], water: i64) -> Poured {
    let mut levels: Vec<i64> = asks.iter().flatten().copied().collect();
    levels.sort_unstable();
    levels.dedup();
    let on = |level: i64| asks.iter().filter(|a| **a == Some(level)).count() as i64;
    let mut left = water;
    let mut short = None;
    let mut short_left = 0;
    for level in levels {
        if left < level * on(level) {
            short = Some(level);
            short_left = left;
            left = 0;
            break;
        }
        left -= level * on(level);
    }
    let scale = short.map_or(1, on);
    let parts = asks
        .iter()
        .map(|a| match (*a, short) {
            (None, _) => 0,
            (Some(a), None) => a * scale,
            (Some(a), Some(s)) if a < s => a * scale,
            (Some(a), Some(s)) if a == s && M != mutant::SHORT_GETS_NOTHING => short_left,
            _ => 0,
        })
        .map(|p| {
            if M == mutant::EVEN_SHARES {
                p.min(1)
            } else {
                p
            }
        })
        .collect();
    Poured {
        parts,
        scale,
        dry_at: short,
        left,
    }
}

/// Split `pot` by parts, each `floor(pot × parts / all parts)`; returns the gains and what stays.
pub fn split(pot: i64, parts: &[i64]) -> (Vec<i64>, i64) {
    split_with::<{ mutant::NONE }>(pot, parts)
}

fn split_with<const M: u8>(pot: i64, parts: &[i64]) -> (Vec<i64>, i64) {
    let all: i64 = parts.iter().sum();
    let gains: Vec<i64> = parts
        .iter()
        .map(|&p| {
            if all <= 0 {
                return 0;
            }
            let (n, d) = (i128::from(pot) * i128::from(p), i128::from(all));
            // At most the pot, so it fits.
            (if M == mutant::ROUND_UP {
                (n + d - 1) / d
            } else {
                n / d
            }) as i64
        })
        .collect();
    let rest = pot - gains.iter().sum::<i64>();
    (gains, rest)
}

/// One round's pour, public from the pour on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pour {
    pub round: u32,
    pub water: i64,
    /// The bucket each seat gave up: its ask, or its biggest when it spilled. None: not in it.
    pub spent: Vec<Option<i64>>,
    /// What each seat asked for, as poured. None: it spilled, or is not in this round.
    pub asks: Vec<Option<i64>>,
    pub poured: Poured,
    pub pot: i64,
    pub gains: Vec<i64>,
    pub rolled: i64,
    pub lost: i64,
}

fn opt_ints_json(v: &[Option<i64>]) -> Json {
    Json::Arr(v.iter().map(|x| x.map_or(Json::Null, Json::Int)).collect())
}

fn opt_ints(j: &Json) -> Option<Vec<Option<i64>>> {
    read::lists(j, |x| read::nullable(x, Json::as_int))
}

impl Pour {
    fn to_json(&self) -> Json {
        Json::obj([
            ("round", Json::from(self.round)),
            ("water", Json::Int(self.water)),
            ("spent", opt_ints_json(&self.spent)),
            ("asks", opt_ints_json(&self.asks)),
            ("parts", read::ints_json(&self.poured.parts)),
            ("scale", Json::Int(self.poured.scale)),
            ("dryAt", self.poured.dry_at.map_or(Json::Null, Json::Int)),
            ("left", Json::Int(self.poured.left)),
            ("pot", Json::Int(self.pot)),
            ("gains", read::ints_json(&self.gains)),
            ("rolled", Json::Int(self.rolled)),
            ("lost", Json::Int(self.lost)),
        ])
    }

    fn from_json(j: &Json) -> Option<Pour> {
        Some(Pour {
            round: u32::try_from(read::int(j, "round")?).ok()?,
            water: read::int(j, "water")?,
            spent: opt_ints(j.get("spent")?)?,
            asks: opt_ints(j.get("asks")?)?,
            poured: Poured {
                parts: read::ints(j.get("parts")?)?,
                scale: read::int(j, "scale")?,
                dry_at: read::nullable(j.get("dryAt")?, Json::as_int)?,
                left: read::int(j, "left")?,
            },
            pot: read::int(j, "pot")?,
            gains: read::ints(j.get("gains")?)?,
            rolled: read::int(j, "rolled")?,
            lost: read::int(j, "lost")?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Ask,
    Pour,
    Pay,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Ask => "ask",
            Stage::Pour => "pour",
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
    /// The buckets each seat has used, in round order (the tie round's is not kept).
    pub used: Vec<Vec<i64>>,
    pub scores: Vec<i64>,
    pub pot: i64,
    /// This round's pour, from the pour on.
    pub pour: Option<Pour>,
    /// Every earlier round's pour, oldest first.
    pub history: Vec<Pour>,
    pub kit: Kit,
}

/// The Well has no sparks: the kit with nothing held, landed or lost.
fn calm(mut k: Kit) -> Kit {
    let n = k.held.len();
    k.held = vec![0; n];
    k.landed = vec![0; n];
    k.lost = vec![0; n];
    k
}

fn tie_round(s: &State) -> bool {
    s.kit.tie.is_some()
}

fn weight_of<const M: u8>(s: &State, round: u32) -> i64 {
    if tie_round(s) {
        0
    } else if part_of(s.kit.shape, round) == Part::Finish && M != mutant::NO_FINISH {
        s.o.finish
    } else {
        1
    }
}

/// What every seat puts in this round: the ante, times the finish's weight; nothing in the tie.
pub fn stake(s: &State) -> i64 {
    stake_with::<{ mutant::NONE }>(s)
}

fn stake_with<const M: u8>(s: &State) -> i64 {
    s.o.ante * weight_of::<M>(s, s.round)
}

/// A seat's buckets left, ascending. In the tie round the tied seats hold every bucket afresh.
pub fn hand_of(s: &State, seat: Seat) -> Vec<i64> {
    match &s.kit.tie {
        Some(tie) if tie.contains(&seat) => (1..=s.o.top).collect(),
        Some(_) => Vec::new(),
        None => (1..=s.o.top)
            .filter(|b| s.used.get(seat).is_some_and(|u| !u.contains(b)))
            .collect(),
    }
}

/// How many places a table of `seats` pays.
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

fn pour_cues(p: &Pour, phase_ms: i64) -> Vec<Cue> {
    let mut cues: Vec<Cue> = p
        .spent
        .iter()
        .enumerate()
        .filter_map(|(seat, b)| {
            let b = (*b)?;
            let target = if p.asks[seat].is_none() {
                "spill".to_string()
            } else {
                format!("bucket{b}")
            };
            Some(
                Cue::new("reach", seat as i64 * 150, 300)
                    .seat(seat)
                    .target(target),
            )
        })
        .collect();
    cues.push(
        Cue::new("result", (phase_ms - 1).min(5200).max(0), 800)
            .target("well")
            .amount(p.water),
    );
    cues
}

fn pay_cues(p: &Pour) -> Vec<Cue> {
    let mut cues = Vec::new();
    if p.gains.iter().all(|&g| g == 0) {
        cues.push(
            Cue::new("carry", 0, 700)
                .target("pot")
                .amount(p.rolled + p.lost),
        );
    }
    for (seat, &g) in p.gains.iter().enumerate() {
        if g > 0 {
            cues.push(
                Cue::new("win", 60 + seat as i64 * 30, 600)
                    .seat(seat)
                    .amount(g)
                    .target("pot"),
            );
        }
    }
    for (seat, &g) in p.gains.iter().enumerate() {
        if g > 0 {
            cues.push(Cue::new("score", 700, 500).seat(seat).amount(g));
        }
    }
    cues.push(Cue::new("rank", 1200, 400));
    cues
}

fn ante_cues(n: usize, amount: i64) -> Vec<Cue> {
    if amount <= 0 {
        return Vec::new();
    }
    (0..n)
        .map(|seat| {
            Cue::new("ante", seat as i64 * 40, 320)
                .seat(seat)
                .target("pot")
                .amount(amount)
        })
        .collect()
}

/// The Well, with a rule mutation `M` for the differential test; the table is [`Well`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WellWith<const M: u8>;

/// The Well as the chain plays it.
pub type Well = WellWith<{ mutant::NONE }>;

impl<const M: u8> WellWith<M> {
    fn advance_ask(s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        let mut spent = Vec::with_capacity(s.n);
        let mut asks = Vec::with_capacity(s.n);
        for seat in 0..s.n {
            let hand = hand_of(s, seat);
            let (Some(&low), Some(&high), true) =
                (hand.first(), hand.last(), kit_plays(&s.kit, seat))
            else {
                spent.push(None);
                asks.push(None);
                continue;
            };
            let choice = s.kit.choice[seat].as_deref();
            let ask = if choice == Some(SPILL) {
                (M == mutant::SPILL_POURED).then_some(high)
            } else {
                Some(bucket_of(choice).unwrap_or(low))
            };
            let burnt = if M == mutant::SPILL_SPENDS_SMALLEST {
                low
            } else {
                high
            };
            spent.push(Some(ask.unwrap_or(burnt)));
            asks.push(ask);
        }
        let draw = rng.int((s.o.hi - s.o.lo + 1) as u64) as i64;
        let water = s.o.lo + draw + i64::from(M == mutant::WATER_PLUS_ONE);
        let poured = pour_with::<M>(&asks, water);
        let pot = if tie_round(s) { 0 } else { s.pot };
        let (gains, rest) = split_with::<M>(pot, &poured.parts);
        let last =
            !tie_round(s) && i64::from(s.round) == s.o.rounds - 1 && M != mutant::ROLL_AFTER_LAST;
        let p = Pour {
            round: s.round,
            water,
            spent,
            asks,
            poured,
            pot,
            gains,
            rolled: if last { 0 } else { rest },
            lost: if last { rest } else { 0 },
        };
        let cues = fit(pour_cues(&p, s.o.pour_ms), s.o.pour_ms);
        let next = State {
            stage: Stage::Pour,
            pour: Some(p),
            kit: kit_open(&s.kit),
            ..s.clone()
        };
        (next, cues)
    }

    fn advance_pay(s: &State, p: &Pour) -> (State, Vec<Cue>) {
        let used: Vec<Vec<i64>> = s
            .used
            .iter()
            .enumerate()
            .map(|(seat, u)| {
                let mut u = u.clone();
                if let Some(Some(b)) = p.spent.get(seat) {
                    u.push(*b);
                }
                u
            })
            .collect();
        let mut history = s.history.clone();
        history.push(p.clone());
        let round = s.round + 1;
        if i64::from(round) >= s.o.rounds {
            let tied = tied_for_paid(&s.scores, paid_of(s.n) as usize);
            if tied.is_empty() {
                let done = State {
                    stage: Stage::Done,
                    used,
                    history,
                    ..s.clone()
                };
                return (done, Vec::new());
            }
            let kit = calm(kit_tie(&s.kit, &tied));
            let next = State {
                round: rounds_of(kit.shape),
                stage: Stage::Ask,
                used,
                history,
                pot: 0,
                pour: None,
                kit,
                ..s.clone()
            };
            return (next, vec![Cue::new("callout", 0, 900).text(TIE_LINE)]);
        }
        let mut next = State {
            round,
            stage: Stage::Ask,
            used,
            history,
            pour: None,
            kit: calm(kit_round(&s.kit, round)),
            pot: 0,
            ..s.clone()
        };
        let stake = stake_with::<M>(&next);
        next.pot = p.rolled + s.n as i64 * stake;
        (next, fit(ante_cues(s.n, stake), s.o.ask_ms))
    }
}

impl<const M: u8> GameModule for WellWith<M> {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "The Well"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: MAX_SEATS,
            default: MAX_SEATS,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        configure(options).map(|o| o.to_json())
    }

    fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<State, String> {
        let o = configure(&config.options)?;
        let n = config.seats;
        let kit = calm(kit_init(n, shape_of(o.rounds as u32), 1));
        let mut s = State {
            n,
            round: 0,
            stage: Stage::Ask,
            used: vec![Vec::new(); n],
            scores: vec![0; n],
            pot: 0,
            pour: None,
            history: Vec::new(),
            kit,
            o,
        };
        s.pot = n as i64 * stake_with::<M>(&s);
        Ok(s)
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let ms = match s.stage {
            Stage::Ask => s.o.ask_ms,
            Stage::Pour => s.o.pour_ms,
            Stage::Pay => s.o.pay_ms,
            Stage::Done => 0,
        };
        let drank = s
            .pour
            .as_ref()
            .is_some_and(|p| p.poured.parts.iter().any(|&x| x > 0));
        let line = match s.stage {
            Stage::Ask if tie_round(s) => TIE_LINE,
            Stage::Ask => "CHOOSE A BUCKET",
            Stage::Pour => "THE POUR",
            _ if drank => "THE DRINKERS SHARE",
            _ => "NOBODY DRANK",
        };
        kit_phase(
            &s.kit,
            PhaseSpec {
                id: s.stage.as_str().into(),
                kind: if s.stage == Stage::Ask {
                    PhaseKind::Act
                } else {
                    PhaseKind::Show
                },
                line: line.into(),
                ms,
                sealed: s.stage == Stage::Ask,
                round: s.round,
                rounds: s.o.rounds as u32,
                multiplier: 1,
                part: None,
                grace_ms: None,
            },
        )
    }

    fn legal(&self, s: &State, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Ask || seat >= s.n || !kit_plays(&s.kit, seat) {
            return Vec::new();
        }
        let hand = hand_of(s, seat);
        if hand.is_empty() {
            return Vec::new();
        }
        let spec =
            |kind: String, label: String, keys: &str, group: &str, target: String| ActionSpec {
                kind,
                label,
                keys: keys.into(),
                group: group.into(),
                params: Vec::new(),
                targets: Some(vec![target]),
                target_labels: None,
                blocked: None,
            };
        let mut specs: Vec<ActionSpec> = hand
            .iter()
            .map(|&b| {
                let i = b as usize - 1;
                spec(
                    ask_key(b),
                    format!("Ask with your {b}"),
                    &KEYS[i..=i],
                    "Buckets",
                    format!("bucket{b}"),
                )
            })
            .collect();
        specs.push(spec(
            SPILL.into(),
            "Spill your biggest bucket".into(),
            "x",
            "Spill",
            "spill".into(),
        ));
        specs
    }

    // A new bucket replaces the seat's choice. There is nothing to back it with.
    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Ask {
            return Err(Refusal::new("not now"));
        }
        if seat >= s.n {
            return Err(Refusal::new("no such seat"));
        }
        if !kit_plays(&s.kit, seat) {
            return Err(Refusal::new("not in this round"));
        }
        let hand = hand_of(s, seat);
        let key = if action.kind == SPILL {
            if hand.is_empty() {
                return Err(Refusal::new("no bucket left"));
            }
            SPILL.to_string()
        } else {
            let Some(b) = bucket_of(Some(&action.kind)) else {
                return Err(Refusal::new("no such bucket"));
            };
            if !hand.contains(&b) {
                return Err(Refusal::new("used already"));
            }
            ask_key(b)
        };
        Ok(State {
            kit: kit_choose(&s.kit, seat, &key),
            ..s.clone()
        })
    }

    // A seat that sealed nothing asks with its smallest bucket.
    fn idle(&self, s: &State, seat: Seat) -> Vec<Action> {
        if s.stage != Stage::Ask
            || seat >= s.n
            || !kit_plays(&s.kit, seat)
            || s.kit.choice[seat].is_some()
        {
            return Vec::new();
        }
        let hand = hand_of(s, seat);
        let pick = if M == mutant::IDLE_BIGGEST {
            hand.last()
        } else {
            hand.first()
        };
        pick.map(|&b| vec![Action::new(&ask_key(b))])
            .unwrap_or_default()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match (s.stage, &s.pour) {
            // The water is drawn now, after every seat has sealed.
            (Stage::Ask, _) => Self::advance_ask(s, rng),
            (Stage::Pour, Some(p)) if tie_round(s) => {
                let keys = if M == mutant::NO_TIE_ORDER {
                    vec![0; s.n]
                } else {
                    p.poured.parts.clone()
                };
                let next = State {
                    stage: Stage::Pay,
                    kit: kit_settle_tie(&s.kit, &keys),
                    ..s.clone()
                };
                (next, vec![Cue::new("rank", 60, 400)])
            }
            (Stage::Pour, Some(p)) => {
                let next = State {
                    stage: Stage::Pay,
                    scores: s.scores.iter().zip(&p.gains).map(|(v, g)| v + g).collect(),
                    ..s.clone()
                };
                (next, fit(pay_cues(p), s.o.pay_ms))
            }
            (Stage::Pay, _) if tie_round(s) => (
                State {
                    stage: Stage::Done,
                    ..s.clone()
                },
                Vec::new(),
            ),
            (Stage::Pay, Some(p)) => Self::advance_pay(s, p),
            _ => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let own = seat.filter(|&x| x < s.n);
        let hands: Vec<Vec<i64>> = (0..s.n).map(|k| hand_of(s, k)).collect();
        let keyed = |l: &[i64]| l.iter().map(|&b| ask_key(b)).collect::<Vec<String>>();
        let can = can_take(&hands.iter().map(|h| keyed(h)).collect::<Vec<_>>());
        let spent = own.map_or_else(Vec::new, |x| keyed(&s.used[x]));
        let stake = stake_with::<M>(s);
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
            ("weight", Json::Int(weight_of::<M>(s, s.round))),
            ("ante", Json::Int(stake)),
            ("pot", Json::Int(s.pot)),
            (
                "rolled",
                Json::Int(if tie_round(s) {
                    0
                } else {
                    (s.pot - s.n as i64 * stake).max(0)
                }),
            ),
            ("top", Json::Int(s.o.top)),
            ("lo", Json::Int(s.o.lo)),
            ("hi", Json::Int(s.o.hi)),
            (
                "hands",
                Json::Arr(hands.iter().map(|h| read::ints_json(h)).collect()),
            ),
            (
                "hand",
                own.map_or_else(|| Json::Arr(Vec::new()), |x| read::ints_json(&hands[x])),
            ),
            (
                "mine",
                own.filter(|_| s.stage == Stage::Ask)
                    .and_then(|x| s.kit.choice[x].as_ref())
                    .map_or(Json::Null, Json::from),
            ),
            (
                "sealed",
                Json::arr(s.kit.choice.iter().map(Option::is_some)),
            ),
            (
                "pour",
                match (&s.pour, s.stage) {
                    (Some(p), stage) if stage != Stage::Ask => p.to_json(),
                    _ => Json::Null,
                },
            ),
            (
                "history",
                Json::Arr(s.history.iter().map(Pour::to_json).collect()),
            ),
            (
                "tie",
                s.kit
                    .tie
                    .as_ref()
                    .map_or(Json::Null, |t| read::seats_json(t)),
            ),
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
        Some(s.stage != Stage::Ask || seat >= s.n || kit_ready(&s.kit, seat))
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
                "used",
                Json::Arr(s.used.iter().map(|u| read::ints_json(u)).collect()),
            ),
            ("scores", read::ints_json(&s.scores)),
            ("pot", Json::Int(s.pot)),
            ("pour", s.pour.as_ref().map_or(Json::Null, Pour::to_json)),
            (
                "history",
                Json::Arr(s.history.iter().map(Pour::to_json).collect()),
            ),
            ("kit", s.kit.to_json(Keys::Whole)),
        ])
    }
}

/// The sum of every seat's ante over the heat: the most the scores can add up to.
pub fn antes(o: &Options, seats: usize) -> i64 {
    let shape = shape_of(o.rounds as u32);
    (0..o.rounds as u32)
        .map(|r| {
            let w = if part_of(shape, r) == Part::Finish {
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
    if !(2..=MAX_SEATS).contains(&n) {
        return None;
    }
    let s = State {
        n,
        round: u32::try_from(read::int(j, "round")?).ok()?,
        stage: match j.get("stage")?.as_str()? {
            "ask" => Stage::Ask,
            "pour" => Stage::Pour,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        },
        used: read::lists(j.get("used")?, read::ints)?,
        scores: read::ints(j.get("scores")?)?,
        pot: read::int(j, "pot")?,
        pour: read::nullable(j.get("pour")?, Pour::from_json)?,
        history: read::lists(j.get("history")?, Pour::from_json)?,
        kit: Kit::from_json(j.get("kit")?, n, Keys::Whole)?,
        o,
    };
    let most = antes(&s.o, n);
    let bucket = |b: &i64| (1..=s.o.top).contains(b);
    let water = |w: &i64| (0..=s.o.hi + 1).contains(w);
    let pour_ok = |p: &Pour| {
        let parts_max = s.o.top * n as i64 * (s.o.hi + 1);
        p.spent.len() == n
            && p.asks.len() == n
            && p.poured.parts.len() == n
            && p.gains.len() == n
            && p.spent.iter().flatten().all(bucket)
            && p.asks.iter().flatten().all(bucket)
            && water(&p.water)
            && water(&p.poured.left)
            && (1..=n as i64).contains(&p.poured.scale)
            && p.poured.dry_at.is_none_or(|d| bucket(&d))
            && p.poured.parts.iter().all(|x| (0..=parts_max).contains(x))
            && [p.pot, p.rolled, p.lost]
                .iter()
                .chain(&p.gains)
                .all(|x| (0..=most).contains(x))
    };
    let sized = s.scores.len() == n
        && s.used.len() == n
        && s.used.iter().all(|u| {
            u.len() <= s.o.rounds as usize
                && u.iter().all(bucket)
                && u.iter().enumerate().all(|(i, b)| !u[..i].contains(b))
        })
        && s.history.len() <= s.o.rounds as usize;
    let bounded = (0..=most).contains(&s.pot)
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && s.pour.as_ref().is_none_or(pour_ok)
        && s.history.iter().all(pour_ok)
        && s.kit.shape == shape_of(s.o.rounds as u32)
        && s.kit.cap == 1
        && i64::from(s.round) <= s.o.rounds;
    (sized && bounded && Well::default().state_json(&s) == *j).then_some(s)
}

/// The buckets the house's rule keeps for the finish.
pub const KEPT: [i64; 3] = [3, 4, 5];

/// A house seat at The Well. One time in ten any bucket; else the rule of thumb: never the
/// biggest; the 3, 4 and 5 kept for the finish and the tie; the others before it, drawn. When the
/// others run out first, a kept bucket goes early. The chain's own, not held to the TypeScript.
pub fn house(s: &State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Ask || seat >= s.n || !kit_plays(&s.kit, seat) {
        return Vec::new();
    }
    let hand = hand_of(s, seat);
    let (Some(&low), Some(&high)) = (hand.first(), hand.last()) else {
        return Vec::new();
    };
    let draw = |pool: &[i64], rng: &mut Rng| pool[rng.int(pool.len() as u64) as usize];
    if rng.int(10) == 0 {
        return vec![Action::new(&ask_key(draw(&hand, rng)))];
    }
    let saved: Vec<i64> = hand.iter().copied().filter(|b| KEPT.contains(b)).collect();
    let bucket = match part_of(s.kit.shape, s.round) {
        Part::Finish | Part::Tie if saved.is_empty() => low,
        Part::Finish | Part::Tie => draw(&saved, rng),
        _ => {
            let early: Vec<i64> = hand
                .iter()
                .copied()
                .filter(|b| !KEPT.contains(b) && *b != s.o.top)
                .collect();
            let left = s.o.rounds - i64::from(s.round);
            let finish = i64::from(s.kit.shape.finish);
            if early.is_empty() {
                if saved.is_empty() {
                    high
                } else {
                    draw(&saved, rng)
                }
            } else if saved.len() as i64 > finish && left - finish > early.len() as i64 {
                draw(&[early, saved].concat(), rng)
            } else {
                draw(&early, rng)
            }
        }
    };
    vec![Action::new(&ask_key(bucket))]
}

/// What is played for a seat that sealed and did not reveal: it spills, so its biggest bucket is
/// spent and poured nowhere. It takes no water from any seat, so silence cannot be aimed at one;
/// and it scores nothing for the round (the table layer's missed-opening rule).
pub fn withheld(s: &State, seat: Seat, _: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Ask
        || seat >= s.n
        || !kit_plays(&s.kit, seat)
        || hand_of(s, seat).is_empty()
    {
        return Vec::new();
    }
    vec![Action::new(SPILL)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_design_example_pours_and_splits_in_whole_parts() {
        // Ada 1, Bo 2, Cy and Di 4, Eve 5, Fen 7; water 10. Cy and Di share the 7 left: 3.5
        // measures each, 7 parts at scale 2.
        let asks = [1, 2, 4, 4, 5, 7].map(Some);
        let p = pour(&asks, 10);
        assert_eq!(p.parts, [2, 4, 7, 7, 0, 0]);
        assert_eq!((p.scale, p.dry_at, p.left), (2, Some(4), 0));
        assert_eq!(split(600, &p.parts), (vec![60, 120, 210, 210, 0, 0], 0));
    }

    #[test]
    fn a_spill_takes_no_water_and_an_empty_well_keeps_the_pot() {
        let p = pour(&[None, Some(7), Some(2)], 9);
        assert_eq!(p.parts, [0, 7, 2]);
        assert_eq!(
            split(300, &pour(&[Some(1), Some(2)], 0).parts),
            (vec![0, 0], 300)
        );
    }
}
