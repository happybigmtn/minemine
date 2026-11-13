//! The shared kit (`app/platform/core/src/kit.ts`; docs/games/SKILL.md, section 3): a heat in
//! three parts with a weighted finish, sparks and their refill, sealed choices that open together,
//! and the tie round for a paid place. Pure functions over one record, [`Kit`], that each table
//! keeps inside its own state. Nothing here draws randomness or reads a clock.
use crate::read;
use mine_core::{ActionSpec, Json, PhaseKind, PhaseSpec, Refusal, Seat};
use std::collections::BTreeMap;

/// A seat holds at most this many sparks unless the table says otherwise.
pub const SPARK_CAP: i64 = 3;
/// How long a round stays open after every seat has sealed, so a seat can back its choice.
pub const BACK_GRACE_MS: i64 = 1600;
/// The tie round's window.
pub const TIE_MS: i64 = 8000;

/// A heat's shape: how many rounds each part has. The finish is the last third.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub opening: u32,
    pub middle: u32,
    pub finish: u32,
}

/// The shape for `rounds` rounds (at least one): the last third, rounded down and at least one,
/// is the finish; the rest split as evenly as it goes, the opening the larger.
pub fn shape_of(rounds: u32) -> Shape {
    let rounds = rounds.max(1);
    let finish = (rounds / 3).max(1);
    let rest = rounds - finish;
    let middle = rest / 2;
    Shape {
        opening: rest - middle,
        middle,
        finish,
    }
}

pub fn rounds_of(s: Shape) -> u32 {
    s.opening + s.middle + s.finish
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Opening,
    Middle,
    Finish,
    Tie,
}

impl Part {
    pub fn as_str(self) -> &'static str {
        match self {
            Part::Opening => "opening",
            Part::Middle => "middle",
            Part::Finish => "finish",
            Part::Tie => "tie",
        }
    }
}

/// The part round `round` (0-based) is in. A round past the last is the tie.
pub fn part_of(s: Shape, round: u32) -> Part {
    if round < s.opening {
        Part::Opening
    } else if round < s.opening + s.middle {
        Part::Middle
    } else if round < rounds_of(s) {
        Part::Finish
    } else {
        Part::Tie
    }
}

/// What the kit multiplies a round's pot by: 2 in the finish, else 1.
pub fn pot_weight(s: Shape, round: u32) -> i64 {
    if part_of(s, round) == Part::Finish {
        2
    } else {
        1
    }
}

/// Sparks that land on every seat as round `round` starts: none in round one or the tie, two in
/// the finish, else one.
pub fn landing(s: Shape, round: u32) -> i64 {
    if round == 0 {
        return 0;
    }
    match part_of(s, round) {
        Part::Tie => 0,
        Part::Finish => 2,
        _ => 1,
    }
}

/// The fewest sparks a seat must spend now so that none falls off at the next landing.
pub fn must_spend(held: i64, next: i64, cap: i64) -> i64 {
    (held + next - cap).max(0)
}

/// Every seat's choice and backing as they opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub choice: Vec<Option<String>>,
    pub backed: Vec<i64>,
}

/// The kit's part of a table's state. Everything is public except `choice` and `backed`, which
/// on the chain are never in the state while a round is sealed: seats send seals, and the choices
/// arrive together when the seals open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kit {
    pub shape: Shape,
    /// The most sparks a seat holds.
    pub cap: i64,
    /// The round being played, 0-based; `rounds_of(shape)` while a tie is played.
    pub round: u32,
    /// Sparks each seat holds now, its backing not yet taken off.
    pub held: Vec<i64>,
    /// Each seat's choice this round: a key the table picks, or None.
    pub choice: Vec<Option<String>>,
    /// Sparks on each seat's choice.
    pub backed: Vec<i64>,
    /// Whether a seat may still back its choice.
    pub backable: Vec<bool>,
    /// Once the round has opened: every seat's choice and backing.
    pub opened: Option<Opened>,
    /// The choices of the last round that opened, for the marks.
    pub last: Vec<Option<String>>,
    /// Sparks that landed on each seat as this round started, and sparks lost to the cap then.
    pub landed: Vec<i64>,
    pub lost: Vec<i64>,
    /// The seats playing the tie round, while it is played.
    pub tie: Option<Vec<Seat>>,
    /// Tie-break keys from the tie round: among seats level on score, higher ranks first.
    pub order: Vec<i64>,
}

