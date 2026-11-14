//! Roulette with valued lanterns (GDD decisions 128 and 141; `app/games/roulette/src`). Every seat
//! holds lanterns worth 1 to the number of spins and plays each once. Each spin every seat puts the
//! same in and seals one lantern on one of fifteen spots (`long: 1`, the table's rule since
//! 2026-11-14: six halves, three thirds and six sixths; `long: 0`, the nine without the sixths); the
//! wheel spins after the seal; every seat on a winning spot takes a part of the pot in proportion to
//! its lantern's worth times its spot's number (2 a half, 3 a third, 6 a sixth), each spark counting
//! the lantern again (the table's rule has none since 2026-11-14: `sparks: 0`). A pot nobody wins
//! rolls over. A tie for a paid place is played off in one more spin with a spare lantern worth 1.
use crate::kit::{
    can_take, kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_ready, kit_round,
    kit_settle_tie, kit_tie, kit_undo, kit_view, part_of, pot_weight, rounds_of, shape_of,
    tied_for_paid, undo_specs, Keys, Kit, Part,
};
use crate::read;
use mine_core::{
    default_places, Action, ActionSpec, Cue, GameModule, HeatConfig, Json, ParamKind, ParamSpec,
    PhaseKind, PhaseSpec, Refusal, Rng, Seat, SeatRange,
};

pub const ID: &str = "skill-roulette";
pub const PITCH: &str =
    "Lanterns 1 to 8, each played once. Winning spots split the pot by lantern × spot.";
/// The wheel has 36 pockets, 1 to 36, and no zero.
pub const POCKETS: u64 = 36;
/// In the tie spin each tied seat plays one spare lantern worth 1.
const TIE_WORTH: i64 = 1;
/// The table's rule for the long shots (`long`), the TypeScript's default: the six sixths, since
/// 2026-11-14.
const LONG: i64 = 1;

const DAY: [i64; 18] = [
    1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
];

/// A spot's kind: a half wins one spin in 2 and counts 2x, a third one in 3 and 3x, a sixth (a
/// long shot) one in 6 and 6x.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotKind {
    Half,
    Third,
    Sixth,
}

/// One of the spots: its id, kind, label and its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub id: &'static str,
    pub kind: SpotKind,
    pub label: &'static str,
    pub key: &'static str,
}

impl Spot {
    /// What a seat on the spot counts for when the winners split the pot: 2 on a half, 3 on a
    /// third, 6 on a sixth. It wins one spin in as many.
    pub fn slice(&self) -> i64 {
        match self.kind {
            SpotKind::Half => 2,
            SpotKind::Third => 3,
            SpotKind::Sixth => 6,
        }
    }

    fn kind_str(&self) -> &'static str {
        match self.kind {
            SpotKind::Half => "half",
            SpotKind::Third => "third",
            SpotKind::Sixth => "sixth",
        }
    }
}

const fn spot(id: &'static str, kind: SpotKind, label: &'static str, key: &'static str) -> Spot {
    Spot {
        id,
        kind,
        label,
        key,
    }
}

/// The nine spots, then the six sixths a table with the long shots (`long: 1`) has after them.
pub const ALL_SPOTS: [Spot; 15] = [
    spot("day", SpotKind::Half, "DAY", "d"),
    spot("night", SpotKind::Half, "NIGHT", "n"),
    spot("even", SpotKind::Half, "EVEN", "e"),
    spot("odd", SpotKind::Half, "ODD", "o"),
    spot("low", SpotKind::Half, "1-18", "l"),
    spot("high", SpotKind::Half, "19-36", "h"),
    spot("dozen-1", SpotKind::Third, "1-12", "f"),
    spot("dozen-2", SpotKind::Third, "13-24", "s"),
    spot("dozen-3", SpotKind::Third, "25-36", "t"),
    spot("six-1", SpotKind::Sixth, "1-6", "1"),
    spot("six-2", SpotKind::Sixth, "7-12", "2"),
    spot("six-3", SpotKind::Sixth, "13-18", "3"),
    spot("six-4", SpotKind::Sixth, "19-24", "4"),
    spot("six-5", SpotKind::Sixth, "25-30", "5"),
    spot("six-6", SpotKind::Sixth, "31-36", "6"),
];

/// The spots of a table: the nine, and with `long` the six sixths after them.
pub fn spots_of(long: i64) -> &'static [Spot] {
    if long == 1 {
        &ALL_SPOTS
    } else {
        &ALL_SPOTS[..9]
    }
}

