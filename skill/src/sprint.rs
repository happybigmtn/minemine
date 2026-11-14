//! Sprint (`docs/games/next/sprint.md`; `app/games/sprint/src`). Every seat holds the same eight
//! cards, 1 to 8, in the open, and plays each once, sealed. Each round has a floor, drawn before
//! the round opens and shown to everyone. Once the seals open every card slips 0 to 4 deeper, a
//! slip drawn for each seat from the round's seed: a total past the floor is out, and the three
//! deepest totals left take the pot by parts, 5, 3 and 2, level totals pooling the places they
//! span. A place nobody takes rolls on. Eight rounds, the last two weighing double. The heat pays
//! its top two; seats level for a paid place are ordered by one last draw.
//!
//! Sprint is on the kit's shape (three parts, a weighted finish) and its tie list, but not its
//! sparks or tie round: it has neither. Everything here is whole numbers.
//!
//! **Mutants.** [`Rules`] takes a mutation number, 0 for the table as it is ([`Sprint`]). The
//! others each break one rule on purpose ([`mutant`]); `chain/conformance/tests/heats.rs` requires
//! the recorded heats to catch every one. The catalogue only ever names [`Sprint`].
use crate::kit::{part_of, shape_of, tied_for_paid, Part, Shape};
use crate::read;
use mine_core::{
    check_action, Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec,
    Refusal, Rng, Seat, SeatRange,
};

pub const ID: &str = "skill-sprint";
pub const PITCH: &str = "Play one card, 1 to 8, each once. It sinks 0 to 4 deeper. The three deepest that stay above the floor take the pot.";
/// Cards in a hand.
pub const HAND: i64 = 8;
/// The most seats.
pub const SEATS: usize = 6;
/// Places the heat pays, at most.
pub const PAID: u8 = 2;
/// The action of a seat that burns its biggest card: spent, and out of the round. What is played
/// for a seat that seals and never reveals, so its silence takes no place from any seat.
pub const BURN: &str = "burn";
/// A sealed burn, in the state's list of sealed cards.
pub const BURNED: i64 = -1;

/// Deliberate breaks of one rule each, for the differential test. None is in the catalogue.
pub mod mutant {
    /// A lamp resting exactly on the floor is out.
    pub const FLOOR_EDGE: u8 = 1;
    /// The slip is drawn from 0 to one less than the largest.
    pub const SHORT_SLIP: u8 = 2;
    /// Level totals do not pool: each takes its own place, the lower seat first.
    pub const NO_POOL: u8 = 3;
    /// What rounding leaves is lost every round instead of rolling on.
    pub const NO_CARRY: u8 = 4;
    /// The next floor is drawn before the next pot's measures.
    pub const FLOOR_FIRST: u8 = 5;
    /// The finish weighs the same as the rest.
    pub const FLAT_FINISH: u8 = 6;
    /// A seat that chose nothing plays its highest card.
    pub const IDLE_HIGH: u8 = 7;
    /// No last draw for a level paid place.
    pub const NO_TIE_DRAW: u8 = 8;
    /// A burned card is ranked as if played.
    pub const BURN_RANKED: u8 = 9;
    /// The last draw's keys handed to the tied seats from the last seat back.
    pub const TIE_KEYS_REVERSED: u8 = 10;
    /// Every mutant.
    pub const ALL: [u8; 10] = [
        FLOOR_EDGE,
        SHORT_SLIP,
        NO_POOL,
        NO_CARRY,
        FLOOR_FIRST,
        FLAT_FINISH,
        IDLE_HIGH,
        NO_TIE_DRAW,
        BURN_RANKED,
        TIE_KEYS_REVERSED,
    ];
}

/// The parts each place of a round takes, by how many places a round pays.
pub fn parts_for(places: i64) -> &'static [i64] {
    match places {
        1 => &[1],
        2 => &[3, 2],
        _ => &[5, 3, 2],
    }
}

pub fn card_key(card: i64) -> String {
    format!("c{card}")
}