pub fn kit_init(seats: usize, shape: Shape, cap: i64) -> Kit {
    Kit {
        shape,
        cap,
        round: 0,
        held: vec![0; seats],
        choice: vec![None; seats],
        backed: vec![0; seats],
        backable: vec![false; seats],
        opened: None,
        last: vec![None; seats],
        landed: vec![0; seats],
        lost: vec![0; seats],
        tie: None,
        order: vec![0; seats],
    }
}

/// Start round `round`: sparks land (to the cap; the rest are lost) and every choice clears.
pub fn kit_round(k: &Kit, round: u32) -> Kit {
    let n = k.held.len();
    let land = landing(k.shape, round);
    let held: Vec<i64> = k.held.iter().map(|h| k.cap.min(h + land)).collect();
    Kit {
        round,
        landed: k.held.iter().zip(&held).map(|(h, now)| now - h).collect(),
        lost: k
            .held
            .iter()
            .zip(&held)
            .map(|(h, now)| h + land - now)
            .collect(),
        held,
        choice: vec![None; n],
        backed: vec![0; n],
        backable: vec![false; n],
        opened: None,
        ..k.clone()
    }
}

/// A seat's tap. A new choice replaces the old one with no sparks on it. The same choice again
/// backs it with one more spark, up to what the seat holds.
pub fn kit_choose(k: &Kit, seat: Seat, key: &str) -> Kit {
    let mut next = k.clone();
    if k.choice[seat].as_deref() == Some(key) {
        if k.backed[seat] < k.held[seat] {
            next.backed[seat] += 1;
        }
    } else {
        next.choice[seat] = Some(key.to_string());
        next.backed[seat] = 0;
    }
    next.backable[seat] = true;
    next
}

/// The undo: one spark off the seat's choice. Refused when there is none on it.
pub fn kit_undo(k: &Kit, seat: Seat) -> Result<Kit, Refusal> {
    if k.backed[seat] <= 0 {
        return Err(Refusal::new("nothing to undo"));
    }
    let mut next = k.clone();
    next.backed[seat] -= 1;
    Ok(next)
}

/// The undo as a legal action, while the seat has a spark on its choice.
pub fn undo_specs(k: &Kit, seat: Seat) -> Vec<ActionSpec> {
    if k.backed[seat] <= 0 {
        return Vec::new();
    }
    vec![ActionSpec {
        kind: "undo".into(),
        label: "Take a spark back".into(),
        keys: "z".into(),
        group: "Sparks".into(),
        params: Vec::new(),
        targets: None,
        target_labels: None,
        blocked: None,
    }]
}

/// Whether `seat` plays this round: everyone, except outside a tie round.
pub fn kit_plays(k: &Kit, seat: Seat) -> bool {
    k.tie.as_ref().is_none_or(|t| t.contains(&seat))
}

/// A seat has sealed once it has a choice in. Seats outside a tie round are always ready.
pub fn kit_ready(k: &Kit, seat: Seat) -> bool {
    !kit_plays(k, seat) || k.choice[seat].is_some()
}

/// Open the round: backing is spent, won or lost, and every choice becomes public.
pub fn kit_open(k: &Kit) -> Kit {
    Kit {
        held: k.held.iter().zip(&k.backed).map(|(h, b)| h - b).collect(),
        opened: Some(Opened {
            choice: k.choice.clone(),
            backed: k.backed.clone(),
        }),
        last: k.choice.clone(),
        ..k.clone()
    }
}

/// The places a level score puts in question: every group of two or more seats level on score
/// whose places include a paid one, all in one list, seats ascending within a group.
pub fn tied_for_paid(scores: &[i64], paid: usize) -> Vec<Seat> {
    let mut order: Vec<Seat> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].cmp(&scores[a]).then(a.cmp(&b)));
    let mut out = Vec::new();
    let mut place = 0;
    while place < order.len() {
        let mut group: Vec<Seat> = order
            .iter()
            .copied()
            .filter(|&s| scores[s] == scores[order[place]])
            .collect();
        let size = group.len();
        if size > 1 && place < paid {
            group.sort_unstable();
            out.extend(group);
        }
        place += size;
    }
    out
}

/// Begin the tie round for these seats. No sparks land; unspent ones carry in.
pub fn kit_tie(k: &Kit, seats: &[Seat]) -> Kit {
    let mut tie = seats.to_vec();
    tie.sort_unstable();
    Kit {
        tie: Some(tie),
        ..kit_round(k, rounds_of(k.shape))
    }
}