pub fn spot_by_id(id: &str) -> Option<&'static Spot> {
    ALL_SPOTS.iter().find(|s| s.id == id)
}

pub fn is_day(pocket: i64) -> bool {
    DAY.contains(&pocket)
}

/// Whether the spot wins on this pocket.
pub fn covers(id: &str, p: i64) -> bool {
    match id {
        "day" => is_day(p),
        "night" => !is_day(p),
        "even" => p % 2 == 0,
        "odd" => p % 2 == 1,
        "low" => p <= 18,
        "high" => p >= 19,
        "dozen-1" => p <= 12,
        "dozen-2" => (13..=24).contains(&p),
        "dozen-3" => p >= 25,
        "six-1" => (1..=6).contains(&p),
        "six-2" => (7..=12).contains(&p),
        "six-3" => (13..=18).contains(&p),
        "six-4" => (19..=24).contains(&p),
        "six-5" => (25..=30).contains(&p),
        "six-6" => (31..=36).contains(&p),
        _ => false,
    }
}

fn pocket_tone(p: i64) -> &'static str {
    if is_day(p) {
        "day"
    } else {
        "night"
    }
}

/// The pocket as the table calls it: "17 NIGHT".
pub fn pocket_name(p: i64) -> String {
    format!("{p} {}", pocket_tone(p).to_uppercase())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Spins in a heat, and the lanterns a seat holds (worth 1 to `spins`).
    pub spins: i64,
    /// What every seat puts into the pot each spin; times `finish` in the finish.
    pub ante: i64,
    /// The most sparks a seat holds: none, the table's rule since 2026-11-14.
    pub sparks: i64,
    /// What the pot is multiplied by in the finish.
    pub finish: i64,
    /// 0: a winning lantern's shares are worth × spot number; 1: worth + spot number.
    pub add: i64,
    /// 1: the six sixths (6x) beside the nine spots; 0: the nine alone.
    pub long: i64,
    pub bet_ms: i64,
    pub spin_ms: i64,
    pub reveal_ms: i64,
    pub pay_ms: i64,
}

