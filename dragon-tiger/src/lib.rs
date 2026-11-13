//! Social Dragon Tiger, ported from the app's `games/dragon-tiger/src` (`game.ts`, `cards.ts`).
//! Dragon's card is face up; every seat picks Dragon or Tiger in secret; Tiger's card is drawn
//! from the shoe, and the seats on the higher card split everyone's chips, so the fewer on a
//! side, the more each takes. The picks are sealed until they open together.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const PITCH: &str =
    "Pick Dragon or Tiger. The winners split everyone's chips, so the fewer on your side, the more you take.";
const RANK_NAMES: [&str; 13] = [
    "A", "2", "3", "4", "5", "6", "7", "8", "9", "10", "J", "Q", "K",
];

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

    fn name(self) -> &'static str {
        match self {
            Side::Dragon => "Dragon",
            Side::Tiger => "Tiger",
        }
    }

    pub fn parse(s: &str) -> Option<Side> {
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

/// A round's winner: a side, or a tie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Winner {
    Side(Side),
    Tie,
}

impl Winner {
    fn as_str(self) -> &'static str {
        match self {
            Winner::Side(s) => s.as_str(),
            Winner::Tie => "tie",
        }
    }

    fn parse(s: &str) -> Option<Winner> {
        if s == "tie" {
            return Some(Winner::Tie);
        }
        Side::parse(s).map(Winner::Side)
    }
}

/// A card: rank 1 (ace) to 13 (king), suit 0 to 3. Suits never rank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub rank: i64,
    pub suit: i64,
}

impl Card {
    fn to_json(self) -> Json {
        Json::obj([
            ("rank", Json::Int(self.rank)),
            ("suit", Json::Int(self.suit)),
        ])
    }

    fn from_json(j: &Json) -> Option<Card> {
        Some(Card {
            rank: j.get("rank")?.as_int()?,
            suit: j.get("suit")?.as_int()?,
        })
    }
}

fn rank_name(rank: i64) -> &'static str {
    usize::try_from(rank - 1)
        .ok()
        .and_then(|r| RANK_NAMES.get(r))
        .copied()
        .unwrap_or("?")
}

/// Take one card at random from a shoe of counts of the 52 faces (index suit * 13 + rank - 1).
/// None if the shoe is empty.
pub fn draw(shoe: &[i64], rng: &mut Rng) -> Option<(Card, Vec<i64>)> {
    let total: i64 = shoe.iter().sum();
    if total <= 0 {
        return None;
    }
    let mut at = rng.int(total as u64) as i64;
    let mut face = 0;
    while at >= shoe[face] {
        at -= shoe[face];
        face += 1;
    }
    let mut next = shoe.to_vec();
    next[face] -= 1;
    let card = Card {
        rank: (face % 13) as i64 + 1,
        suit: (face / 13) as i64,
    };
    Some((card, next))
}

/// The unseen cards below, above and level with Dragon's `rank`: Tiger's chances, as counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Odds {
    pub below: i64,
    pub above: i64,
    pub total: i64,
}

impl Odds {
    /// The TypeScript's `{dragon, tiger, tie}` of chances, each fraction as the chain carries one.
    fn to_json(self) -> Json {
        if self.total == 0 {
            return Json::obj([
                ("dragon", Json::Int(0)),
                ("tiger", Json::Int(0)),
                ("tie", Json::Int(1)),
            ]);
        }
        let tie = self.total - self.below - self.above;
        Json::obj([
            ("dragon", ppm(self.below, self.total)),
            ("tiger", ppm(self.above, self.total)),
            ("tie", ppm(tie, self.total)),
        ])
    }

    /// The side more likely to win. Dragon on a level shoe, as the TypeScript's `>` gives.
    pub fn favourite(self) -> Side {
        if self.above > self.below {
            Side::Tiger
        } else {
            Side::Dragon
        }
    }
}