/// A card read from its key: `c` and one digit from 1 to 8.
pub fn card_of(key: &str) -> Option<i64> {
    let b = key.as_bytes();
    (b.len() == 2 && b[0] == b'c' && (b'1'..=b'8').contains(&b[1])).then(|| i64::from(b[1] - b'0'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub ante: i64,
    pub rounds: i64,
    pub kick: i64,
    pub finish: i64,
    pub places: i64,
    pub early: i64,
    pub floor_lo: i64,
    pub floor_hi: i64,
    pub pick_ms: i64,
    pub open_ms: i64,
    pub pay_ms: i64,
}

const OPTION_KEYS: [&str; 14] = [
    "ante", "rounds", "kick", "finish", "places", "paid", "purse", "clash", "early", "floorLo",
    "floorHi", "pickMs", "openMs", "payMs",
];

/// Check a heat's options and fill in the defaults, in the TypeScript's order. Narrower than the
/// TypeScript in three ways, the table's rules: every pot the same (`purse: 1`), level totals
/// share (`clash: 0`), and two places paid (`paid: 2`).
pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(o, &OPTION_KEYS)?;
    let ante = read::option(o, "ante", 2, 100_000, 100)?;
    let rounds = read::option(o, "rounds", 4, HAND, 8)?;
    let kick = read::option(o, "kick", 0, 8, 4)?;
    let finish = read::option(o, "finish", 1, 6, 2)?;
    let places = read::option(o, "places", 1, 3, 3)?;
    read::option(o, "paid", 2, 2, 2)?;
    read::option(o, "purse", 1, 1, 1)?;
    read::option(o, "clash", 0, 0, 0)?;
    Ok(Options {
        ante,
        rounds,
        kick,
        finish,
        places,
        early: read::option(o, "early", 1, 6, 1)?,
        floor_lo: read::option(o, "floorLo", 0, 16, 5)?,
        floor_hi: read::option(o, "floorHi", 0, 16, 11)?,
        pick_ms: read::option(o, "pickMs", 100, 60_000, 12_000)?,
        open_ms: read::option(o, "openMs", 0, 60_000, 4500)?,
        pay_ms: read::option(o, "payMs", 0, 60_000, 3800)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("ante", Json::Int(self.ante)),
            ("rounds", Json::Int(self.rounds)),
            ("kick", Json::Int(self.kick)),
            ("finish", Json::Int(self.finish)),
            ("places", Json::Int(self.places)),
            ("paid", Json::Int(i64::from(PAID))),
            ("purse", Json::Int(1)),
            ("clash", Json::Int(0)),
            ("early", Json::Int(self.early)),
            ("floorLo", Json::Int(self.floor_lo)),
            ("floorHi", Json::Int(self.floor_hi)),
            ("pickMs", Json::Int(self.pick_ms)),
            ("openMs", Json::Int(self.open_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

/// A round settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub cards: Vec<i64>,
    pub kicks: Vec<i64>,
    pub totals: Vec<i64>,
    /// Each seat that burned its card: out of the round whatever its total.
    pub burned: Vec<bool>,
    /// Each seat's place, 1-based; level totals hold the same place; 0 is out.
    pub place: Vec<i64>,
    /// The parts each seat's group pooled.
    pub parts: Vec<i64>,
    pub gains: Vec<i64>,
    pub pot: i64,
    pub carried: i64,
    pub lost: i64,
}

impl Outcome {
    fn to_json(&self) -> Json {
        Json::obj([
            ("cards", read::ints_json(&self.cards)),
            ("kicks", read::ints_json(&self.kicks)),
            ("totals", read::ints_json(&self.totals)),
            ("burned", Json::arr(self.burned.iter().copied())),
            ("place", read::ints_json(&self.place)),
            ("parts", read::ints_json(&self.parts)),
            ("gains", read::ints_json(&self.gains)),
            ("pot", Json::Int(self.pot)),
            ("carried", Json::Int(self.carried)),
            ("lost", Json::Int(self.lost)),
        ])
    }

    fn from_json(j: &Json) -> Option<Outcome> {
        Some(Outcome {
            cards: read::ints(j.get("cards")?)?,
            kicks: read::ints(j.get("kicks")?)?,
            totals: read::ints(j.get("totals")?)?,
            burned: read::lists(j.get("burned")?, Json::as_bool)?,
            place: read::ints(j.get("place")?)?,
            parts: read::ints(j.get("parts")?)?,
            gains: read::ints(j.get("gains")?)?,
            pot: read::int(j, "pot")?,
            carried: read::int(j, "carried")?,
            lost: read::int(j, "lost")?,
        })
    }
}

/// One slip for each seat, 0 to `max`, drawn after the seal.
fn kicks<const M: u8>(rng: &mut Rng, seats: usize, max: i64) -> Vec<i64> {
    let n = if M == mutant::SHORT_SLIP {
        max.max(1)
    } else {
        max + 1
    };
    (0..seats).map(|_| rng.int(n as u64) as i64).collect()
}

/// Settle a round (`rules.ts`, `settle`). Seats are ranked by card plus slip; a total past the
/// floor is out (no floor when it is 0). Place k takes `parts[k]`; seats level on a total pool the
/// parts of the places they span and split them evenly, each `floor(pot × pooled / (all parts ×
/// seats level))`. What rounding leaves, and the parts of a place nobody takes, roll into the next
/// pot; after the last round they are lost. A burned card is out, whatever its total.
pub fn settle(
    cards: &[i64],
    kick: &[i64],
    pot: i64,
    parts: &[i64],
    last: bool,
    floor: i64,
    burned: &[bool],
) -> Outcome {
    settle_as::<0>(cards, kick, pot, parts, last, floor, burned)
}

fn settle_as<const M: u8>(
    cards: &[i64],
    kick: &[i64],
    pot: i64,
    parts: &[i64],
    last: bool,
    floor: i64,
    burned: &[bool],
) -> Outcome {
    let n = cards.len();
    let totals: Vec<i64> = (0..n)
        .map(|s| cards[s] + kick.get(s).copied().unwrap_or(0))
        .collect();
    let burned: Vec<bool> = (0..n)
        .map(|s| burned.get(s).copied().unwrap_or(false))
        .collect();
    let out = |s: usize| {
        (burned[s] && M != mutant::BURN_RANKED)
            || floor > 0
                && if M == mutant::FLOOR_EDGE {
                    totals[s] >= floor
                } else {
                    totals[s] > floor
                }
    };
    let mut order: Vec<usize> = (0..n).filter(|&s| !out(s)).collect();
    order.sort_by(|&a, &b| totals[b].cmp(&totals[a]).then(a.cmp(&b)));
    let all: i64 = parts.iter().sum();
    let mut place = vec![0i64; n];
    let mut gains = vec![0i64; n];
    let mut held = vec![0i64; n];
    let mut at = 0;
    while at < order.len() {
        let group: Vec<usize> = if M == mutant::NO_POOL {
            vec![order[at]]
        } else {
            order
                .iter()
                .copied()
                .filter(|&s| totals[s] == totals[order[at]])
                .collect()
        };
        let pooled: i64 = (at..at + group.len())
            .map(|k| parts.get(k).copied().unwrap_or(0))
            .sum();
        for &s in &group {
            place[s] = at as i64 + 1;
            held[s] = pooled;
            // Whole numbers only; at most the pot, so it fits.
            gains[s] = (i128::from(pot) * i128::from(pooled)
                / (i128::from(all) * group.len() as i128)) as i64;
        }
        at += group.len();
    }
    let rest = pot - gains.iter().sum::<i64>();
    let lose = last || M == mutant::NO_CARRY;
    Outcome {
        cards: cards.to_vec(),
        kicks: kick.to_vec(),
        totals,
        burned,
        place,
        parts: held,
        gains,
        pot,
        carried: if lose { 0 } else { rest },
        lost: if lose { rest } else { 0 },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pick,
    Open,
    Pay,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Pick => "pick",
            Stage::Open => "open",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub n: usize,
    pub shape: Shape,
    pub round: u32,
    pub stage: Stage,
    /// The cards each seat has played, in round order.
    pub played: Vec<Vec<i64>>,
    /// Each seat's sealed card this round, 0 for none, or [`BURNED`] to burn its biggest.
    pub sealed: Vec<i64>,
    pub scores: Vec<i64>,
    pub pot: i64,
    /// The pot's measures: always 1 on the chain (`purse: 1`), kept because the state carries it.
    pub measure: i64,
    /// This round's floor, shown before the seats choose (0: none).
    pub floor: i64,
    pub out: Option<Outcome>,
    /// The last draw among seats level for a paid place: the higher ranks first; 0 for the rest.
    pub order: Vec<i64>,
}

fn rounds(s: &State) -> u32 {
    s.o.rounds as u32
}

fn weight_of<const M: u8>(o: &Options, shape: Shape, round: u32) -> i64 {
    if part_of(shape, round) == Part::Finish && M != mutant::FLAT_FINISH {
        o.finish
    } else {
        o.early
    }
}

/// A floor from the options' range, or 0 where the table has none.
fn floor_of(o: &Options, rng: &mut Rng) -> i64 {
    if o.floor_lo > 0 && o.floor_hi >= o.floor_lo {
        o.floor_lo + rng.int((o.floor_hi - o.floor_lo + 1) as u64) as i64
    } else {
        0
    }
}

/// A seat's cards left, low to high.
pub fn hand_of(s: &State, seat: Seat) -> Vec<i64> {
    (1..=HAND).filter(|r| !s.played[seat].contains(r)).collect()
}

/// The rules of Sprint with mutation `M` (0: the table as it is).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rules<const M: u8>;

/// Sprint, as the catalogue plays it.
pub type Sprint = Rules<0>;

impl<const M: u8> GameModule for Rules<M> {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Sprint"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: SEATS,
            default: SEATS,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        configure(options).map(|o| o.to_json())
    }

    fn init(&self, config: &HeatConfig, rng: &mut Rng) -> Result<State, String> {
        let o = configure(&config.options)?;
        let n = config.seats;
        if !(2..=SEATS).contains(&n) {
            return Err(format!("{ID} seats 2 to {SEATS}"));
        }
        let shape = shape_of(o.rounds as u32);
        // The first pot's measures, then the first floor, from the seating seed.
        let measure = 1 + rng.int(1) as i64;
        let floor = floor_of(&o, rng);
        Ok(State {
            pot: n as i64 * o.ante * measure * weight_of::<M>(&o, shape, 0),
            n,
            shape,
            round: 0,
            stage: Stage::Pick,
            played: vec![Vec::new(); n],
            sealed: vec![0; n],
            scores: vec![0; n],
            measure,
            floor,
            out: None,
            order: vec![0; n],
            o,
        })
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let ms = match s.stage {
            Stage::Pick => s.o.pick_ms,
            Stage::Open => s.o.open_ms,
            Stage::Pay => s.o.pay_ms,
            Stage::Done => 0,
        };
        let line = match s.stage {
            Stage::Pick => "PLAY A CARD",
            Stage::Open => "LAMPS DOWN",
            Stage::Pay | Stage::Done => "THE DEEPEST ABOVE THE FLOOR TAKE THE POT",
        };
        PhaseSpec {
            id: s.stage.as_str().into(),
            kind: if s.stage == Stage::Pick {
                PhaseKind::Act
            } else {
                PhaseKind::Show
            },
            line: line.into(),
            ms,
            sealed: s.stage == Stage::Pick,
            round: s.round,
            rounds: rounds(s),
            multiplier: 1,
            part: Some(part_of(s.shape, s.round).as_str()),
            grace_ms: None,
        }
    }

    fn legal(&self, s: &State, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Pick || seat >= s.n {
            return Vec::new();
        }
        const KEYS: &str = "asdfghjk";
        let hand = hand_of(s, seat);
        let burn = (!hand.is_empty()).then(|| ActionSpec {
            kind: BURN.into(),
            label: "Burn your biggest card".into(),
            keys: "x".into(),
            group: "Burn".into(),
            params: Vec::new(),
            targets: Some(vec!["burn".into()]),
            target_labels: None,
            blocked: None,
        });
        hand.into_iter()
            .map(|card| {
                let at = card as usize - 1;
                ActionSpec {
                    kind: card_key(card),
                    label: format!("Play {card}"),
                    keys: KEYS[at..=at].to_string(),
                    group: "Card".into(),
                    params: Vec::new(),
                    targets: Some(vec![format!("card{card}")]),
                    target_labels: None,
                    blocked: None,
                }
            })
            .chain(burn)
            .collect()
    }

    // A new card replaces the seat's card for the round.
    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Pick {
            return Err(Refusal::new("not now"));
        }
        if seat >= s.n {
            return Err(Refusal::new("no such seat"));
        }
        if action.kind == BURN {
            if hand_of(s, seat).is_empty() {
                return Err(Refusal::new("no card left"));
            }
            let mut next = s.clone();
            next.sealed[seat] = BURNED;
            return Ok(next);
        }
        let Some(card) = card_of(&action.kind) else {
            return Err(Refusal::new("no such card"));
        };
        if s.played[seat].contains(&card) {
            return Err(Refusal::new("played already"));
        }
        let mut next = s.clone();
        next.sealed[seat] = card;
        Ok(next)
    }

    // A seat that chose nothing plays its lowest card.
    fn idle(&self, s: &State, seat: Seat) -> Vec<Action> {
        if s.stage != Stage::Pick || seat >= s.n || s.sealed[seat] != 0 {
            return Vec::new();
        }
        let hand = hand_of(s, seat);
        let card = if M == mutant::IDLE_HIGH {
            hand.last()
        } else {
            hand.first()
        };
        card.map(|&c| vec![Action::new(&card_key(c))])
            .unwrap_or_default()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match s.stage {
            // The seal closes. Nothing is drawn: every card is fixed before any slip exists.
            Stage::Pick => (
                State {
                    stage: Stage::Open,
                    ..s.clone()
                },
                Vec::new(),
            ),
            Stage::Open => {
                // The slips are drawn now, after every seat has sealed. A burn spends the seat's
                // biggest card, out of the round.
                let burned: Vec<bool> = s.sealed.iter().map(|&c| c == BURNED).collect();
                let cards: Vec<i64> = (0..s.n)
                    .map(|seat| match s.sealed[seat] {
                        BURNED => hand_of(s, seat).last().copied().unwrap_or(0),
                        c => c,
                    })
                    .collect();
                let k = kicks::<M>(rng, s.n, s.o.kick);
                let out = settle_as::<M>(
                    &cards,
                    &k,
                    s.pot,
                    parts_for(s.o.places),
                    s.round + 1 == rounds(s),
                    s.floor,
                    &burned,
                );
                let scores = s
                    .scores
                    .iter()
                    .zip(&out.gains)
                    .map(|(v, g)| v + g)
                    .collect();
                (
                    State {
                        stage: Stage::Pay,
                        scores,
                        out: Some(out),
                        ..s.clone()
                    },
                    Vec::new(),
                )
            }
            Stage::Pay => {
                let Some(out) = &s.out else {
                    return (s.clone(), Vec::new());
                };
                let played: Vec<Vec<i64>> = s
                    .played
                    .iter()
                    .enumerate()
                    .map(|(seat, p)| {
                        let mut p = p.clone();
                        p.push(out.cards.get(seat).copied().unwrap_or(0));
                        p
                    })
                    .collect();
                let round = s.round + 1;
                if round >= rounds(s) {
                    // Seats level for a paid place: one last draw each, all different.
                    let tied = tied_for_paid(&s.scores, usize::from(PAID).min(s.n));
                    let mut order = vec![0i64; s.n];
                    if M != mutant::NO_TIE_DRAW {
                        let mut keys: Vec<i64> = (1..=tied.len() as i64).collect();
                        for i in (1..keys.len()).rev() {
                            let j = rng.int(i as u64 + 1) as usize;
                            keys.swap(i, j);
                        }
                        for (i, &seat) in tied.iter().enumerate() {
                            let at = if M == mutant::TIE_KEYS_REVERSED {
                                tied.len() - 1 - i
                            } else {
                                i
                            };
                            order[seat] = keys[at];
                        }
                    }
                    return (
                        State {
                            stage: Stage::Done,
                            played,
                            order,
                            ..s.clone()
                        },
                        Vec::new(),
                    );
                }
                // The next pot's measures and floor come from this round's seed, after its seal.
                let (measure, floor) = if M == mutant::FLOOR_FIRST {
                    let floor = floor_of(&s.o, rng);
                    (1 + rng.int(1) as i64, floor)
                } else {
                    let measure = 1 + rng.int(1) as i64;
                    (measure, floor_of(&s.o, rng))
                };
                let pot = out.carried
                    + s.n as i64 * s.o.ante * measure * weight_of::<M>(&s.o, s.shape, round);
                (
                    State {
                        round,
                        stage: Stage::Pick,
                        played,
                        sealed: vec![0; s.n],
                        out: None,
                        measure,
                        floor,
                        pot,
                        ..s.clone()
                    },
                    Vec::new(),
                )
            }
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let own = seat.filter(|&x| x < s.n);
        let left: Vec<Vec<i64>> = (0..s.n).map(|k| hand_of(s, k)).collect();
        let mine = own
            .filter(|&x| s.stage == Stage::Pick && s.sealed[x] != 0)
            .map(|x| s.sealed[x]);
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
            ("part", Json::from(part_of(s.shape, s.round).as_str())),
            ("weight", Json::Int(weight_of::<M>(&s.o, s.shape, s.round))),
            (
                "weights",
                Json::arr((0..rounds(s)).map(|r| weight_of::<M>(&s.o, s.shape, r))),
            ),
            ("pot", Json::Int(s.pot)),
            ("measure", Json::Int(s.measure)),
            ("purse", Json::Int(1)),
            ("floor", Json::Int(s.floor)),
            ("floors", Json::arr([s.o.floor_lo, s.o.floor_hi])),
            ("kick", Json::Int(s.o.kick)),
            ("parts", read::ints_json(parts_for(s.o.places))),
            (
                "left",
                Json::Arr(left.iter().map(|l| read::ints_json(l)).collect()),
            ),
            (
                "hand",
                own.map_or_else(|| Json::Arr(Vec::new()), |x| read::ints_json(&left[x])),
            ),
            ("mine", mine.map_or(Json::Null, Json::Int)),
            ("sealed", Json::arr(s.sealed.iter().map(|&c| c != 0))),
            (
                "result",
                match (&s.out, s.stage) {
                    (Some(out), Stage::Pay | Stage::Done) => out.to_json(),
                    _ => Json::Null,
                },
            ),
        ])
    }

    fn scores(&self, s: &State) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &State) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, seats: usize) -> Option<u8> {
        Some(PAID.min(seats as u8))
    }

    fn ready(&self, s: &State, seat: Seat) -> Option<bool> {
        Some(s.stage != Stage::Pick || s.sealed.get(seat).is_some_and(|&c| c != 0))
    }

    fn tiebreak(&self, s: &State) -> Option<Vec<i64>> {
        Some(s.order.clone())
    }

    fn state_json(&self, s: &State) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("n", Json::from(s.n)),
            (
                "shape",
                Json::obj([
                    ("opening", Json::from(s.shape.opening)),
                    ("middle", Json::from(s.shape.middle)),
                    ("finish", Json::from(s.shape.finish)),
                ]),
            ),
            ("round", Json::from(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            (
                "played",
                Json::Arr(s.played.iter().map(|p| read::ints_json(p)).collect()),
            ),
            ("sealed", read::ints_json(&s.sealed)),
            ("scores", read::ints_json(&s.scores)),
            ("pot", Json::Int(s.pot)),
            ("measure", Json::Int(s.measure)),
            ("floor", Json::Int(s.floor)),
            ("out", s.out.as_ref().map_or(Json::Null, Outcome::to_json)),
            ("order", read::ints_json(&s.order)),
        ])
    }
}