/// Settle the tie round: `keys` per seat, higher ranks first among seats level on score.
pub fn kit_settle_tie(k: &Kit, keys: &[i64]) -> Kit {
    let tied = |s: Seat| k.tie.as_ref().is_some_and(|t| t.contains(&s));
    Kit {
        order: (0..k.held.len())
            .map(|s| {
                if tied(s) {
                    keys.get(s).copied().unwrap_or(0)
                } else {
                    0
                }
            })
            .collect(),
        ..k.clone()
    }
}

/// The marks: how many seats took each choice in the last round that opened.
pub fn marks_of(last: &[Option<String>]) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    for c in last.iter().flatten() {
        *out.entry(c.clone()).or_insert(0) += 1;
    }
    out
}

/// The marks of a table where each choice is used up: for every choice, how many seats can still
/// take it, from each seat's list of choices left.
pub fn can_take(left: &[Vec<String>]) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    for choices in left {
        let mut seen: Vec<&String> = Vec::new();
        for c in choices {
            if !seen.contains(&c) {
                seen.push(c);
                *out.entry(c.clone()).or_insert(0) += 1;
            }
        }
    }
    out
}

/// What `seat` sees of the kit. A table whose choices are used up passes `can` (from
/// [`can_take`]) and the viewer's `spent` choices; others pass None and the marks count the last
/// round.
pub fn kit_view(
    k: &Kit,
    seat: Option<Seat>,
    marks: Option<(BTreeMap<String, i64>, Vec<String>)>,
) -> Json {
    let mine = seat.filter(|&s| s < k.held.len());
    let (map, by, spent) = match marks {
        Some((can, spent)) => (can, "can", spent),
        None => (marks_of(&k.last), "took", Vec::new()),
    };
    let next = if k.tie.is_some() {
        0
    } else {
        landing(k.shape, k.round + 1)
    };
    Json::obj([
        ("part", Json::from(part_of(k.shape, k.round).as_str())),
        ("weight", Json::Int(pot_weight(k.shape, k.round))),
        ("cap", Json::Int(k.cap)),
        ("held", read::ints_json(&k.held)),
        ("backing", Json::Int(mine.map_or(0, |s| k.backed[s]))),
        (
            "canBack",
            Json::Bool(mine.is_some_and(|s| {
                k.choice[s].is_some() && k.backable[s] && k.backed[s] < k.held[s]
            })),
        ),
        ("sealed", Json::arr(k.choice.iter().map(Option::is_some))),
        (
            "opened",
            k.opened
                .as_ref()
                .map_or(Json::Null, |o| read::ints_json(&o.backed)),
        ),
        (
            "marks",
            Json::Obj(map.into_iter().map(|(k, v)| (k, Json::Int(v))).collect()),
        ),
        ("marksBy", Json::from(by)),
        ("spent", Json::arr(spent)),
        ("landed", read::ints_json(&k.landed)),
        ("lost", read::ints_json(&k.lost)),
        ("next", Json::Int(next)),
        ("shown", Json::Bool(k.round > 0)),
        (
            "tie",
            k.tie.as_ref().map_or(Json::Null, |t| read::seats_json(t)),
        ),
        ("round", Json::from(k.round)),
    ])
}

/// A table's phase on the kit: the part of the heat, the multiplier left at 1 (the pot shows the
/// weight; scores are not multiplied), a grace after the last seal while any seat holds a spark,
/// and the tie round's own short window.
pub fn kit_phase(k: &Kit, mut base: PhaseSpec) -> PhaseSpec {
    let part = part_of(k.shape, k.round);
    base.part = Some(part.as_str());
    base.multiplier = 1;
    base.round = k.round;
    base.rounds = rounds_of(k.shape);
    if base.kind == PhaseKind::Act {
        if part == Part::Tie {
            base.ms = base.ms.min(TIE_MS);
        }
        if k.held.iter().any(|&h| h > 0) {
            base.grace_ms = Some(BACK_GRACE_MS);
        }
    }
    base
}

/// The same action sent once and once more for each spark: a choice backed with `sparks`.
pub fn back_with(action: mine_core::Action, sparks: i64) -> Vec<mine_core::Action> {
    vec![action; 1 + sparks.max(0) as usize]
}

/// How a tie-break key is written in the state: a whole number, or for Craps, whose keys are
/// its choices' fractional weights, the key in millionths as the TypeScript's vectors write a
/// fraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keys {
    Whole,
    Millionths,
}

fn key_json(v: i64, keys: Keys) -> Json {
    match keys {
        Keys::Whole => Json::Int(v),
        Keys::Millionths if v % 1_000_000 == 0 => Json::Int(v / 1_000_000),
        Keys::Millionths => Json::obj([("ppm", Json::Int(v))]),
    }
}