pub fn odds_for(shoe: &[i64], rank: i64) -> Odds {
    let mut odds = Odds {
        below: 0,
        above: 0,
        total: 0,
    };
    for (face, &n) in shoe.iter().enumerate() {
        let r = (face % 13) as i64 + 1;
        odds.total += n;
        if r < rank {
            odds.below += n;
        } else if r > rank {
            odds.above += n;
        }
    }
    odds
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

/// The side that wins on `ranks` ranks or fewer, if there is one.
pub fn long_shot(rank: i64, ranks: i64) -> Option<Side> {
    if rank - 1 <= ranks && rank - 1 < 13 - rank {
        return Some(Side::Dragon);
    }
    if 13 - rank <= ranks && 13 - rank < rank - 1 {
        return Some(Side::Tiger);
    }
    None
}

/// What one of `on` seats takes when its side wins a pot of `pot`.
pub fn pay_each(pot: i64, on: i64) -> i64 {
    if on == 0 {
        0
    } else {
        pot.div_euclid(on)
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DtOptions {
    pub rounds: i64,
    pub weights: Vec<i64>,
    pub decks: i64,
    pub chips: i64,
    pub long_shot_ranks: i64,
    pub long_shot_times: i64,
    pub burn_edge: i64,
    pub tie_again: i64,
    pub pick_ms: i64,
    pub open_ms: i64,
    pub tiger_ms: i64,
    pub again_ms: i64,
    pub payout_ms: i64,
}

/// The whole-number options: key, least, most, default.
const WHOLE: [(&str, i64, i64, i64); 12] = [
    ("rounds", 1, 24, 8),
    ("decks", 2, 8, 8),
    ("chips", 1, 1000, 100),
    ("longShotRanks", 0, 5, 3),
    ("longShotTimes", 1, 5, 1),
    ("burnEdge", 0, 4, 3),
    ("tieAgain", 0, 1, 1),
    ("pickMs", 100, 60_000, 5000),
    ("openMs", 0, 60_000, 1100),
    ("tigerMs", 0, 60_000, 1500),
    ("againMs", 0, 60_000, 1100),
    ("payoutMs", 0, 60_000, 1400),
];

/// The second half of the heat is played for double.
pub fn default_weights(rounds: i64) -> Vec<i64> {
    (0..rounds)
        .map(|i| {
            if rounds > 1 && i >= (rounds + 1) / 2 {
                2
            } else {
                1
            }
        })
        .collect()
}

fn given<'a>(o: &'a Json, key: &str) -> Option<&'a Json> {
    o.get(key).filter(|v| !v.is_null())
}

/// Check a heat's options and fill in the defaults, with the TypeScript's messages. Narrower than
/// the TypeScript in one way: every round's weight must be a whole multiple of the first round's,
/// so that the phase's multiplier (`weight / weights[0]`) is a whole number, as the chain's phase
/// holds one. The default weights and every table's options are.
pub fn configure(options: &Json) -> Result<DtOptions, String> {
    let Some(map) = options.as_obj() else {
        return Err("options is an object".into());
    };
    if let Some(key) = map
        .keys()
        .find(|k| *k != "weights" && !WHOLE.iter().any(|(w, ..)| w == k))
    {
        return Err(format!("unknown option {key}"));
    }
    let whole = |key: &str| -> Result<i64, String> {
        let (_, min, max, default) = WHOLE.iter().find(|(k, ..)| *k == key).expect("a key");
        match given(options, key).map(Json::as_int) {
            None => Ok(*default),
            Some(Some(v)) if (*min..=*max).contains(&v) => Ok(v),
            Some(_) => Err(format!("{key} must be a whole number from {min} to {max}")),
        }
    };
    let rounds = whole("rounds")?;
    let weights = match given(options, "weights") {
        None => default_weights(rounds),
        Some(w) => w
            .as_arr()
            .filter(|w| w.len() as i64 == rounds)
            .and_then(|w| {
                w.iter()
                    .map(|x| x.as_int().filter(|x| (1..=10).contains(x)))
                    .collect::<Option<Vec<i64>>>()
            })
            .ok_or("weights needs one whole number from 1 to 10 for each round")?,
    };
    if weights.iter().any(|w| w % weights[0] != 0) {
        return Err("weights must each be a whole multiple of the first".into());
    }
    Ok(DtOptions {
        rounds,
        weights,
        decks: whole("decks")?,
        chips: whole("chips")?,
        long_shot_ranks: whole("longShotRanks")?,
        long_shot_times: whole("longShotTimes")?,
        burn_edge: whole("burnEdge")?,
        tie_again: whole("tieAgain")?,
        pick_ms: whole("pickMs")?,
        open_ms: whole("openMs")?,
        tiger_ms: whole("tigerMs")?,
        again_ms: whole("againMs")?,
        payout_ms: whole("payoutMs")?,
    })
}

impl DtOptions {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("rounds", Json::Int(self.rounds)),
            ("weights", Json::arr(self.weights.iter().copied())),
            ("decks", Json::Int(self.decks)),
            ("chips", Json::Int(self.chips)),
            ("longShotRanks", Json::Int(self.long_shot_ranks)),
            ("longShotTimes", Json::Int(self.long_shot_times)),
            ("burnEdge", Json::Int(self.burn_edge)),
            ("tieAgain", Json::Int(self.tie_again)),
            ("pickMs", Json::Int(self.pick_ms)),
            ("openMs", Json::Int(self.open_ms)),
            ("tigerMs", Json::Int(self.tiger_ms)),
            ("againMs", Json::Int(self.again_ms)),
            ("payoutMs", Json::Int(self.payout_ms)),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Pick,
    Open,
    Tiger,
    Payout,
    Done,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Pick => "pick",
            Stage::Open => "open",
            Stage::Tiger => "tiger",
            Stage::Payout => "payout",
            Stage::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "pick" => Stage::Pick,
            "open" => Stage::Open,
            "tiger" => Stage::Tiger,
            "payout" => Stage::Payout,
            "done" => Stage::Done,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundRecord {
    pub round: i64,
    pub chips: i64,
    pub dragon: Card,
    pub tiger: Card,
    pub winner: Winner,
    pub sides: Vec<Side>,
    pub pot: i64,
    pub gains: Vec<i64>,
}

fn sides_json(sides: &[Side]) -> Json {
    Json::arr(sides.iter().map(|s| s.as_str()))
}

fn read_sides(j: &Json) -> Option<Vec<Side>> {
    j.as_arr()?
        .iter()
        .map(|s| Side::parse(s.as_str()?))
        .collect()
}

fn ints(j: &Json) -> Option<Vec<i64>> {
    j.as_arr()?.iter().map(Json::as_int).collect()
}

impl RoundRecord {
    fn to_json(&self) -> Json {
        Json::obj([
            ("round", Json::Int(self.round)),
            ("chips", Json::Int(self.chips)),
            ("dragon", self.dragon.to_json()),
            ("tiger", self.tiger.to_json()),
            ("winner", Json::from(self.winner.as_str())),
            ("sides", sides_json(&self.sides)),
            ("pot", Json::Int(self.pot)),
            ("gains", Json::arr(self.gains.iter().copied())),
        ])
    }

    fn from_json(j: &Json) -> Option<RoundRecord> {
        Some(RoundRecord {
            round: j.get("round")?.as_int()?,
            chips: j.get("chips")?.as_int()?,
            dragon: Card::from_json(j.get("dragon")?)?,
            tiger: Card::from_json(j.get("tiger")?)?,
            winner: Winner::parse(j.get("winner")?.as_str()?)?,
            sides: read_sides(j.get("sides")?)?,
            pot: j.get("pot")?.as_int()?,
            gains: ints(j.get("gains")?)?,
        })
    }
}

/// A seat's pick, and when it last changed it, ms into the phase: picks open in that order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pick {
    pub side: Side,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DtState {
    pub o: DtOptions,
    pub seats: usize,
    pub round: i64,
    pub stage: Stage,
    pub shoe: Vec<i64>,
    pub dragon: Card,
    pub tiger: Option<Card>,
    /// Tiger cards of Dragon's rank that were dealt again this round.
    pub again: Vec<Card>,
    pub picks: Vec<Option<Pick>>,
    /// Set when the picks open.
    pub sides: Option<Vec<Side>>,
    pub scores: Vec<i64>,
    pub history: Vec<RoundRecord>,
}

fn weight(s: &DtState) -> i64 {
    s.o.weights.get(s.round as usize).copied().unwrap_or(1)
}

fn chips(s: &DtState) -> i64 {
    s.o.chips * weight(s)
}

fn winner_of(dragon: Card, tiger: Card) -> Winner {
    if tiger.rank > dragon.rank {
        Winner::Side(Side::Tiger)
    } else if tiger.rank < dragon.rank {
        Winner::Side(Side::Dragon)
    } else {
        Winner::Tie
    }
}

/// What the pot is multiplied by when each side wins.
fn times(s: &DtState) -> (i64, i64) {
    let long = if s.o.long_shot_times > 1 {
        long_shot(s.dragon.rank, s.o.long_shot_ranks)
    } else {
        None
    };
    let t = |side| {
        if long == Some(side) {
            s.o.long_shot_times
        } else {
            1
        }
    };
    (t(Side::Dragon), t(Side::Tiger))
}

fn times_of(s: &DtState, side: Side) -> i64 {
    let (d, t) = times(s);
    if side == Side::Dragon {
        d
    } else {
        t
    }
}

/// Dragon's card: the first from the shoe not too near either end. The cards passed over leave it.
fn deal_dragon(shoe: &[i64], edge: i64, rng: &mut Rng) -> (Card, Vec<i64>) {
    let mut left = shoe.to_vec();
    loop {
        let Some((card, next)) = draw(&left, rng) else {
            // An empty shoe: the TypeScript throws. No option the table allows reaches it.
            return (Card { rank: 7, suit: 0 }, left);
        };
        left = next;
        if card.rank > edge && card.rank <= 13 - edge {
            return (card, left);
        }
    }
}

/// The odds the seats picked on: Tiger's cards are put back in the shoe they are worked out from.
fn view_odds(s: &DtState) -> Odds {
    let mut shoe = s.shoe.clone();
    if let Some(t) = s.tiger {
        for c in s.again.iter().chain([&t]) {
            shoe[(c.suit * 13 + c.rank - 1) as usize] += 1;
        }
    }
    odds_for(&shoe, s.dragon.rank)
}

/// The app's `chalk` preset: always the favourite, the SIM.md's best preset (50.6% in the mixed
/// field, four of the eight seats where best response settles,
/// `docs/games/reference/dragon-tiger/SIM.md`). It was the house's play until `lane/fair`. It is a
/// function of public state, so a seat that knows it knows where the house stands before it picks:
/// against seven of it the other side is always free. Kept as a person's strategy for the
/// measurement (`chain/fair`).
pub fn chalk(s: &DtState, seat: Seat) -> Vec<Action> {
    if s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some() {
        return Vec::new();
    }
    vec![Action::new(
        odds_for(&s.shoe, s.dragon.rank).favourite().as_str(),
    )]
}

/// The parts of one a house seat's chance of the favourite is counted in.
pub const MIX_PARTS: i128 = 1024;

/// The one-round equilibrium of the split (the app's `equilibriumMix`, the `mixer` preset): the
/// chance, in [`MIX_PARTS`], that a seat takes the favourite when every seat of `seats` takes it
/// with that chance and none gains by changing it. `fav` and `dog` are each side's chance to win
/// (any common unit) and what its pot is multiplied by.
///
/// With the others on the favourite each with chance q, a seat there expects the pot times
/// `fav.1` over one more than a binomial count: (1 - (1 - q)^n) / (n q); on the other side
/// (1 - q^n) / (n (1 - q)). The edge `fav.0 fav.1 (1 - (1 - q)^n) / q - dog.0 dog.1 (1 - q^n) /
/// (1 - q)` falls as q rises; the chance is where it crosses zero, found by halving in whole
/// numbers: with q = x / P the edge times x (P - x) P^(n - 1) is `fav.0 fav.1 (P^n - (P - x)^n)
/// (P - x) - dog.0 dog.1 (P^n - x^n) x`, exact in i128 for every table the game allows.
pub fn equilibrium(fav: (i64, i64), dog: (i64, i64), seats: usize) -> i128 {
    let n = seats.clamp(1, 8) as u32;
    let (wf, wd) = (
        i128::from(fav.0) * i128::from(fav.1),
        i128::from(dog.0) * i128::from(dog.1),
    );
    // At the ends the edge is wf n - wd (nobody else on the favourite) and wf - wd n (everyone).
    if wf - wd * i128::from(n) >= 0 {
        return MIX_PARTS;
    }
    if wf * i128::from(n) - wd <= 0 {
        return 0;
    }
    let p = MIX_PARTS;
    let edge =
        |x: i128| wf * (p.pow(n) - (p - x).pow(n)) * (p - x) - wd * (p.pow(n) - x.pow(n)) * x;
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

/// The house seats' play since `lane/fair`: the one-round equilibrium mix ([`equilibrium`]),
/// drawn by each house seat on its own from the chain's seed when the seals open. A seat that
/// knows it knows the chance and not the draw, and at that chance either side is worth the same
/// to it, so it has nothing to read; seven house seats do not stand together. It is the chain's
/// own strategy, pinned by this crate's tests, not by the TypeScript (the app's house bots play a
/// mixed cast). Integer only: the draw is `rng.int(MIX_PARTS) < chance`.
pub fn house(s: &DtState, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some() {
        return Vec::new();
    }
    let odds = odds_for(&s.shoe, s.dragon.rank);
    let fav = odds.favourite();
    let dog = match fav {
        Side::Dragon => Side::Tiger,
        Side::Tiger => Side::Dragon,
    };
    let chance = |side| match side {
        Side::Dragon => odds.below,
        Side::Tiger => odds.above,
    };
    let x = equilibrium(
        (chance(fav), times_of(s, fav)),
        (chance(dog), times_of(s, dog)),
        s.seats,
    );
    let side = if (rng.int(MIX_PARTS as u64) as i128) < x {
        fav
    } else {
        dog
    };
    vec![Action::new(side.as_str())]
}

/// The state as `state_json` writes it, read back. None if it is not one.
pub fn state_from_json(j: &Json) -> Option<DtState> {
    let picks = j
        .get("picks")?
        .as_arr()?
        .iter()
        .map(|p| match p {
            Json::Null => Some(None),
            p => Some(Some(Pick {
                side: Side::parse(p.get("side")?.as_str()?)?,
                at: p.get("at")?.as_int()?,
            })),
        })
        .collect::<Option<_>>()?;
    let s = DtState {
        o: configure(j.get("o")?).ok()?,
        seats: usize::try_from(j.get("seats")?.as_int()?).ok()?,
        round: j.get("round")?.as_int()?,
        stage: Stage::parse(j.get("stage")?.as_str()?)?,
        shoe: ints(j.get("shoe")?)?,
        dragon: Card::from_json(j.get("dragon")?)?,
        tiger: match j.get("tiger")? {
            Json::Null => None,
            t => Some(Card::from_json(t)?),
        },
        again: j
            .get("again")?
            .as_arr()?
            .iter()
            .map(Card::from_json)
            .collect::<Option<_>>()?,
        picks,
        sides: match j.get("sides")? {
            Json::Null => None,
            x => Some(read_sides(x)?),
        },
        scores: ints(j.get("scores")?)?,
        history: j
            .get("history")?
            .as_arr()?
            .iter()
            .map(RoundRecord::from_json)
            .collect::<Option<_>>()?,
    };
    (s.shoe.len() == 52 && DragonTiger.state_json(&s) == *j).then_some(s)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DragonTiger;

impl GameModule for DragonTiger {
    type State = DtState;

    fn id(&self) -> &'static str {
        "dragon-tiger"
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

    fn init(&self, config: &HeatConfig, rng: &mut Rng) -> Result<DtState, String> {
        let o = configure(&config.options)?;
        let (dragon, shoe) = deal_dragon(&vec![o.decks; 52], o.burn_edge, rng);
        Ok(DtState {
            seats: config.seats,
            round: 0,
            stage: Stage::Pick,
            shoe,
            dragon,
            tiger: None,
            again: Vec::new(),
            picks: vec![None; config.seats],
            sides: None,
            scores: vec![0; config.seats],
            history: Vec::new(),
            o,
        })
    }

    fn phase(&self, s: &DtState) -> PhaseSpec {
        let o = &s.o;
        let (kind, line, ms) = match s.stage {
            Stage::Pick => (PhaseKind::Act, "DRAGON OR TIGER?".to_string(), o.pick_ms),
            Stage::Open => {
                let n = s
                    .sides
                    .as_ref()
                    .map_or(0, |x| x.iter().filter(|&&x| x == Side::Dragon).count());
                (
                    PhaseKind::Show,
                    format!("{n} ON DRAGON, {} ON TIGER", s.seats - n),
                    o.open_ms,
                )
            }
            Stage::Tiger => (
                PhaseKind::Show,
                "TIGER'S CARD".to_string(),
                o.tiger_ms + o.again_ms * s.again.len() as i64,
            ),
            Stage::Payout | Stage::Done => (
                PhaseKind::Show,
                match s.history.last().map(|r| r.winner) {
                    Some(Winner::Side(side)) => format!("{} WINS", side.name().to_uppercase()),
                    _ => "SAME CARD".to_string(),
                },
                o.payout_ms,
            ),
        };
        PhaseSpec {
            id: s.stage.as_str().into(),
            kind,
            line,
            ms,
            sealed: kind == PhaseKind::Act,
            round: s.round as u32,
            rounds: o.rounds as u32,
            multiplier: weight(s) / o.weights.first().copied().unwrap_or(1),
            part: None,
            grace_ms: None,
        }
    }

    fn legal(&self, s: &DtState, _: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Pick {
            return Vec::new();
        }
        [(Side::Dragon, "d"), (Side::Tiger, "t")]
            .iter()
            .map(|(side, key)| ActionSpec {
                kind: side.as_str().into(),
                label: side.name().into(),
                keys: (*key).into(),
                group: "Pick a side".into(),
                params: Vec::new(),
                targets: Some(vec![side.target()]),
                target_labels: None,
                blocked: None,
            })
            .collect()
    }

    fn apply(
        &self,
        s: &DtState,
        seat: Seat,
        action: &Action,
        ms_in: i64,
    ) -> Result<DtState, Refusal> {
        if seat >= s.seats {
            return Err(Refusal::new("no such seat"));
        }
        if s.stage != Stage::Pick {
            return Err(Refusal::new("not now"));
        }
        let Some(side) = Side::parse(&action.kind) else {
            return Err(Refusal::new("pick Dragon or Tiger"));
        };
        let mut next = s.clone();
        next.picks[seat] = Some(Pick { side, at: ms_in });
        Ok(next)
    }

    fn idle(&self, s: &DtState, _: Seat) -> Vec<Action> {
        if s.stage != Stage::Pick {
            return Vec::new();
        }
        vec![Action::new(
            odds_for(&s.shoe, s.dragon.rank).favourite().as_str(),
        )]
    }

    fn advance(&self, s: &DtState, rng: &mut Rng) -> (DtState, Vec<Cue>) {
        let o = &s.o;
        let mut cues = Vec::new();
        match s.stage {
            Stage::Pick => {
                let fav = odds_for(&s.shoe, s.dragon.rank).favourite();
                let sides: Vec<Side> = s.picks.iter().map(|p| p.map_or(fav, |p| p.side)).collect();
                let mut order: Vec<Seat> = (0..s.seats).collect();
                order.sort_by_key(|&seat| (s.picks[seat].map_or(o.pick_ms, |p| p.at), seat));
                // `Math.floor((openMs * 0.6) / seats)`: exact in whole numbers for every value an
                // option allows (checked over all of them; see GAMES.md).
                let step = 6 * o.open_ms / (10 * s.seats.max(1) as i64);
                for (i, &seat) in order.iter().enumerate() {
                    cues.push(
                        Cue::new("open", i as i64 * step, 300)
                            .seat(seat)
                            .target(sides[seat].target()),
                    );
                }
                for side in [Side::Dragon, Side::Tiger] {
                    let there: Vec<Seat> = (0..s.seats).filter(|&k| sides[k] == side).collect();
                    if there.len() == 1 && s.seats > 2 {
                        cues.push(
                            Cue::new("alone", s.seats as i64 * step, 400)
                                .seat(there[0])
                                .target(side.target())
                                .text(format!("Alone on {}", side.name())),
                        );
                    }
                }
                (
                    DtState {
                        stage: Stage::Open,
                        sides: Some(sides),
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Open => {
                let Some(mut d) = draw(&s.shoe, rng) else {
                    return (s.clone(), cues);
                };
                let mut again = Vec::new();
                while o.tie_again == 1 && d.0.rank == s.dragon.rank {
                    let at = again.len() as i64 * o.again_ms;
                    let deal = 6 * o.again_ms / 10;
                    cues.push(Cue::new("deal", at, deal).target("tiger"));
                    cues.push(
                        Cue::new("again", at + deal, 4 * o.again_ms / 10)
                            .target("tiger")
                            .text("Same card. Tiger draws again")
                            .data(d.0.to_json()),
                    );
                    again.push(d.0);
                    let Some(next) = draw(&d.1, rng) else {
                        return (s.clone(), cues);
                    };
                    d = next;
                }
                let at = again.len() as i64 * o.again_ms;
                let flip = 6 * o.tiger_ms / 10;
                let winner = winner_of(s.dragon, d.0);
                cues.push(Cue::new("deal", at, flip).target("tiger"));
                let (target, text) = match winner {
                    Winner::Tie => ("tiger".to_string(), "Same card".to_string()),
                    Winner::Side(w) => (w.target(), format!("{} wins", w.name())),
                };
                cues.push(
                    Cue::new("result", at + flip, o.tiger_ms - flip)
                        .target(target)
                        .text(text)
                        .data(d.0.to_json()),
                );
                (
                    DtState {
                        stage: Stage::Tiger,
                        shoe: d.1,
                        tiger: Some(d.0),
                        again,
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Tiger => {
                let (Some(sides), Some(tiger)) = (s.sides.clone(), s.tiger) else {
                    return (s.clone(), cues);
                };
                let winner = winner_of(s.dragon, tiger);
                let (on, pot) = match winner {
                    Winner::Tie => (0, 0),
                    Winner::Side(w) => (
                        sides.iter().filter(|&&x| x == w).count() as i64,
                        chips(s) * s.seats as i64 * times_of(s, w),
                    ),
                };
                let gains: Vec<i64> = sides
                    .iter()
                    .map(|&x| {
                        if winner == Winner::Side(x) {
                            pay_each(pot, on)
                        } else {
                            0
                        }
                    })
                    .collect();
                let scores = s.scores.iter().zip(&gains).map(|(a, b)| a + b).collect();
                match winner {
                    Winner::Tie => {
                        cues.push(Cue::new("callout", 0, 900).text("Same card. Nobody is paid"))
                    }
                    Winner::Side(w) if on == 0 => cues.push(
                        Cue::new("callout", 0, 900)
                            .text(format!("Nobody picked {}. Nobody is paid", w.name())),
                    ),
                    _ => {}
                }
                for (seat, &g) in gains.iter().enumerate() {
                    let won = g > 0;
                    let text = match winner {
                        _ if won && on == 1 => "All yours".to_string(),
                        _ if won => format!("Split {on} ways"),
                        Winner::Tie => "Same card".to_string(),
                        Winner::Side(w) => format!("{} won", w.name()),
                    };
                    cues.push(
                        Cue::new(if won { "win" } else { "lose" }, 0, 8 * o.payout_ms / 10)
                            .seat(seat)
                            .amount(g)
                            .text(text),
                    );
                }
                cues.push(Cue::new("rank", 0, 420));
                let mut history = s.history.clone();
                history.push(RoundRecord {
                    round: s.round,
                    chips: chips(s),
                    dragon: s.dragon,
                    tiger,
                    winner,
                    sides,
                    pot,
                    gains,
                });
                (
                    DtState {
                        stage: Stage::Payout,
                        scores,
                        history,
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Payout => {
                let round = s.round + 1;
                if round >= o.rounds {
                    return (
                        DtState {
                            stage: Stage::Done,
                            ..s.clone()
                        },
                        vec![Cue::new("rank", 0, 420)],
                    );
                }
                let (dragon, shoe) = deal_dragon(&s.shoe, o.burn_edge, rng);
                cues.push(
                    Cue::new("deal", 0, 300)
                        .target("dragon")
                        .text(rank_name(dragon.rank))
                        .data(dragon.to_json()),
                );
                let w = |r: i64| o.weights.get(r as usize).copied().unwrap_or(1);
                if w(round) > w(round - 1) {
                    cues.push(Cue::new("callout", 0, 900).text(format!(
                        "Bigger pot: {}",
                        grouped(o.chips * w(round) * s.seats as i64)
                    )));
                }
                (
                    DtState {
                        round,
                        stage: Stage::Pick,
                        shoe,
                        dragon,
                        tiger: None,
                        again: Vec::new(),
                        picks: vec![None; s.seats],
                        sides: None,
                        ..s.clone()
                    },
                    cues,
                )
            }
            Stage::Done => (s.clone(), cues),
        }
    }

    fn view(&self, s: &DtState, seat: Option<Seat>) -> Json {
        let odds = view_odds(s);
        let pot = chips(s) * s.seats as i64;
        let (td, tt) = times(s);
        let on = |side: Side| {
            s.sides
                .as_ref()
                .map_or(0, |x| x.iter().filter(|&&x| x == side).count() as i64)
        };
        let mine = match (s.stage, seat) {
            (Stage::Pick, Some(k)) => s.picks.get(k).copied().flatten().map(|p| p.side),
            _ => None,
        };
        Json::obj([
            ("round", Json::Int(s.round)),
            ("rounds", Json::Int(s.o.rounds)),
            ("stage", Json::from(s.stage.as_str())),
            ("dragon", s.dragon.to_json()),
            ("tiger", s.tiger.map_or(Json::Null, Card::to_json)),
            (
                "again",
                Json::Arr(s.again.iter().map(|c| c.to_json()).collect()),
            ),
            ("odds", odds.to_json()),
            ("favourite", Json::from(odds.favourite().as_str())),
            ("chips", Json::Int(chips(s))),
            ("pot", Json::Int(pot)),
            (
                "times",
                Json::obj([("dragon", Json::Int(td)), ("tiger", Json::Int(tt))]),
            ),
            ("mine", mine.map_or(Json::Null, |m| Json::from(m.as_str()))),
            ("picked", Json::arr(s.picks.iter().map(Option::is_some))),
            ("sides", s.sides.as_deref().map_or(Json::Null, sides_json)),
            (
                "pays",
                if s.sides.is_some() {
                    Json::obj([
                        ("dragon", Json::Int(pay_each(pot * td, on(Side::Dragon)))),
                        ("tiger", Json::Int(pay_each(pot * tt, on(Side::Tiger)))),
                    ])
                } else {
                    Json::Null
                },
            ),
            (
                "result",
                match s.stage {
                    Stage::Payout | Stage::Done => {
                        s.history.last().map_or(Json::Null, RoundRecord::to_json)
                    }
                    _ => Json::Null,
                },
            ),
            (
                "history",
                Json::Arr(s.history.iter().map(RoundRecord::to_json).collect()),
            ),
        ])
    }

    fn scores(&self, s: &DtState) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &DtState) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, seats: usize) -> Option<u8> {
        Some(if seats >= 6 {
            3
        } else if seats >= 4 {
            2
        } else {
            1
        })
    }

    fn ready(&self, s: &DtState, seat: Seat) -> Option<bool> {
        Some(s.stage != Stage::Pick || s.picks.get(seat).copied().flatten().is_some())
    }

    fn state_json(&self, s: &DtState) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("seats", Json::from(s.seats)),
            ("round", Json::Int(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            ("shoe", Json::arr(s.shoe.iter().copied())),
            ("dragon", s.dragon.to_json()),
            ("tiger", s.tiger.map_or(Json::Null, Card::to_json)),
            (
                "again",
                Json::Arr(s.again.iter().map(|c| c.to_json()).collect()),
            ),
            (
                "picks",
                Json::Arr(
                    s.picks
                        .iter()
                        .map(|p| {
                            p.map_or(Json::Null, |p| {
                                Json::obj([
                                    ("side", Json::from(p.side.as_str())),
                                    ("at", Json::Int(p.at)),
                                ])
                            })
                        })
                        .collect(),
                ),
            ),
            ("sides", s.sides.as_deref().map_or(Json::Null, sides_json)),
            ("scores", Json::arr(s.scores.iter().copied())),
            (
                "history",
                Json::Arr(s.history.iter().map(RoundRecord::to_json).collect()),
            ),
        ])
    }
}