/// Check a heat's options and fill in the defaults. Narrower than the TypeScript in one way: the
/// opening's ante is the whole ante (`opening: 100`), so no ante is a fraction.
pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(
        o,
        &[
            "spins", "ante", "sparks", "finish", "add", "opening", "long", "betMs", "spinMs",
            "revealMs", "payMs",
        ],
    )?;
    read::option(o, "opening", 100, 100, 100)?;
    Ok(Options {
        spins: read::option(o, "spins", 3, 9, 8)?,
        ante: read::option(o, "ante", 1, 1_000_000, 100)?,
        sparks: read::option(o, "sparks", 0, 5, 0)?,
        finish: read::option(o, "finish", 1, 5, 3)?,
        add: read::option(o, "add", 0, 1, 0)?,
        long: read::option(o, "long", 0, 1, LONG)?,
        bet_ms: read::option(o, "betMs", 100, 120_000, 15_000)?,
        spin_ms: read::option(o, "spinMs", 0, 60_000, 6000)?,
        reveal_ms: read::option(o, "revealMs", 0, 5_000, 150)?,
        pay_ms: read::option(o, "payMs", 0, 60_000, 4200)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("spins", Json::Int(self.spins)),
            ("ante", Json::Int(self.ante)),
            ("sparks", Json::Int(self.sparks)),
            ("finish", Json::Int(self.finish)),
            ("add", Json::Int(self.add)),
            ("opening", Json::Int(100)),
            ("long", Json::Int(self.long)),
            ("betMs", Json::Int(self.bet_ms)),
            ("spinMs", Json::Int(self.spin_ms)),
            ("revealMs", Json::Int(self.reveal_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

/// A choice: a lantern of `worth` on `spot`, as one key, `day/5`.
pub fn key_of(spot: &str, worth: i64) -> String {
    format!("{spot}/{worth}")
}

pub fn parse_key(key: Option<&str>) -> Option<(&'static Spot, i64)> {
    let (spot, w) = key?.split_once('/')?;
    let worth: i64 = w.parse().ok()?;
    // Only a key this module wrote: a whole worth with no sign or padding.
    ((1..=9).contains(&worth) && w == worth.to_string()).then_some(())?;
    Some((spot_by_id(spot)?, worth))
}

/// What a lantern counts for if it wins: worth × number (or worth + number), the lantern counted
/// again for each spark.
pub fn slice_of(key: Option<&str>, sparks: i64, add: bool) -> i64 {
    let Some((spot, worth)) = parse_key(key) else {
        return 0;
    };
    let worth = worth * (1 + sparks);
    if add {
        worth + spot.slice()
    } else {
        worth * spot.slice()
    }
}

/// A seat's shares in a spin: its lantern's slice if its spot covers the pocket, else none.
pub fn shares_of(key: Option<&str>, sparks: i64, pocket: i64, add: bool) -> i64 {
    match parse_key(key) {
        Some((spot, _)) if covers(spot.id, pocket) => slice_of(key, sparks, add),
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpinResult {
    pub round: u32,
    pub pocket: i64,
    pub picks: Vec<Option<String>>,
    pub sparks: Vec<i64>,
    /// The pot that was played for.
    pub pot: i64,
    pub shares: Vec<i64>,
    pub gains: Vec<i64>,
    /// What nobody took: the whole pot when no seat won, else what the division left over.
    pub left: i64,
}

/// Every seat whose spot covers the pocket takes a part of the pot in proportion to its shares,
/// rounded down; a pot nobody wins, and what the rounding leaves, stays for the next spin.
pub fn settle(
    picks: &[Option<String>],
    sparks: &[i64],
    pocket: i64,
    pot: i64,
    round: u32,
    add: bool,
) -> SpinResult {
    let shares: Vec<i64> = picks
        .iter()
        .enumerate()
        .map(|(seat, p)| {
            shares_of(
                p.as_deref(),
                sparks.get(seat).copied().unwrap_or(0),
                pocket,
                add,
            )
        })
        .collect();
    let total: i128 = shares.iter().map(|&s| i128::from(s)).sum();
    let gains: Vec<i64> = shares
        .iter()
        .map(|&s| {
            if total == 0 {
                0
            } else {
                // At most the pot, so it fits.
                (i128::from(pot) * i128::from(s) / total) as i64
            }
        })
        .collect();
    let left = pot - gains.iter().sum::<i64>();
    SpinResult {
        round,
        pocket,
        picks: picks.to_vec(),
        sparks: sparks.to_vec(),
        pot,
        shares,
        gains,
        left,
    }
}

impl SpinResult {
    fn to_json(&self) -> Json {
        Json::obj([
            ("round", Json::from(self.round)),
            ("pocket", Json::Int(self.pocket)),
            ("picks", read::choices_json(&self.picks)),
            ("sparks", read::ints_json(&self.sparks)),
            ("pot", Json::Int(self.pot)),
            ("shares", read::ints_json(&self.shares)),
            ("gains", read::ints_json(&self.gains)),
            ("left", Json::Int(self.left)),
        ])
    }

    fn from_json(j: &Json) -> Option<SpinResult> {
        Some(SpinResult {
            round: u32::try_from(read::int(j, "round")?).ok()?,
            pocket: read::int(j, "pocket")?,
            picks: read::choices(j.get("picks")?)?,
            sparks: read::ints(j.get("sparks")?)?,
            pot: read::int(j, "pot")?,
            shares: read::ints(j.get("shares")?)?,
            gains: read::ints(j.get("gains")?)?,
            left: read::int(j, "left")?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Bet,
    Spin,
    Pay,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Bet => "bet",
            Stage::Spin => "spin",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub seats: usize,
    pub round: u32,
    pub stage: Stage,
    pub scores: Vec<i64>,
    /// This spin's pot: what every seat put in, and what rolled over.
    pub pot: i64,
    pub carried: i64,
    /// The current spin's result, from the close of betting until the next close.
    pub spin: Option<SpinResult>,
    /// Every spin that has been paid: what the seats chose.
    pub history: Vec<Vec<Option<String>>>,
    pub pockets: Vec<i64>,
    /// The lantern worths each seat still holds, in public.
    pub left: Vec<Vec<i64>>,
    pub kit: Kit,
}

/// The pot's weight: the table's finish weight in the finish, else 1.
fn weight_of(s: &State, round: u32) -> i64 {
    if pot_weight(s.kit.shape, round) > 1 {
        s.o.finish
    } else {
        1
    }
}

/// What every seat puts in for `round`: nothing in the tie spin.
pub fn ante_of(s: &State, round: u32) -> i64 {
    if s.kit.tie.is_some() {
        0
    } else {
        s.o.ante * weight_of(s, round)
    }
}

/// How many places a table of `seats` pays: the framework's default.
pub fn paid_of(seats: usize) -> usize {
    default_places(seats) as usize
}

/// The worths a seat may play now: what it holds, low to high, or the spare in the tie spin.
pub fn playable(s: &State, seat: Seat) -> Vec<i64> {
    if s.kit.tie.is_some() {
        return vec![TIE_WORTH];
    }
    let mut w = s.left[seat].clone();
    w.sort_unstable();
    w.dedup();
    w
}

fn land_ms(o: &Options) -> i64 {
    (o.spin_ms - 700).max(0)
}

fn landing_ms(o: &Options, n: i64) -> i64 {
    if n == 0 {
        0
    } else {
        n * o.reveal_ms + 300
    }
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

fn bet_cues(s: &State) -> Vec<Cue> {
    let mut cues = ante_cues(s.seats, ante_of(s, s.round));
    for (seat, &n) in s.kit.landed.iter().enumerate() {
        if n > 0 {
            cues.push(Cue::new("spark", 120, 600).seat(seat).amount(n));
        }
    }
    cues
}

fn close_bets(s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
    let pocket = rng.int(POCKETS) as i64 + 1;
    let picks = s.kit.choice.clone();
    let spin = settle(&picks, &s.kit.backed, pocket, s.pot, s.round, s.o.add == 1);
    let land = land_ms(&s.o);
    let mut cues = vec![Cue::new("close", 0, 400).text("NO MORE BETS")];
    // The lanterns open one seat at a time, each with its worth and its sparks.
    let mut n = 0;
    for (seat, key) in picks.iter().enumerate() {
        if let Some((spot, worth)) = parse_key(key.as_deref()) {
            let mut cue = Cue::new("reveal", 400 + s.o.reveal_ms * n, 420)
                .seat(seat)
                .target(spot.id)
                .text(worth.to_string());
            if s.kit.backed[seat] > 0 {
                cue = cue.amount(s.kit.backed[seat]);
            }
            cues.push(cue);
            n += 1;
        }
    }
    // The wheel turns once every lantern is down.
    let at = landing_ms(&s.o, n);
    cues.push(Cue::new("spin", at, land).amount(pocket));
    let won: Vec<&str> = spots_of(s.o.long)
        .iter()
        .filter(|sp| covers(sp.id, pocket))
        .map(|sp| sp.id)
        .collect();
    cues.push(
        Cue::new("draw", at + land, s.o.spin_ms - land)
            .amount(pocket)
            .text(pocket_name(pocket))
            .data(Json::obj([
                ("tone", Json::from(pocket_tone(pocket))),
                ("spots", Json::arr(won)),
            ])),
    );
    // A placed lantern is spent (the tie spin's spare is not one of them).
    let mut left = s.left.clone();
    if s.kit.tie.is_none() {
        for (seat, key) in picks.iter().enumerate() {
            if let Some((_, worth)) = parse_key(key.as_deref()) {
                if let Some(i) = left[seat].iter().position(|&w| w == worth) {
                    left[seat].remove(i);
                }
            }
        }
    }
    let mut pockets = s.pockets.clone();
    pockets.push(pocket);
    let next = State {
        stage: Stage::Spin,
        spin: Some(spin),
        pockets,
        left,
        kit: kit_open(&s.kit),
        ..s.clone()
    };
    (next, cues)
}

fn pay(s: &State) -> (State, Vec<Cue>) {
    let Some(spin) = &s.spin else {
        return (s.clone(), Vec::new());
    };
    let mut history = s.history.clone();
    history.push(spin.picks.clone());
    if s.kit.tie.is_some() {
        // The tie spin moves no score: its result orders the tied seats.
        let keys: Vec<i64> = spin
            .picks
            .iter()
            .enumerate()
            .map(|(seat, p)| {
                shares_of(
                    p.as_deref(),
                    spin.sparks.get(seat).copied().unwrap_or(0),
                    spin.pocket,
                    s.o.add == 1,
                )
            })
            .collect();
        let next = State {
            stage: Stage::Pay,
            history,
            kit: kit_settle_tie(&s.kit, &keys),
            ..s.clone()
        };
        return (next, vec![Cue::new("rank", 300, 500)]);
    }
    let scores: Vec<i64> = s
        .scores
        .iter()
        .zip(&spin.gains)
        .map(|(score, gain)| score + gain)
        .collect();
    let mut cues = Vec::new();
    for (seat, &gain) in spin.gains.iter().enumerate() {
        if gain > 0 {
            cues.push(Cue::new("win", 0, 1200).seat(seat).amount(gain));
            cues.push(
                Cue::new("score", 150 + seat as i64 * 60, 700)
                    .seat(seat)
                    .amount(gain),
            );
        } else if spin.picks[seat].is_some() {
            cues.push(Cue::new("lose", 0, 900).seat(seat));
        }
    }
    if spin.gains.iter().all(|&g| g == 0) {
        cues.push(Cue::new("callout", 0, 1200).text("NOBODY WON. THE POT ROLLS OVER"));
    }
    let mut order: Vec<Seat> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].cmp(&scores[a]).then(a.cmp(&b)));
    cues.push(
        Cue::new("rank", s.o.pay_ms.min(900), 500).data(Json::obj([("order", Json::arr(order))])),
    );
    let next = State {
        stage: Stage::Pay,
        scores,
        history,
        ..s.clone()
    };
    (next, cues)
}

fn next_spin(s: &State) -> (State, Vec<Cue>) {
    let done = || State {
        stage: Stage::Done,
        ..s.clone()
    };
    if s.kit.tie.is_some() {
        return (done(), Vec::new());
    }
    let round = s.round + 1;
    let carried = s.spin.as_ref().map_or(0, |spin| spin.left);
    if i64::from(round) >= s.o.spins {
        // A tie for a paid place is played off: one more spin among the tied seats.
        let tied = tied_for_paid(&s.scores, paid_of(s.seats));
        if tied.len() < 2 {
            return (done(), Vec::new());
        }
        let kit = kit_tie(&s.kit, &tied);
        let next = State {
            round: rounds_of(kit.shape),
            stage: Stage::Bet,
            pot: 0,
            carried: 0,
            kit,
            ..s.clone()
        };
        let mut cues = vec![Cue::new("callout", 0, 900).text("TIED: ONE MORE SPIN")];
        cues.extend(bet_cues(&next));
        return (next, cues);
    }
    let mut next = State {
        round,
        stage: Stage::Bet,
        pot: 0,
        carried,
        kit: kit_round(&s.kit, round),
        ..s.clone()
    };
    next.pot = carried + ante_of(&next, round) * s.seats as i64;
    let cues = bet_cues(&next);
    (next, cues)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Roulette;

impl GameModule for Roulette {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Roulette"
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
        let kit = kit_init(n, shape_of(o.spins as u32), o.sparks);
        let worths: Vec<i64> = (1..=o.spins).collect();
        Ok(State {
            seats: n,
            round: 0,
            stage: Stage::Bet,
            scores: vec![0; n],
            pot: o.ante * n as i64,
            carried: 0,
            spin: None,
            history: Vec::new(),
            pockets: Vec::new(),
            left: vec![worths; n],
            kit,
            o,
        })
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let tie = s.kit.tie.is_some();
        let (id, kind, line, ms) = match s.stage {
            Stage::Bet => (
                "bet",
                PhaseKind::Act,
                if tie {
                    "TIED: ONE MORE SPIN".to_string()
                } else {
                    "CHOOSE".to_string()
                },
                s.o.bet_ms,
            ),
            Stage::Spin => {
                let placed = s
                    .spin
                    .as_ref()
                    .map_or(0, |spin| spin.picks.iter().flatten().count());
                (
                    "spin",
                    PhaseKind::Show,
                    "SEALED".to_string(),
                    400 + landing_ms(&s.o, placed as i64) + s.o.spin_ms,
                )
            }
            Stage::Pay | Stage::Done => (
                "pay",
                PhaseKind::Show,
                s.spin
                    .as_ref()
                    .map_or_else(|| "HEAT OVER".to_string(), |spin| pocket_name(spin.pocket)),
                s.o.pay_ms,
            ),
        };
        kit_phase(
            &s.kit,
            PhaseSpec {
                id: id.into(),
                kind,
                line,
                ms,
                sealed: s.stage == Stage::Bet,
                round: s.round,
                rounds: s.o.spins as u32,
                multiplier: 1,
                part: None,
                grace_ms: None,
            },
        )
    }

    // One action for each spot, with the lantern's worth as its amount; the same lantern on the
    // same spot again backs it with a spark.
    fn legal(&self, s: &State, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Bet || seat >= s.seats || !kit_plays(&s.kit, seat) {
            return Vec::new();
        }
        let worths = playable(s, seat);
        let (Some(&min), Some(&max)) = (worths.first(), worths.last()) else {
            return Vec::new();
        };
        let param = ParamSpec {
            min: Some(min),
            max: Some(max),
            step: Some(1),
            ..ParamSpec::new("worth", ParamKind::Amount)
        };
        let mut specs: Vec<ActionSpec> = spots_of(s.o.long)
            .iter()
            .map(|sp| ActionSpec {
                kind: sp.id.into(),
                label: format!("Lantern on {}", sp.label),
                keys: sp.key.into(),
                group: "Bet".into(),
                params: vec![param.clone()],
                targets: Some(vec![sp.id.to_string()]),
                target_labels: None,
                blocked: None,
            })
            .collect();
        specs.extend(undo_specs(&s.kit, seat));
        specs
    }

    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Bet {
            return Err(Refusal::new("bets are closed"));
        }
        if seat >= s.seats {
            return Err(Refusal::new("no such seat"));
        }
        if !kit_plays(&s.kit, seat) {
            return Err(Refusal::new("not in this spin"));
        }
        if action.kind == "undo" {
            return Ok(State {
                kit: kit_undo(&s.kit, seat)?,
                ..s.clone()
            });
        }
        let Some(spot) = spots_of(s.o.long).iter().find(|sp| sp.id == action.kind) else {
            return Err(Refusal::new("no such spot"));
        };
        let Some(worth) = action.int("worth") else {
            return Err(Refusal::new("which lantern?"));
        };
        if !playable(s, seat).contains(&worth) {
            return Err(Refusal::new("lantern used"));
        }
        Ok(State {
            kit: kit_choose(&s.kit, seat, &key_of(spot.id, worth)),
            ..s.clone()
        })
    }

    // A seat that places nothing has put in like everyone, keeps its lanterns and takes nothing.
    fn idle(&self, _: &State, _: Seat) -> Vec<Action> {
        Vec::new()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match s.stage {
            Stage::Bet => close_bets(s, rng),
            Stage::Spin => pay(s),
            Stage::Pay => next_spin(s),
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let turning = s.stage == Stage::Spin;
        let hidden = s.stage == Stage::Bet;
        let own = seat.filter(|&x| x < s.seats);
        // The marks are on the lanterns: how many seats can still play each worth, and the viewer's spent ones.
        let can = can_take(
            &s.left
                .iter()
                .map(|l| l.iter().map(i64::to_string).collect())
                .collect::<Vec<Vec<String>>>(),
        );
        let spent: Vec<String> = own.map_or_else(Vec::new, |x| {
            (1..=s.o.spins)
                .filter(|w| !s.left[x].contains(w))
                .map(|w| w.to_string())
                .collect()
        });
        let picks = s.kit.opened.as_ref().map_or(&s.kit.choice, |o| &o.choice);
        let pick = own.and_then(|x| {
            if hidden {
                s.kit.choice[x].clone()
            } else {
                picks[x].clone()
            }
        });
        let shown: Vec<Option<String>> = if hidden {
            picks
                .iter()
                .enumerate()
                .map(|(i, p)| if Some(i) == own { p.clone() } else { None })
                .collect()
        } else {
            picks.clone()
        };
        let pockets = if turning {
            &s.pockets[..s.pockets.len().saturating_sub(1)]
        } else {
            &s.pockets[..]
        };
        Json::obj([
            ("round", Json::from(s.round)),
            ("spins", Json::Int(s.o.spins)),
            ("stage", Json::from(s.stage.as_str())),
            ("ante", Json::Int(ante_of(s, s.round))),
            ("weight", Json::Int(weight_of(s, s.round))),
            ("pot", Json::Int(s.pot)),
            ("carried", Json::Int(s.carried)),
            (
                "spots",
                Json::Arr(
                    spots_of(s.o.long)
                        .iter()
                        .map(|sp| {
                            Json::obj([
                                ("id", Json::from(sp.id)),
                                ("kind", Json::from(sp.kind_str())),
                                ("label", Json::from(sp.label)),
                                ("slice", Json::Int(sp.slice())),
                                ("oneIn", Json::Int(sp.slice())),
                                ("key", Json::from(sp.key)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("add", Json::Bool(s.o.add == 1)),
            ("pick", pick.map_or(Json::Null, Json::from)),
            (
                "placed",
                Json::arr(s.kit.choice.iter().map(Option::is_some)),
            ),
            ("picks", read::choices_json(&shown)),
            ("left", lists_json(&s.left)),
            (
                "last",
                match (&s.spin, turning) {
                    (Some(spin), false) => spin.to_json(),
                    _ => Json::Null,
                },
            ),
            (
                "history",
                Json::Arr(s.history.iter().map(|h| read::choices_json(h)).collect()),
            ),
            ("pockets", read::ints_json(pockets)),
            (
                "tie",
                s.kit
                    .tie
                    .as_ref()
                    .map_or(Json::Null, |t| read::seats_json(t)),
            ),
            ("paid", Json::from(paid_of(s.seats))),
            ("kit", kit_view(&s.kit, own, Some((can, spent)))),
        ])
    }

    fn scores(&self, s: &State) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &State) -> bool {
        s.stage == Stage::Done
    }

    fn ready(&self, s: &State, seat: Seat) -> Option<bool> {
        Some(
            s.stage != Stage::Bet
                || seat >= s.seats
                || kit_ready(&s.kit, seat)
                || playable(s, seat).is_empty(),
        )
    }

    fn tiebreak(&self, s: &State) -> Option<Vec<i64>> {
        Some(s.kit.order.clone())
    }

    fn state_json(&self, s: &State) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("seats", Json::from(s.seats)),
            ("round", Json::from(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            ("scores", read::ints_json(&s.scores)),
            ("pot", Json::Int(s.pot)),
            ("carried", Json::Int(s.carried)),
            (
                "spin",
                s.spin.as_ref().map_or(Json::Null, SpinResult::to_json),
            ),
            (
                "history",
                Json::Arr(s.history.iter().map(|h| read::choices_json(h)).collect()),
            ),
            ("pockets", read::ints_json(&s.pockets)),
            ("left", lists_json(&s.left)),
            ("kit", s.kit.to_json(Keys::Whole)),
        ])
    }
}

fn lists_json(v: &[Vec<i64>]) -> Json {
    Json::Arr(v.iter().map(|l| read::ints_json(l)).collect())
}

/// The sum of every seat's ante over the heat's spins: the most the scores can add up to.
pub fn antes(o: &Options, seats: usize) -> i64 {
    let shape = shape_of(o.spins as u32);
    (0..o.spins as u32)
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
    let seats = read::index(j, "seats")?;
    if !(2..=8).contains(&seats) {
        return None;
    }
    let s = State {
        seats,
        round: u32::try_from(read::int(j, "round")?).ok()?,
        stage: match j.get("stage")?.as_str()? {
            "bet" => Stage::Bet,
            "spin" => Stage::Spin,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        },
        scores: read::ints(j.get("scores")?)?,
        pot: read::int(j, "pot")?,
        carried: read::int(j, "carried")?,
        spin: read::nullable(j.get("spin")?, SpinResult::from_json)?,
        history: read::lists(j.get("history")?, read::choices)?,
        pockets: read::ints(j.get("pockets")?)?,
        left: read::lists(j.get("left")?, read::ints)?,
        kit: Kit::from_json(j.get("kit")?, seats, Keys::Whole)?,
        o,
    };
    let most = antes(&s.o, seats);
    let sized = s.scores.len() == seats
        && s.left.len() == seats
        && s.left
            .iter()
            .all(|l| l.len() as i64 <= s.o.spins && l.iter().all(|w| (1..=s.o.spins).contains(w)))
        && s.pockets.iter().all(|p| (1..=POCKETS as i64).contains(p))
        && s.spin.as_ref().is_none_or(|spin| {
            spin.picks.len() == seats
                && spin.sparks.len() == seats
                && spin.gains.len() == seats
                && spin.shares.len() == seats
        });
    let bounded = (0..=most).contains(&s.pot)
        && (0..=most).contains(&s.carried)
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && s.spin.as_ref().is_none_or(|spin| {
            (0..=most).contains(&spin.pot)
                && (0..=most).contains(&spin.left)
                && spin.gains.iter().all(|g| (0..=most).contains(g))
                && spin.sparks.iter().all(|b| (0..=5).contains(b))
        })
        && s.kit.shape == shape_of(s.o.spins as u32)
        && s.kit.cap == s.o.sparks;
    (sized && bounded && Roulette.state_json(&s) == *j).then_some(s)
}