fn key_from(j: &Json, keys: Keys) -> Option<i64> {
    match (keys, j) {
        (Keys::Whole, Json::Int(v)) => Some(*v),
        (Keys::Millionths, Json::Int(v)) => v.checked_mul(1_000_000),
        (Keys::Millionths, o) => o.get("ppm")?.as_int().filter(|v| v % 1_000_000 != 0),
        _ => None,
    }
}

impl Kit {
    /// The kit as the state's JSON holds it.
    pub fn to_json(&self, keys: Keys) -> Json {
        Json::obj([
            (
                "shape",
                Json::obj([
                    ("opening", Json::from(self.shape.opening)),
                    ("middle", Json::from(self.shape.middle)),
                    ("finish", Json::from(self.shape.finish)),
                ]),
            ),
            ("cap", Json::Int(self.cap)),
            ("round", Json::from(self.round)),
            ("held", read::ints_json(&self.held)),
            ("choice", read::choices_json(&self.choice)),
            ("backed", read::ints_json(&self.backed)),
            ("backable", Json::arr(self.backable.iter().copied())),
            (
                "opened",
                self.opened.as_ref().map_or(Json::Null, |o| {
                    Json::obj([
                        ("choice", read::choices_json(&o.choice)),
                        ("backed", read::ints_json(&o.backed)),
                    ])
                }),
            ),
            ("last", read::choices_json(&self.last)),
            ("landed", read::ints_json(&self.landed)),
            ("lost", read::ints_json(&self.lost)),
            (
                "tie",
                self.tie
                    .as_ref()
                    .map_or(Json::Null, |t| read::seats_json(t)),
            ),
            (
                "order",
                Json::Arr(self.order.iter().map(|&v| key_json(v, keys)).collect()),
            ),
        ])
    }

    /// The kit read back for a table of `seats`. None for JSON that is not a kit of that size.
    pub fn from_json(j: &Json, seats: usize, keys: Keys) -> Option<Kit> {
        let shape = j.get("shape")?;
        let part = |key: &str| u32::try_from(read::int(shape, key)?).ok();
        let opened = read::nullable(j.get("opened")?, |o| {
            Some(Opened {
                choice: read::choices(o.get("choice")?)?,
                backed: read::ints(o.get("backed")?)?,
            })
        })?;
        let kit = Kit {
            shape: Shape {
                opening: part("opening")?,
                middle: part("middle")?,
                finish: part("finish")?,
            },
            cap: read::int(j, "cap")?,
            round: u32::try_from(read::int(j, "round")?).ok()?,
            held: read::ints(j.get("held")?)?,
            choice: read::choices(j.get("choice")?)?,
            backed: read::ints(j.get("backed")?)?,
            backable: read::bools(j.get("backable")?)?,
            opened,
            last: read::choices(j.get("last")?)?,
            landed: read::ints(j.get("landed")?)?,
            lost: read::ints(j.get("lost")?)?,
            tie: read::nullable(j.get("tie")?, read::indexes)?,
            order: read::lists(j.get("order")?, |v| key_from(v, keys))?,
        };
        let sized = [
            kit.held.len(),
            kit.choice.len(),
            kit.backed.len(),
            kit.backable.len(),
            kit.last.len(),
            kit.landed.len(),
            kit.lost.len(),
            kit.order.len(),
        ]
        .iter()
        .all(|&n| n == seats)
            && kit
                .opened
                .as_ref()
                .is_none_or(|o| o.choice.len() == seats && o.backed.len() == seats)
            && kit
                .tie
                .as_ref()
                .is_none_or(|t| t.iter().all(|&s| s < seats));
        // The sums a table takes of these stay far inside an i64 (a held count is at most the cap).
        let bounded = (1..=5).contains(&kit.cap)
            && kit.held.iter().all(|h| (0..=kit.cap).contains(h))
            && kit.backed.iter().all(|b| (0..=kit.cap).contains(b))
            // While a round is sealed a seat backs with no more than it holds.
            && (kit.opened.is_some() || kit.backed.iter().zip(&kit.held).all(|(b, h)| b <= h))
            && kit
                .opened
                .as_ref()
                .is_none_or(|o| o.backed.iter().all(|b| (0..=kit.cap).contains(b)))
            && rounds_of(kit.shape) <= 64
            && kit.round <= rounds_of(kit.shape);
        (sized && bounded).then_some(kit)
    }
}