/// What round `round`'s pot is multiplied by: `finish` in the last third, `early` before it.
pub fn weight(o: &Options, round: u32) -> i64 {
    weight_of::<0>(o, shape_of(o.rounds as u32), round)
}

/// The sum of every seat's ante over the heat: the most the scores can add up to.
pub fn antes(o: &Options, seats: usize) -> i64 {
    let shape = shape_of(o.rounds as u32);
    (0..o.rounds as u32)
        .map(|r| o.ante * weight_of::<0>(o, shape, r) * seats as i64)
        .sum()
}

/// `state_json` read back. None if the JSON is not a state this game writes, or holds amounts no
/// heat of these options could reach.
pub fn state_from_json(j: &Json) -> Option<State> {
    let o = configure(j.get("o")?).ok()?;
    let n = read::index(j, "n")?;
    if !(2..=SEATS).contains(&n) {
        return None;
    }
    let shape = shape_of(o.rounds as u32);
    let s = State {
        n,
        shape,
        round: u32::try_from(read::int(j, "round")?).ok()?,
        stage: match j.get("stage")?.as_str()? {
            "pick" => Stage::Pick,
            "open" => Stage::Open,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        },
        played: read::lists(j.get("played")?, read::ints)?,
        sealed: read::ints(j.get("sealed")?)?,
        scores: read::ints(j.get("scores")?)?,
        pot: read::int(j, "pot")?,
        measure: read::int(j, "measure")?,
        floor: read::int(j, "floor")?,
        out: read::nullable(j.get("out")?, Outcome::from_json)?,
        order: read::ints(j.get("order")?)?,
        o,
    };
    let most = antes(&s.o, n);
    let card = |c: &i64| (1..=HAND).contains(c);
    let sized = s.scores.len() == n
        && s.played.len() == n
        && s.sealed.len() == n
        && s.order.len() == n
        && s.round < rounds(&s)
        && s.played.iter().all(|p| {
            p.len() <= s.o.rounds as usize
                && p.iter().all(card)
                && (1..p.len()).all(|i| !p[..i].contains(&p[i]))
        })
        && s.sealed.iter().all(|&c| c == 0 || c == BURNED || card(&c))
        && s.out.as_ref().is_none_or(|out| {
            [
                &out.cards,
                &out.kicks,
                &out.totals,
                &out.place,
                &out.parts,
                &out.gains,
            ]
            .iter()
            .all(|v| v.len() == n)
                && out.burned.len() == n
        });
    let bounded = (0..=most).contains(&s.pot)
        && s.measure == 1
        && (s.floor == 0 || (s.o.floor_lo..=s.o.floor_hi).contains(&s.floor))
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && s.order.iter().all(|k| (0..=n as i64).contains(k))
        && s.out.as_ref().is_none_or(|out| {
            out.cards.iter().all(|c| (0..=HAND).contains(c))
                && out.kicks.iter().all(|k| (0..=s.o.kick).contains(k))
                && out.place.iter().all(|p| (0..=n as i64).contains(p))
                && out.parts.iter().all(|p| (0..=10).contains(p))
                && (0..=most).contains(&out.pot)
                && (0..=most).contains(&out.carried)
                && (0..=most).contains(&out.lost)
                && out.gains.iter().all(|g| (0..=most).contains(g))
        });
    (sized && bounded && Sprint::default().state_json(&s) == *j).then_some(s)
}

/// What a seat's device seals for the round: its card, once. The newest action the engine would
/// refuse is refused with the game's reason, and the device keeps what it had sealed; earlier
/// refused actions are left out.
pub fn sealed_list(s: &State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
    let game = Sprint::default();
    let mut state = s.clone();
    let mut newest = Ok(());
    for action in actions {
        newest = match check_action(&game.legal(&state, seat), action) {
            Some(why) => Err(why),
            None => game
                .apply(&state, seat, action, 0)
                .map(|next| state = next)
                .map_err(|r| r.refused),
        };
    }
    newest?;
    Ok(match state.sealed.get(seat) {
        Some(&BURNED) => vec![Action::new(BURN)],
        Some(&c) if c > 0 => vec![Action::new(&card_key(c))],
        _ => Vec::new(),
    })
}

/// The house seat (`app/games/sprint/src/strategies.ts`, `house`): the card 4 under the floor
/// (the floor less the largest slip) if held, else 3 under; with neither, a card drawn with weight
/// its distance from that depth, so the card that fits worst is the likeliest thrown away.
pub fn house(s: &State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Pick || seat >= s.n {
        return Vec::new();
    }
    let hand = hand_of(s, seat);
    if hand.is_empty() {
        return Vec::new();
    }
    let ideal = s.floor - s.o.kick;
    let card = if hand.contains(&ideal) {
        ideal
    } else if hand.contains(&(ideal + 1)) {
        ideal + 1
    } else {
        let weights: Vec<i64> = hand.iter().map(|&c| (c - ideal).abs()).collect();
        let total: i64 = weights.iter().sum();
        let mut at = rng.int(total.max(1) as u64) as i64;
        let mut pick = hand[hand.len() - 1];
        for (i, &w) in weights.iter().enumerate() {
            if at < w {
                pick = hand[i];
                break;
            }
            at -= w;
        }
        pick
    };
    vec![Action::new(&card_key(card))]
}

/// What is played for a seat that sealed and never revealed: it burns, so its biggest card left
/// is spent and out of the round. It takes no place from any seat, so silence after reading the
/// others' reveals cannot push a seat down or take a share of the pot out of the round; and it
/// scores nothing (the table layer's missed-opening rule). Drawn from nothing.
pub fn withheld(s: &State, seat: Seat) -> Vec<Action> {
    if s.stage != Stage::Pick || seat >= s.n || hand_of(s, seat).is_empty() {
        return Vec::new();
    }
    vec![Action::new(BURN)]
}
